#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Recorridos completos entre dos o tres nodos reales en esta máquina, sin servidores externos.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use rafaga_core::RateLimiter;
use rafaga_share::{Config, Error, Event, Fault, Host, Network, Phase, Received, Share, Transfer};
use tokio::sync::broadcast::Receiver;

struct TestHost {
    dir: PathBuf,
    free: AtomicU64,
    got: Mutex<Vec<Received>>,
}

impl Host for TestHost {
    fn download_dir(&self, _: &str) -> PathBuf {
        self.dir.clone()
    }

    fn free_space(&self, _: &Path) -> u64 {
        self.free.load(Ordering::Relaxed)
    }

    fn received(&self, file: Received) {
        self.got.lock().push(file);
    }
}

struct Peer {
    share: Share,
    host: Arc<TestHost>,
    root: tempfile::TempDir,
    events: Receiver<Event>,
}

impl Peer {
    fn new(fault: Fault, rate: u64) -> Self {
        let secret: [u8; 32] = std::array::from_fn(|_| fastrand::u8(..));
        Self::with_secret(tempfile::tempdir().unwrap(), fault, rate, secret)
    }

    fn with_secret(root: tempfile::TempDir, fault: Fault, rate: u64, secret: [u8; 32]) -> Self {
        let dir = root.path().join("bajadas");
        std::fs::create_dir_all(&dir).unwrap();
        let host = Arc::new(TestHost {
            dir,
            free: AtomicU64::new(u64::MAX),
            got: Mutex::default(),
        });
        let share = Share::new(
            Config {
                data_file: root.path().join("enviar.json"),
                copy: String::new(),
                secret: Some(secret),
                network: Network::Local,
                fault,
            },
            host.clone(),
            Arc::new(RateLimiter::new(rate)),
        );
        let events = share.subscribe();
        Self {
            share,
            host,
            root,
            events,
        }
    }

    fn file(&self, name: &str, len: usize) -> PathBuf {
        let path = self.root.path().join(name);
        let data: Vec<u8> = (0..len).map(|i| (i.wrapping_mul(31) % 251) as u8).collect();
        std::fs::write(&path, data).unwrap();
        path
    }

    fn transfer(&self, id: &str) -> Transfer {
        self.share
            .snapshot()
            .transfers
            .into_iter()
            .find(|t| t.id == id)
            .unwrap()
    }

    async fn incoming(&mut self) -> Transfer {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(20), self.events.recv())
                .await
                .expect("no llegó ninguna oferta")
                .unwrap();
            if let Event::Incoming(transfer) = event {
                return transfer;
            }
        }
    }

    async fn until(&self, id: &str, phase: Phase) -> Transfer {
        for _ in 0..600 {
            let t = self.transfer(id);
            if t.phase == phase {
                return t;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{id} no llegó a {phase:?}: {:?}", self.transfer(id));
    }

    fn node_files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.host.dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

/// Hace contactos a los dos y les enseña dónde encontrarse (sin DNS en las pruebas).
async fn befriend(a: &Peer, b: &Peer) {
    let code = a.share.create_invite().await.unwrap();
    b.share.join(&code).await.unwrap();
    hint(a, b).await;
}

async fn hint(a: &Peer, b: &Peer) {
    let (na, nb) = (a.share.node().await.unwrap(), b.share.node().await.unwrap());
    na.add_hint(nb.address());
    nb.add_hint(na.address());
}

fn peer_id(of: &Peer, other: &Peer) -> String {
    of.share
        .snapshot()
        .contacts
        .into_iter()
        .find(|c| c.name == other.share.snapshot().name)
        .unwrap()
        .id
}

fn two() -> (Peer, Peer) {
    let a = Peer::new(Fault::None, 0);
    let b = Peer::new(Fault::None, 0);
    a.share.set_name("Dani");
    b.share.set_name("Amigo");
    (a, b)
}

#[tokio::test(flavor = "multi_thread")]
async fn invitation_is_single_use_and_makes_both_contacts() {
    let (a, b) = two();
    let code = a.share.create_invite().await.unwrap();
    let joined = b.share.join(&code).await.unwrap();
    assert_eq!(joined.name, "Dani");
    assert_eq!(a.share.snapshot().contacts.len(), 1);
    assert_eq!(a.share.snapshot().contacts[0].name, "Amigo");
    assert_eq!(b.share.snapshot().contacts[0].name, "Dani");

    // Otra persona con el mismo código: ya se usó.
    let c = Peer::new(Fault::None, 0);
    assert!(matches!(
        c.share.join(&code).await,
        Err(Error::InviteRejected)
    ));
    assert!(a.share.snapshot().contacts.len() == 1);
    // Y quien ya es contacto no se vuelve a añadir.
    assert!(matches!(
        b.share.join(&code).await,
        Err(Error::AlreadyContact)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn expired_or_invalid_invitations_fail() {
    let (a, b) = two();
    let code = a.share.create_invite().await.unwrap();
    a.share.expire_invites();
    assert!(matches!(
        b.share.join(&code).await,
        Err(Error::InviteRejected)
    ));
    assert!(a.share.snapshot().contacts.is_empty());
    assert!(matches!(b.share.join("hola").await, Err(Error::BadInvite)));
    assert!(matches!(
        b.share.join("rafaga1-@@@").await,
        Err(Error::BadInvite)
    ));
    let own = b.share.create_invite().await.unwrap();
    assert!(matches!(b.share.join(&own).await, Err(Error::OwnInvite)));
}

#[tokio::test(flavor = "multi_thread")]
async fn accepted_file_arrives_identical_and_nothing_exists_before() {
    let (a, mut b) = two();
    befriend(&a, &b).await;
    let path = a.file("informe.zip", 5 * 1024 * 1024 + 123);
    let to = peer_id(&a, &b);
    let id = a.share.send(&to, path.clone()).await.unwrap();

    let offer = b.incoming().await;
    assert_eq!(offer.name, "informe.zip");
    assert_eq!(offer.size, 5 * 1024 * 1024 + 123);
    assert_eq!(offer.peer_name, "Dani");
    // Hasta aceptar no hay nada en disco.
    assert!(b.node_files().is_empty());
    assert_eq!(a.transfer(&id).phase, Phase::Awaiting);

    b.share.answer(&offer.id, true).await.unwrap();
    let sent = a.until(&id, Phase::Done).await;
    let got = b.until(&offer.id, Phase::Done).await;
    assert_eq!(sent.done, sent.size);
    assert_eq!(got.done, got.size);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        std::fs::read(b.host.dir.join("informe.zip")).unwrap()
    );
    assert_eq!(b.node_files(), vec!["informe.zip"], "no queda parcial");
    let received = b.host.got.lock();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].from, "Dani");
    assert_eq!(received[0].sha256.len(), 64);
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_file_and_existing_name_are_never_overwritten() {
    let (a, mut b) = two();
    befriend(&a, &b).await;
    std::fs::write(b.host.dir.join("x.bin"), b"mio").unwrap();
    let to = peer_id(&a, &b);
    let id = a.share.send(&to, a.file("x.bin", 1000)).await.unwrap();
    let offer = b.incoming().await;
    b.share.answer(&offer.id, true).await.unwrap();
    a.until(&id, Phase::Done).await;
    assert_eq!(std::fs::read(b.host.dir.join("x.bin")).unwrap(), b"mio");
    assert_eq!(
        std::fs::read(b.host.dir.join("x (1).bin")).unwrap().len(),
        1000
    );

    let empty = a.file("vacio.txt", 0);
    let id = a.share.send(&to, empty).await.unwrap();
    let offer = b.incoming().await;
    b.share.answer(&offer.id, true).await.unwrap();
    a.until(&id, Phase::Done).await;
    assert_eq!(
        std::fs::metadata(b.host.dir.join("vacio.txt"))
            .unwrap()
            .len(),
        0
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn rejected_offer_leaves_nothing() {
    let (a, mut b) = two();
    befriend(&a, &b).await;
    let to = peer_id(&a, &b);
    let id = a.share.send(&to, a.file("no.zip", 4096)).await.unwrap();
    let offer = b.incoming().await;
    b.share.answer(&offer.id, false).await.unwrap();
    a.until(&id, Phase::Rejected).await;
    assert_eq!(b.transfer(&offer.id).phase, Phase::Rejected);
    assert!(b.node_files().is_empty());
    // La misma oferta no se puede aceptar después.
    assert!(b.share.answer(&offer.id, true).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn stranger_is_cut_off_without_trace() {
    let (a, b) = two();
    befriend(&a, &b).await;
    // Amigo deja de ser contacto de Dani, pero Amigo sigue creyendo que lo es.
    let id_b = peer_id(&a, &b);
    a.share.remove_contact(&id_b).await.unwrap();
    assert!(a.share.snapshot().contacts.is_empty());
    let to = peer_id(&b, &a);
    let id = b
        .share
        .send(&to, b.file("intruso.zip", 2048))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(a.share.snapshot().transfers.is_empty(), "Dani no ve nada");
    assert!(a.node_files().is_empty());
    assert_ne!(b.transfer(&id).phase, Phase::Done);
    assert_ne!(b.transfer(&id).phase, Phase::Active);
}

#[tokio::test(flavor = "multi_thread")]
async fn connection_cut_resumes_where_it_was() {
    let a = Peer::new(Fault::None, 0);
    let mut b = Peer::new(Fault::None, 2 * 1024 * 1024);
    a.share.set_name("Dani");
    b.share.set_name("Amigo");
    befriend(&a, &b).await;
    let path = a.file("grande.bin", 12 * 1024 * 1024);
    let to = peer_id(&a, &b);
    let id = a.share.send(&to, path.clone()).await.unwrap();
    let offer = b.incoming().await;
    b.share.answer(&offer.id, true).await.unwrap();
    for _ in 0..200 {
        if b.transfer(&offer.id).done > 3 * 1024 * 1024 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let before = b.transfer(&offer.id).done;
    assert!(before > 0 && before < 12 * 1024 * 1024);
    a.share.node().await.unwrap().drop_connections();
    b.share.node().await.unwrap().drop_connections();
    b.until(&offer.id, Phase::Done).await;
    a.until(&id, Phase::Done).await;
    assert_eq!(
        std::fs::read(&path).unwrap(),
        std::fs::read(b.host.dir.join("grande.bin")).unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_one_app_and_reopening_continues() {
    let a = Peer::new(Fault::None, 0);
    let secret_b: [u8; 32] = std::array::from_fn(|i| (i as u8) ^ 0x33);
    let mut b = Peer::with_secret(
        tempfile::tempdir().unwrap(),
        Fault::None,
        1024 * 1024,
        secret_b,
    );
    a.share.set_name("Dani");
    b.share.set_name("Amigo");
    befriend(&a, &b).await;
    let path = a.file("sigue.bin", 9 * 1024 * 1024);
    let to = peer_id(&a, &b);
    let id = a.share.send(&to, path.clone()).await.unwrap();
    let offer = b.incoming().await;
    b.share.answer(&offer.id, true).await.unwrap();
    tokio::time::sleep(Duration::from_millis(3500)).await;
    b.share.shutdown().await;
    let Peer { root, host, .. } = b;
    drop(host);

    // «Se abre» otra vez la app del amigo con los mismos datos.
    let b2 = Peer::with_secret(root, Fault::None, 0, secret_b);
    let saved = b2.transfer(&offer.id);
    assert!(saved.done > 0, "el avance se conservó: {saved:?}");
    b2.share.autostart().await.unwrap();
    hint(&a, &b2).await;
    b2.until(&offer.id, Phase::Done).await;
    a.until(&id, Phase::Done).await;
    assert_eq!(
        std::fs::read(&path).unwrap(),
        std::fs::read(b2.host.dir.join("sigue.bin")).unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn original_modified_stops_both_sides() {
    let (a, mut b) = two();
    befriend(&a, &b).await;
    let path = a.file("cambia.bin", 100_000);
    let to = peer_id(&a, &b);
    let id = a.share.send(&to, path.clone()).await.unwrap();
    let offer = b.incoming().await;
    // Dani lo modifica antes de que el amigo acepte.
    std::fs::write(&path, vec![7u8; 100_000]).unwrap();
    b.share.answer(&offer.id, true).await.unwrap();
    let theirs = b.until(&offer.id, Phase::Failed).await;
    let mine = a.until(&id, Phase::Failed).await;
    assert!(theirs.error.unwrap().contains("cambió"));
    assert!(mine.error.unwrap().contains("cambió"));
    assert!(b.node_files().is_empty(), "no queda ni parcial");
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_sha256_is_never_accepted() {
    let a = Peer::new(Fault::WrongHash, 0);
    let mut b = Peer::new(Fault::None, 0);
    a.share.set_name("Dani");
    b.share.set_name("Amigo");
    befriend(&a, &b).await;
    let to = peer_id(&a, &b);
    let id = a.share.send(&to, a.file("mal.bin", 70_000)).await.unwrap();
    let offer = b.incoming().await;
    b.share.answer(&offer.id, true).await.unwrap();
    let theirs = b.until(&offer.id, Phase::Failed).await;
    assert!(theirs.error.unwrap().contains("dañado"));
    a.until(&id, Phase::Failed).await;
    assert!(b.node_files().is_empty());
    assert!(b.host.got.lock().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn no_free_space_keeps_the_offer_and_writes_nothing() {
    let (a, mut b) = two();
    befriend(&a, &b).await;
    b.host.free.store(1000, Ordering::Relaxed);
    let to = peer_id(&a, &b);
    a.share
        .send(&to, a.file("enorme.bin", 50_000))
        .await
        .unwrap();
    let offer = b.incoming().await;
    let result = b.share.answer(&offer.id, true).await;
    assert!(matches!(result, Err(Error::NoSpace { .. })), "{result:?}");
    assert_eq!(b.transfer(&offer.id).phase, Phase::Pending);
    assert!(b.node_files().is_empty());
    // Con sitio de nuevo, se puede aceptar.
    b.host.free.store(u64::MAX, Ordering::Relaxed);
    b.share.answer(&offer.id, true).await.unwrap();
    b.until(&offer.id, Phase::Done).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_stops_the_other_side() {
    let a = Peer::new(Fault::None, 0);
    let mut b = Peer::new(Fault::None, 512 * 1024);
    a.share.set_name("Dani");
    b.share.set_name("Amigo");
    befriend(&a, &b).await;
    let to = peer_id(&a, &b);
    let id = a
        .share
        .send(&to, a.file("lento.bin", 8 * 1024 * 1024))
        .await
        .unwrap();
    let offer = b.incoming().await;
    b.share.answer(&offer.id, true).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    a.share.cancel(&id).await.unwrap();
    b.until(&offer.id, Phase::Cancelled).await;
    a.until(&id, Phase::Cancelled).await;
    // El parcial se borra justo después de cambiar de fase.
    for _ in 0..50 {
        if b.node_files().is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("queda {:?}", b.node_files());
}

#[tokio::test(flavor = "multi_thread")]
async fn duplicates_and_folders_are_refused() {
    let (a, b) = two();
    befriend(&a, &b).await;
    let to = peer_id(&a, &b);
    let path = a.file("uno.bin", 10);
    a.share.send(&to, path.clone()).await.unwrap();
    assert!(matches!(
        a.share.send(&to, path).await,
        Err(Error::Duplicate)
    ));
    let dir = a.root.path().to_owned();
    assert!(matches!(a.share.send(&to, dir).await, Err(Error::NotAFile)));
    assert!(matches!(
        a.share.send("no-existe", a.file("dos.bin", 1)).await,
        Err(Error::UnknownContact)
    ));
}

/// Más de 4 GB sin cargarlos en memoria. `cargo test -p rafaga-share --release -- --ignored grande`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "crea y mueve más de 8 GB en disco"]
async fn grande_over_4_gb_arrives_identical() {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Write};
    let (a, mut b) = two();
    befriend(&a, &b).await;
    const SIZE: u64 = 4 * 1024 * 1024 * 1024 + 12_345;
    let path = a.root.path().join("grande.bin");
    {
        let mut out = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
        let mut block = vec![0u8; 1024 * 1024];
        let mut written = 0u64;
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        while written < SIZE {
            for chunk in block.chunks_mut(8) {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let bytes = seed.to_le_bytes();
                chunk.copy_from_slice(&bytes[..chunk.len()]);
            }
            let n = ((SIZE - written) as usize).min(block.len());
            out.write_all(&block[..n]).unwrap();
            written += n as u64;
        }
    }
    let to = peer_id(&a, &b);
    let started = std::time::Instant::now();
    let id = a.share.send(&to, path.clone()).await.unwrap();
    let offer = b.incoming().await;
    b.share.answer(&offer.id, true).await.unwrap();
    a.until(&id, Phase::Done).await;
    b.until(&offer.id, Phase::Done).await;
    let secs = started.elapsed().as_secs_f64();
    println!("{} MB/s", (SIZE as f64 / 1e6 / secs) as u64);
    let hash = |p: &Path| {
        let mut file = std::fs::File::open(p).unwrap();
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 4 * 1024 * 1024];
        loop {
            let n = file.read(&mut buffer).unwrap();
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
        }
        hasher.finalize().to_vec()
    };
    assert_eq!(hash(&path), hash(&b.host.dir.join("grande.bin")));
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_file(b.host.dir.join("grande.bin")).unwrap();
}
