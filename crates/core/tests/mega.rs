//! Descargas desde Mega contra un servidor local que imita su API.
#![allow(clippy::unwrap_used)]

mod common;
#[path = "common/mega.rs"]
mod mega;

use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use common::{sample, sha256};
use mega::Mega;
use rafaga_core::{AddRequest, Download, EngineConfig, Error, Manager, Settings, Status};
use tempfile::TempDir;

const MIB: usize = 1024 * 1024;

fn manager(dir: &TempDir, server: &Mega) -> Manager {
    let settings = Settings {
        download_dir: dir.path().join("bajadas"),
        segment_threshold: MIB as u64,
        ..Default::default()
    };
    let config = EngineConfig {
        mega_api: server.addr.clone(),
        backoff_base: Duration::from_millis(20),
        ..Default::default()
    };
    Manager::new(settings, config, Some(dir.path().join("lista.json"))).unwrap()
}

fn add(manager: &Manager, url: &str) -> u64 {
    let request = AddRequest {
        url: url.into(),
        ..Default::default()
    };
    manager.add(request).unwrap().id
}

async fn until(manager: &Manager, id: u64, ready: impl Fn(&Download) -> bool) -> Download {
    let begin = Instant::now();
    loop {
        let download = manager.get(id).unwrap();
        if ready(&download) {
            return download;
        }
        let late = begin.elapsed() > Duration::from_secs(30);
        assert!(!late, "atascada: {download:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn settled(d: &Download) -> bool {
    matches!(d.status, Status::Finished | Status::Failed)
}

fn check(download: &Download, data: &[u8]) {
    assert_eq!(download.status, Status::Finished, "{:?}", download.error);
    assert_eq!(download.sha256.as_deref(), Some(sha256(data).as_str()));
    assert_eq!(
        std::fs::read(download.path.as_ref().unwrap()).unwrap(),
        data
    );
    assert_eq!(download.warning, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_decrypts_and_names_the_file() {
    let server = Mega::start().await;
    let dir = tempfile::tempdir().unwrap();
    let manager = manager(&dir, &server);
    for (handle, size) in [("vacio", 0), ("mini", 5), ("grande", 9 * MIB + 333)] {
        let data = sample(size, 1);
        let name = format!("Año {handle}.part1.rar");
        let url = server.put(handle, &name, &data);
        let done = until(&manager, add(&manager, &url), settled).await;
        check(&done, &data);
        assert_eq!(done.file_name, name);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_list_their_files() {
    let server = Mega::start().await;
    let data = sample(2 * MIB, 2);
    server.put("h2", "b.part2.rar", b"dos");
    server.put("h1", "b.part1.rar", &data);
    let dir = tempfile::tempdir().unwrap();
    let manager = manager(&dir, &server);
    let found = manager.inspect(&server.folder()).await.unwrap();
    let names: Vec<_> = found.iter().map(|f| (f.name.as_str(), f.size)).collect();
    assert_eq!(
        names,
        [
            ("b.part1.rar", Some(2 * MIB as u64)),
            ("b.part2.rar", Some(3))
        ]
    );
    let done = until(&manager, add(&manager, &found[0].url), settled).await;
    check(&done, &data);
    // La carpeta entera no es una descarga.
    let whole = AddRequest {
        url: server.folder(),
        ..Default::default()
    };
    assert!(matches!(manager.add(whole), Err(Error::MegaFolder)));
}

#[tokio::test(flavor = "multi_thread")]
async fn continues_after_closing_the_app() {
    let server = Mega::start().await;
    server.rate.store(MIB as u64, Relaxed);
    let data = sample(12 * MIB + 7, 3);
    let url = server.put("arch", "a.bin", &data);
    let dir = tempfile::tempdir().unwrap();
    let first = manager(&dir, &server);
    let id = add(&first, &url);
    until(&first, id, |d| d.downloaded > 5 * MIB as u64).await;
    first.shutdown().await;
    let kept = first.get(id).unwrap().downloaded;
    // Con límite: a toda velocidad se sirve de más lo que va de camino al repartir un trozo.
    server.rate.store(4 * MIB as u64, Relaxed);
    server.served.store(0, Relaxed);
    let second = manager(&dir, &server);
    check(&until(&second, id, settled).await, &data);
    let again = server.served.load(Relaxed);
    let missing = data.len() as u64 - kept;
    assert!(again <= missing + 512 * 1024, "{again} para {missing}");
}

#[tokio::test(flavor = "multi_thread")]
async fn renews_an_expired_address() {
    let server = Mega::start().await;
    server.rate.store(2 * MIB as u64, Relaxed);
    let data = sample(40 * MIB, 4);
    let url = server.put("arch", "a.bin", &data);
    let dir = tempfile::tempdir().unwrap();
    let manager = manager(&dir, &server);
    let id = add(&manager, &url);
    until(&manager, id, |d| d.downloaded > MIB as u64).await;
    server.oldest.store(1, Relaxed);
    server.rate.store(0, Relaxed);
    check(&until(&manager, id, settled).await, &data);
    // Una al empezar y una sola más, aunque fallaran todas las conexiones.
    assert_eq!(server.calls.load(Relaxed), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn running_out_of_quota_keeps_the_progress_and_says_when() {
    let server = Mega::start().await;
    server.rate.store(4 * MIB as u64, Relaxed);
    let data = sample(40 * MIB, 5);
    let url = server.put("arch", "a.bin", &data);
    let dir = tempfile::tempdir().unwrap();
    let manager = manager(&dir, &server);
    let id = add(&manager, &url);
    until(&manager, id, |d| d.downloaded > 8 * MIB as u64).await;
    server.quota.store(0, Relaxed);
    let stopped = until(&manager, id, settled).await;
    assert_eq!(stopped.status, Status::Failed);
    let wait = (stopped.retry_at.unwrap() - stopped.created_at) / 1000;
    assert!((7190..7300).contains(&wait), "{wait}");
    server.quota.store(usize::MAX, Relaxed);
    server.rate.store(0, Relaxed);
    server.served.store(0, Relaxed);
    manager.resume(id).unwrap();
    assert_eq!(manager.get(id).unwrap().retry_at, None);
    check(&until(&manager, id, settled).await, &data);
    let again = server.served.load(Relaxed);
    let missing = data.len() as u64 - stopped.downloaded;
    // Margen: lo que ya venía de camino cuando dos conexiones se reparten un trozo.
    assert!(
        stopped.downloaded > 7 * MIB as u64,
        "{}",
        stopped.downloaded
    );
    assert!(again < missing + 2 * MIB as u64, "{again} para {missing}");
}

#[tokio::test(flavor = "multi_thread")]
async fn insists_when_mega_is_busy_or_asks_for_a_proof() {
    let server = Mega::start().await;
    server.busy.store(1, Relaxed);
    server.puzzles.store(1, Relaxed);
    let url = server.put("arch", "a.bin", b"hola");
    let dir = tempfile::tempdir().unwrap();
    let manager = manager(&dir, &server);
    check(
        &until(&manager, add(&manager, &url), settled).await,
        b"hola",
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn explains_what_is_wrong() {
    let server = Mega::start().await;
    let data = sample(MIB, 6);
    let url = server.put("arch", "a.bin", &data);
    let dir = tempfile::tempdir().unwrap();
    let manager = manager(&dir, &server);
    let (start, key) = url.split_once('#').unwrap();
    let other: String = key.chars().rev().collect();
    let wrong = until(
        &manager,
        add(&manager, &format!("{start}#{other}")),
        settled,
    )
    .await;
    assert_eq!(wrong.error, Some(Error::MegaKey.to_string()));
    let gone = url.replace("arch", "otro");
    let gone = until(&manager, add(&manager, &gone), settled).await;
    assert_eq!(gone.error, Some(Error::MegaGone.to_string()));
    let keyless = AddRequest {
        url: start.into(),
        ..Default::default()
    };
    assert!(matches!(manager.add(keyless), Err(Error::MegaLink)));
    // Un byte distinto del que se subió: se avisa, pero no se tira.
    server.corrupt("arch", 777_777);
    let damaged = until(&manager, add(&manager, &url), settled).await;
    assert_eq!(damaged.status, Status::Finished);
    assert!(damaged.warning.unwrap().contains("integridad"));
}
