#![allow(clippy::unwrap_used)]

mod common;

use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{sample, sha256, Server};
use rafaga_core::raw::{part_path, run, state_path, EngineContext, EngineEvent};
use rafaga_core::{
    build_client, Completed, Destination, EngineConfig, Error, Job, Progress, RateLimiter,
    RequestHeaders,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const MIB: usize = 1024 * 1024;

fn config(connections: u8) -> EngineConfig {
    EngineConfig {
        connections,
        auto_connections: false,
        segment_threshold: MIB as u64,
        chunk_size: Some(MIB as u64),
        backoff_base: Duration::from_millis(20),
        ..Default::default()
    }
}

struct Attempt {
    result: Result<Completed, Error>,
    events: Vec<EngineEvent>,
    progress: Arc<Progress>,
}

impl Attempt {
    fn target(&self) -> Option<std::path::PathBuf> {
        self.events.iter().rev().find_map(|e| match e {
            EngineEvent::Started { target, .. } => Some(target.clone()),
            EngineEvent::Warning(_) => None,
        })
    }

    fn warned(&self) -> bool {
        self.events
            .iter()
            .any(|e| matches!(e, EngineEvent::Warning(_)))
    }
}

async fn download(
    server: &Server,
    path: &str,
    dir: &Path,
    config: EngineConfig,
    target: Option<std::path::PathBuf>,
    stop_at: Option<u64>,
) -> Attempt {
    let ctx = EngineContext {
        client: build_client(&config).unwrap(),
        config,
        limiter: Arc::new(RateLimiter::new(0)),
    };
    let job = Job {
        url: server.url(path).parse().unwrap(),
        headers: RequestHeaders::new([("Cookie".into(), "s=1".into())]),
        destination: Destination {
            default: dir.into(),
            ..Default::default()
        },
        target,
    };
    let progress = Arc::new(Progress::default());
    let cancel = CancellationToken::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(run(ctx, job, progress.clone(), tx, cancel.clone()));
    if let Some(limit) = stop_at {
        while progress.downloaded() < limit && !task.is_finished() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        cancel.cancel();
    }
    let result = task.await.unwrap();
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    Attempt {
        result,
        events,
        progress,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn eight_connections_beat_one() {
    let data = sample(8 * MIB, 1);
    let server = Server::start(data.clone()).await;
    server.rate.store(4 * MIB as u64, Relaxed);
    let mut times = Vec::new();
    for connections in [1, 8] {
        let dir = tempfile::tempdir().unwrap();
        let begin = Instant::now();
        let done = download(
            &server,
            "a.bin",
            dir.path(),
            config(connections),
            None,
            None,
        )
        .await
        .result
        .unwrap();
        times.push(begin.elapsed().as_secs_f64());
        assert_eq!(std::fs::read(&done.path).unwrap(), data);
        assert_eq!(done.sha256, sha256(&data));
    }
    println!(
        "1 conexión: {:.2} s · 8 conexiones: {:.2} s",
        times[0], times[1]
    );
    assert!(times[0] > times[1] * 4.0, "{times:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn resumes_without_downloading_again() {
    let data = sample(12 * MIB, 2);
    let server = Server::start(data.clone()).await;
    server.rate.store(3 * MIB as u64, Relaxed);
    let dir = tempfile::tempdir().unwrap();

    let first = download(
        &server,
        "a.bin",
        dir.path(),
        config(4),
        None,
        Some(5 * MIB as u64),
    )
    .await;
    assert!(matches!(first.result, Err(Error::Cancelled)));
    let target = first.target().unwrap();
    let saved = first.progress.downloaded();
    assert!(part_path(&target).exists() && state_path(&target).exists());
    assert!(!target.exists());

    server.rate.store(0, Relaxed);
    server.served.store(0, Relaxed);
    let second = download(
        &server,
        "a.bin",
        dir.path(),
        config(4),
        Some(target.clone()),
        None,
    )
    .await;
    let done = second.result.unwrap();
    assert_eq!(done.sha256, sha256(&data));
    assert_eq!(std::fs::read(&target).unwrap(), data);
    assert!(!part_path(&target).exists() && !state_path(&target).exists());
    let served = server.served.load(Relaxed);
    // Lo que faltaba, más lo que estaba en vuelo al repartir el tramo final.
    assert!(
        served <= data.len() as u64 - saved + 2 * MIB as u64,
        "{served} con {saved} ya guardados"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_a_network_cut() {
    let data = sample(6 * MIB, 3);
    let server = Server::start(data.clone()).await;
    server.cut.store(5, Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let done = download(&server, "a.bin", dir.path(), config(4), None, None)
        .await
        .result
        .unwrap();
    assert_eq!(done.sha256, sha256(&data));
    assert_eq!(std::fs::read(done.path).unwrap(), data);
}

#[tokio::test(flavor = "multi_thread")]
async fn server_without_ranges_uses_one_connection() {
    let data = sample(6 * MIB, 4);
    let server = Server::start(data.clone()).await;
    server.ranges.store(false, Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let done = download(&server, "a.bin", dir.path(), config(8), None, None)
        .await
        .result
        .unwrap();
    assert_eq!(std::fs::read(done.path).unwrap(), data);
    assert_eq!(done.sha256, sha256(&data));
    assert_eq!(
        server.requests.lock().unwrap().len(),
        1,
        "el archivo se pidió dos veces"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn without_ranges_a_cut_starts_over() {
    let data = sample(3 * MIB, 5);
    let server = Server::start(data.clone()).await;
    server.ranges.store(false, Relaxed);
    server.cut.store(2, Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let done = download(&server, "a.bin", dir.path(), config(8), None, None)
        .await
        .result
        .unwrap();
    assert_eq!(done.sha256, sha256(&data));
}

#[tokio::test(flavor = "multi_thread")]
async fn changed_etag_warns_and_starts_over() {
    let server = Server::start(sample(8 * MIB, 6)).await;
    server.rate.store(2 * MIB as u64, Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let first = download(
        &server,
        "a.bin",
        dir.path(),
        config(4),
        None,
        Some(2 * MIB as u64),
    )
    .await;
    let target = first.target().unwrap();

    let fresh = sample(8 * MIB, 7);
    *server.body.lock().unwrap() = Arc::new(fresh.clone());
    *server.etag.lock().unwrap() = "\"v2\"".into();
    server.rate.store(0, Relaxed);
    let second = download(
        &server,
        "a.bin",
        dir.path(),
        config(4),
        Some(target.clone()),
        None,
    )
    .await;
    assert!(second.warned());
    let done = second.result.unwrap();
    assert_eq!(done.path, target);
    assert_eq!(std::fs::read(target).unwrap(), fresh);
    assert_eq!(done.sha256, sha256(&fresh));
}

#[tokio::test(flavor = "multi_thread")]
async fn etag_change_mid_download_never_mixes_versions() {
    let server = Server::start(sample(8 * MIB, 8)).await;
    server.rate.store(2 * MIB as u64, Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let fresh = sample(8 * MIB, 9);
    let swap = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        *server.body.lock().unwrap() = Arc::new(fresh.clone());
        *server.etag.lock().unwrap() = "\"v2\"".into();
        server.rate.store(0, Relaxed);
    };
    let (attempt, ()) = tokio::join!(
        download(&server, "a.bin", dir.path(), config(4), None, None),
        swap
    );
    assert!(attempt.warned());
    assert_eq!(attempt.result.unwrap().sha256, sha256(&fresh));
}

#[tokio::test(flavor = "multi_thread")]
async fn honours_retry_after() {
    let data = sample(4 * MIB, 10);
    let server = Server::start(data.clone()).await;
    server.reject.store(2, Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let begin = Instant::now();
    let done = download(&server, "a.bin", dir.path(), config(2), None, None)
        .await
        .result
        .unwrap();
    assert!(begin.elapsed() >= Duration::from_secs(1));
    assert_eq!(done.sha256, sha256(&data));
}

#[tokio::test(flavor = "multi_thread")]
async fn adapts_to_servers_that_cap_connections() {
    let data = sample(8 * MIB, 11);
    let server = Server::start(data.clone()).await;
    server.rate.store(4 * MIB as u64, Relaxed);
    server.max_parallel.store(2, Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let done = download(&server, "a.bin", dir.path(), config(8), None, None)
        .await
        .result
        .unwrap();
    assert_eq!(done.sha256, sha256(&data));
}

#[tokio::test(flavor = "multi_thread")]
async fn redirects_names_and_collisions() {
    let data = sample(1000, 12);
    let server = Server::start(data.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.bin"), "ya estaba").unwrap();
    let done = download(&server, "redirect/a.bin", dir.path(), config(8), None, None)
        .await
        .result
        .unwrap();
    assert_eq!(done.path.file_name().unwrap(), "a (1).bin");
    assert_eq!(
        std::fs::read(dir.path().join("a.bin")).unwrap(),
        b"ya estaba"
    );
    assert_eq!(std::fs::read(done.path).unwrap(), data);
    assert!(server
        .requests
        .lock()
        .unwrap()
        .iter()
        .all(|r| r.contains("cookie: s=1")));
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_file() {
    let server = Server::start(Vec::new()).await;
    server.ranges.store(false, Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let done = download(&server, "vacio.txt", dir.path(), config(8), None, None).await;
    let done = done.result.unwrap();
    assert_eq!(done.size, 0);
    assert_eq!(done.sha256, sha256(b""));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_connection_does_not_hold_the_end() {
    let data = sample(8 * MIB, 13);
    let server = Server::start(data.clone()).await;
    server.stall.store(2, Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let begin = Instant::now();
    let done = download(&server, "a.bin", dir.path(), config(4), None, None)
        .await
        .result
        .unwrap();
    let elapsed = begin.elapsed();
    assert!(elapsed < Duration::from_secs(8), "{elapsed:?}");
    assert_eq!(done.sha256, sha256(&data));
    assert_eq!(std::fs::read(done.path).unwrap(), data);
}

#[tokio::test(flavor = "multi_thread")]
async fn opens_more_connections_when_each_one_is_slow() {
    let data = sample(24 * MIB, 14);
    let server = Server::start(data.clone()).await;
    server.rate.store(MIB as u64 / 2, Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let auto = EngineConfig {
        auto_connections: true,
        ..config(8)
    };
    let done = download(&server, "a.bin", dir.path(), auto, None, None)
        .await
        .result
        .unwrap();
    assert_eq!(done.sha256, sha256(&data));
    assert!(server.peak.load(Relaxed) > 8);
}

#[tokio::test(flavor = "multi_thread")]
async fn small_files_take_a_single_request() {
    let data = sample(MIB / 2, 15);
    let server = Server::start(data.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let done = download(&server, "a.bin", dir.path(), config(8), None, None)
        .await
        .result
        .unwrap();
    assert_eq!(done.sha256, sha256(&data));
    assert_eq!(server.requests.lock().unwrap().len(), 1);
}
