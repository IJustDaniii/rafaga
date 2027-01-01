#![allow(clippy::unwrap_used)]

mod common;

use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use common::{sample, sha256, Server};
use rafaga_core::{
    AddRequest, Download, EngineConfig, Event, Manager, RequestHeaders, Settings, Status,
};
use tempfile::TempDir;

const MIB: usize = 1024 * 1024;

fn settings(dir: &TempDir) -> Settings {
    Settings {
        download_dir: dir.path().join("bajadas"),
        segment_threshold: MIB as u64,
        max_concurrent: 2,
        ..Default::default()
    }
}

fn manager(dir: &TempDir) -> Manager {
    let config = EngineConfig {
        chunk_size: Some(MIB as u64),
        ..Default::default()
    };
    Manager::new(settings(dir), config, Some(dir.path().join("lista.json"))).unwrap()
}

fn request(url: String) -> AddRequest {
    AddRequest {
        url,
        ..Default::default()
    }
}

async fn until(manager: &Manager, id: u64, ready: impl Fn(&Download) -> bool) -> Download {
    let begin = Instant::now();
    loop {
        let download = manager.get(id).unwrap();
        if ready(&download) {
            return download;
        }
        assert!(
            begin.elapsed() < Duration::from_secs(20),
            "atascada: {download:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn queue_respects_the_concurrency_limit() {
    let server = Server::start(sample(2 * MIB, 1)).await;
    server.rate.store(MIB as u64, Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let manager = manager(&dir);
    let mut events = manager.subscribe();
    let ids: Vec<u64> = (0..4)
        .map(|i| {
            manager
                .add(request(server.url(&format!("{i}.bin"))))
                .unwrap()
                .id
        })
        .collect();
    let mut most = 0;
    while !manager.list().iter().all(|d| d.status == Status::Finished) {
        let running = |d: &&Download| matches!(d.status, Status::Connecting | Status::Downloading);
        most = most.max(manager.list().iter().filter(running).count());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(most, 2);
    let (mut finished, mut with_speed) = (0, false);
    while let Ok(event) = events.try_recv() {
        match event {
            Event::Finished(_) => finished += 1,
            Event::Changed(d) => with_speed |= d.speed > 0 && d.eta_seconds.is_some(),
            Event::Removed(_) => {}
        }
    }
    assert_eq!(finished, ids.len());
    assert!(with_speed);
}

#[tokio::test(flavor = "multi_thread")]
async fn pause_resume_and_cancel() {
    let data = sample(6 * MIB, 2);
    let server = Server::start(data.clone()).await;
    server.rate.store(MIB as u64, Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let manager = manager(&dir);
    let id = manager.add(request(server.url("a.bin"))).unwrap().id;
    until(&manager, id, |d| d.downloaded > MIB as u64).await;
    manager.pause(id).unwrap();
    let paused = until(&manager, id, |d| d.status == Status::Paused).await;
    assert!(paused.downloaded > MIB as u64);
    server.rate.store(0, Relaxed);
    manager.resume(id).unwrap();
    let done = until(&manager, id, |d| d.status == Status::Finished).await;
    assert_eq!(done.sha256.unwrap(), sha256(&data));

    server.rate.store(MIB as u64, Relaxed);
    let id = manager.add(request(server.url("b.bin"))).unwrap().id;
    until(&manager, id, |d| d.downloaded > 0).await;
    manager.remove(id).unwrap();
    while manager.get(id).is_some() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let left: Vec<_> = std::fs::read_dir(dir.path().join("bajadas"))
        .unwrap()
        .collect();
    assert_eq!(left.len(), 1, "quedaron restos: {left:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_closing_the_app_and_hides_cookies() {
    let data = sample(6 * MIB, 3);
    let server = Server::start(data.clone()).await;
    server.rate.store(MIB as u64, Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let first = manager(&dir);
    let headers = RequestHeaders::new([("Cookie".into(), "sesion=muysecreta".into())]);
    let id = first
        .add(AddRequest {
            headers,
            ..request(server.url("a.bin"))
        })
        .unwrap()
        .id;
    until(&first, id, |d| d.downloaded > 2 * MIB as u64).await;
    first.shutdown().await;
    let stored = std::fs::read_to_string(dir.path().join("lista.json")).unwrap();
    assert!(!stored.contains("muysecreta"));

    server.rate.store(0, Relaxed);
    server.served.store(0, Relaxed);
    server.requests.lock().unwrap().clear();
    let second = manager(&dir);
    let done = until(&second, id, |d| d.status == Status::Finished).await;
    assert_eq!(done.sha256.unwrap(), sha256(&data));
    // De los 6 MB había más de 2: empezar de cero pasaría de 6.
    assert!(server.served.load(Relaxed) < 5 * MIB as u64);
    assert!(server
        .requests
        .lock()
        .unwrap()
        .iter()
        .all(|r| r.contains("sesion=muysecreta")));
    let stored = std::fs::read_to_string(dir.path().join("lista.json")).unwrap();
    assert!(stored.contains("\"headers\":null"));
}

#[tokio::test(flavor = "multi_thread")]
async fn global_speed_limit() {
    let server = Server::start(sample(2 * MIB, 4)).await;
    let dir = tempfile::tempdir().unwrap();
    let manager = manager(&dir);
    manager.set_settings(Settings {
        speed_limit: 2 * MIB as u64,
        ..settings(&dir)
    });
    let begin = Instant::now();
    let a = manager.add(request(server.url("a.bin"))).unwrap().id;
    let b = manager.add(request(server.url("b.bin"))).unwrap().id;
    until(&manager, a, |d| d.status == Status::Finished).await;
    until(&manager, b, |d| d.status == Status::Finished).await;
    let seconds = begin.elapsed().as_secs_f64();
    assert!(
        (1.6..3.5).contains(&seconds),
        "4 MB a 2 MB/s tardaron {seconds:.2} s"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_links_fail_clearly() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager(&dir);
    assert!(manager
        .add(request("file:///c:/windows/win.ini".into()))
        .is_err());
    assert!(manager.add(request("no es un enlace".into())).is_err());
    assert!(manager.list().is_empty());
}

#[test]
fn works_from_threads_outside_the_runtime() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (server, manager) =
        runtime.block_on(async { (Server::start(sample(1000, 5)).await, manager(&dir)) });
    // Como hace la interfaz: sin estar dentro de ninguna tarea de tokio.
    let id = manager.add(request(server.url("a.bin"))).unwrap().id;
    runtime.block_on(until(&manager, id, |d| d.status == Status::Finished));
}
