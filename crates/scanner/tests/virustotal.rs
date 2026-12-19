//! VirusTotal contra un servidor simulado: nunca toca la red real.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rafaga_scanner::{from_lookup, Error, Lookup, Outcome, Quota, VirusTotal};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type Log = Arc<Mutex<Vec<String>>>;

async fn mock(respond: fn(&str, &str) -> (u16, String)) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Log::default();
    let (shared, host) = (log.clone(), base.clone());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut raw = Vec::new();
            while !raw.ends_with(b"\r\n\r\n") {
                raw.push(socket.read_u8().await.unwrap());
            }
            let head = String::from_utf8(raw).unwrap();
            let length = head.lines().find_map(|l| {
                let l = l.to_ascii_lowercase();
                l.strip_prefix("content-length: ")?.parse().ok()
            });
            let mut body = vec![0; length.unwrap_or(0)];
            socket.read_exact(&mut body).await.unwrap();
            let line = head.lines().next().unwrap().to_string();
            let (status, reply) = respond(&line, &host);
            let body = String::from_utf8_lossy(&body);
            shared.lock().unwrap().push(format!("{head}{body}"));
            let reply = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    (base, log)
}

fn client(base: &str, quota: Quota) -> VirusTotal {
    let poll = Duration::from_millis(5);
    VirusTotal::with_base(base, "clave-secreta".into(), Arc::new(quota), poll).unwrap()
}

fn roomy() -> Quota {
    Quota::new(100, 500, Duration::from_secs(60), None)
}

#[tokio::test]
async fn known_unknown_and_malicious() {
    let (base, log) = mock(|line, _| {
        let stats = |bad| {
            let stats =
                format!(r#"{{"malicious":{bad},"suspicious":1,"undetected":60,"timeout":0}}"#);
            format!(r#"{{"data":{{"attributes":{{"last_analysis_stats":{stats}}}}}}}"#)
        };
        match line {
            l if l.contains("/files/aaa") => (200, stats(40)),
            l if l.contains("/files/bbb") => (200, stats(0)),
            _ => (404, r#"{"error":{"code":"NotFoundError"}}"#.into()),
        }
    })
    .await;
    let vt = client(&base, roomy());
    let check = from_lookup(vt.lookup("aaa").await, "aaa");
    assert_eq!(check.outcome, Outcome::Danger);
    assert_eq!(
        check.link.unwrap(),
        "https://www.virustotal.com/gui/file/aaa"
    );
    let check = from_lookup(vt.lookup("bbb").await, "bbb");
    assert_eq!(check.outcome, Outcome::Warning);
    assert_eq!(vt.lookup("ccc").await.unwrap(), Lookup::Unknown);
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 3);
    // Un hash desconocido no provoca ninguna subida.
    let safe = |r: &String| r.starts_with("GET ") && r.contains("x-apikey: clave-secreta");
    assert!(log.iter().all(safe));
}

#[tokio::test]
async fn errors_are_explained() {
    let (base, _) = mock(|line, _| {
        let status = if line.contains("/files/mala") {
            401
        } else {
            429
        };
        (status, String::new())
    })
    .await;
    let vt = client(&base, roomy());
    assert!(matches!(vt.lookup("mala").await, Err(Error::BadKey)));
    let check = from_lookup(vt.lookup("otra").await, "otra");
    assert_eq!(check.outcome, Outcome::Skipped);
    assert!(check.detail.contains("limitando"));
}

const DONE: &str =
    r#"{"data":{"attributes":{"status":"completed","stats":{"malicious":0,"undetected":70}}}}"#;

#[tokio::test]
async fn upload_waits_for_the_analysis() {
    let (base, log) = mock(|line, _| match line {
        l if l.starts_with("POST /files ") => (200, r#"{"data":{"id":"an1"}}"#.into()),
        _ => (200, DONE.into()),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nuevo.bin");
    std::fs::write(&path, "contenido del archivo").unwrap();
    let report = client(&base, roomy()).upload(&path).await.unwrap();
    assert_eq!((report.malicious, report.undetected), (0, 70));
    let log = log.lock().unwrap();
    assert!(log[0].contains("contenido del archivo") && log[0].contains("nuevo.bin"));
    assert!(log[1].starts_with("GET /analyses/an1"));
}

#[tokio::test]
async fn big_files_use_the_special_address() {
    let (base, log) = mock(|line, host| match line {
        l if l.contains("/files/upload_url") => (200, format!(r#"{{"data":"{host}/grande"}}"#)),
        l if l.starts_with("POST /grande") => (200, r#"{"data":{"id":"an2"}}"#.into()),
        _ => (200, DONE.into()),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("grande.bin");
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(33 * 1024 * 1024).unwrap();
    client(&base, roomy()).upload(&path).await.unwrap();
    assert!(log.lock().unwrap()[1].starts_with("POST /grande"));
}

#[tokio::test]
async fn quota_queues_and_then_refuses() {
    let (base, _) = mock(|_, _| (404, String::new())).await;
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("cuota.json");
    let quota = || Quota::new(2, 3, Duration::from_millis(400), Some(store.clone()));
    let vt = client(&base, quota());
    let begin = Instant::now();
    for _ in 0..3 {
        vt.lookup("x").await.unwrap();
    }
    assert!(
        begin.elapsed() >= Duration::from_millis(400),
        "no esperó su turno"
    );
    assert!(matches!(vt.lookup("x").await, Err(Error::DailyQuota(3))));
    // La cuenta diaria sobrevive a reiniciar la aplicación.
    let again = client(&base, quota());
    assert!(matches!(again.lookup("x").await, Err(Error::DailyQuota(3))));
}
