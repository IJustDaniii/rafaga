//! De los enlaces de Mega a la carpeta final, con un servidor local que lo imita.
#![allow(clippy::unwrap_used)]

#[path = "../../core/tests/common/mega.rs"]
mod mega;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mega::Mega;
use rafaga_core::{Download, EngineConfig, Event, Found, Manager, Settings, Status};
use rafaga_parts::{find_local, Error, Host, NewSet, Phase, Set, Sets, Verdict};
use tempfile::TempDir;

/// Un análisis que da por bueno todo menos lo que se le diga.
#[derive(Default)]
struct Scanner {
    pending: Mutex<HashSet<String>>,
    danger: Mutex<HashSet<String>>,
}

impl Host for Scanner {
    fn verdict(&self, download: &Download) -> Verdict {
        if self.pending.lock().unwrap().contains(&download.file_name) {
            return Verdict::Pending;
        }
        match self.danger.lock().unwrap().contains(&download.file_name) {
            true => Verdict::Danger,
            false => Verdict::Clear,
        }
    }

    fn free_space(&self, _: &Path) -> u64 {
        1 << 40
    }
}

struct App {
    manager: Manager,
    sets: Sets,
    scanner: Arc<Scanner>,
}

impl App {
    fn open(dir: &TempDir, server: &Mega) -> Self {
        let settings = Settings {
            download_dir: dir.path().join("descargas"),
            ..Default::default()
        };
        let config = EngineConfig {
            mega_api: server.addr.clone(),
            backoff_base: Duration::from_millis(20),
            ..Default::default()
        };
        let store = dir.path().join("lista.json");
        let manager = Manager::new(settings, config, Some(store)).unwrap();
        let scanner = Arc::new(Scanner::default());
        let store = dir.path().join("partes.json");
        let sets = Sets::new(store, manager.clone(), scanner.clone());
        let mut events = manager.subscribe();
        let advancing = sets.clone();
        tokio::spawn(async move {
            while let Ok(event) = events.recv().await {
                if matches!(event, Event::Finished(_) | Event::Removed(_)) {
                    advancing.advance();
                }
            }
        });
        sets.advance();
        Self {
            manager,
            sets,
            scanner,
        }
    }

    async fn close(self) {
        self.sets.shutdown().await;
        self.manager.shutdown().await;
    }

    async fn until(&self, id: u64, ready: impl Fn(&Set) -> bool) -> Set {
        let begin = Instant::now();
        loop {
            let set = self.sets.get(id).unwrap();
            if ready(&set) {
                return set;
            }
            let late = begin.elapsed() > Duration::from_secs(20);
            assert!(!late, "atascado: {set:?}\n{:?}", self.manager.list());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn settled(&self, id: u64) -> Set {
        let working = [Phase::Downloading, Phase::Joining];
        self.until(id, |s| !working.contains(&s.phase)).await
    }
}

/// Sube un conjunto de `tests/datos` y devuelve sus enlaces.
fn upload(server: &Mega, name: &str) -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/datos");
    let mut files: Vec<PathBuf> = fs::read_dir(dir.join(name))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    let put = |(index, path): (usize, &PathBuf)| {
        let name = path.file_name().unwrap().to_string_lossy();
        server.put(&format!("arch{index}"), &name, &fs::read(path).unwrap())
    };
    files.iter().enumerate().map(put).collect()
}

async fn inspect(app: &App, urls: &[String]) -> Vec<Found> {
    let mut found = Vec::new();
    for url in urls {
        found.extend(app.manager.inspect(url).await.unwrap());
    }
    found
}

fn new(links: Vec<Found>) -> NewSet {
    NewSet {
        links,
        ..Default::default()
    }
}

fn check(set: &Set) {
    assert_eq!(set.phase, Phase::Done, "{:?}", set.error);
    let path = set.path.as_ref().unwrap();
    assert_eq!(fs::read(path.join("leeme.txt")).unwrap(), b"hola\n");
    assert_eq!(
        fs::read(path.join("datos/nivel 1.bin")).unwrap().len(),
        7000
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_link_becomes_a_game() {
    let server = Mega::start().await;
    upload(&server, "nuevos");
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(&dir, &server);
    let found = inspect(&app, &[server.folder()]).await;
    assert_eq!(found.len(), 3);
    let id = app.sets.create(new(found)).unwrap().id;
    let set = app.settled(id).await;
    check(&set);
    assert_eq!(set.name, "Juego");
    let downloads = dir.path().join("descargas");
    assert_eq!(set.path, Some(downloads.join("Juego")));
    assert_eq!(set.parts_dir, downloads.join("Juego (partes)"));
    let names: Vec<&str> = set.parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        ["Juego.part1.rar", "Juego.part2.rar", "Juego.part3.rar"]
    );
    assert_eq!(fs::read_dir(&set.parts_dir).unwrap().count(), 3);

    // Borrar las partes es cosa del usuario, y no toca lo demás.
    fs::write(set.parts_dir.join("mío.txt"), "x").unwrap();
    app.sets.delete_parts(id).unwrap();
    assert!(app.manager.list().is_empty());
    let left = fs::read_dir(&set.parts_dir).unwrap();
    assert_eq!(left.count(), 1);
    app.sets.remove(id).unwrap();
    assert!(app.sets.list().is_empty());
    check(&set);
    app.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_part_can_be_added_later() {
    let server = Mega::start().await;
    let urls = upload(&server, "viejos");
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(&dir, &server);
    // Ordenados: `.r00`, `.r01` (la última) y `.rar` (la primera).
    let some = [urls[0].clone(), urls[2].clone()];
    let id = app.sets.create(new(inspect(&app, &some).await)).unwrap().id;
    let set = app.settled(id).await;
    assert_eq!(set.phase, Phase::Failed);
    assert!(set.error.unwrap().starts_with("Falta una parte"));
    assert!(!dir.path().join("descargas/Juego").exists());
    let again = app
        .sets
        .add_parts(set.id, inspect(&app, &urls[..1]).await, &[]);
    assert!(again.is_err());
    let rest = inspect(&app, &urls[1..2]).await;
    app.sets.add_parts(set.id, rest, &[]).unwrap();
    let set = app.settled(set.id).await;
    check(&set);
    assert_eq!(set.parts[0].name, "Juego.rar");
}

#[tokio::test(flavor = "multi_thread")]
async fn waits_for_the_password_without_leaking_it() {
    let server = Mega::start().await;
    let urls = upload(&server, "cifrado");
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(&dir, &server);
    let mut asked = new(inspect(&app, &urls).await);
    asked.password = Some("equivocada".into());
    let id = app.sets.create(asked).unwrap().id;
    let set = app.settled(id).await;
    assert_eq!(set.phase, Phase::Password);
    assert_eq!(set.error, Some(Error::WrongPassword.to_string()));
    app.sets.set_password(id, "secreto").unwrap();
    let stored = fs::read_to_string(dir.path().join("partes.json")).unwrap();
    assert!(!stored.contains("secreto"));
    check(&app.settled(id).await);
    let stored = fs::read_to_string(dir.path().join("partes.json")).unwrap();
    assert!(stored.contains(r#""password":null"#));
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_joined_until_every_part_is_clean() {
    let server = Mega::start().await;
    let urls = upload(&server, "siete");
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(&dir, &server);
    let bad = "Juego.7z.002".to_string();
    app.scanner.pending.lock().unwrap().insert(bad.clone());
    let id = app.sets.create(new(inspect(&app, &urls).await)).unwrap().id;
    let finished = |_: &Set| {
        app.manager
            .list()
            .iter()
            .all(|d| d.status == Status::Finished)
    };
    app.until(id, finished).await;
    app.sets.advance();
    assert_eq!(app.sets.get(id).unwrap().phase, Phase::Downloading);
    app.scanner.danger.lock().unwrap().insert(bad.clone());
    app.scanner.pending.lock().unwrap().clear();
    app.sets.advance();
    let set = app.settled(id).await;
    assert_eq!(set.phase, Phase::Blocked);
    assert!(set.error.unwrap().contains(&bad));
    assert!(!dir.path().join("descargas/Juego").exists());
    // Se volvió a analizar y estaba limpio.
    app.scanner.danger.lock().unwrap().clear();
    app.sets.retry(id).unwrap();
    check(&app.settled(id).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_closing_the_app() {
    let server = Mega::start().await;
    server.rate.store(2000, Relaxed);
    let urls = upload(&server, "zip");
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(&dir, &server);
    let id = app.sets.create(new(inspect(&app, &urls).await)).unwrap().id;
    app.close().await;
    // Como si además se hubiera cerrado a mitad de juntar otro conjunto.
    let file = dir.path().join("partes.json");
    let work = dir.path().join("descargas/Juego (juntando)");
    fs::create_dir_all(work.join("contenido")).unwrap();
    let mut store: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    store["sets"][0]["phase"] = "joining".into();
    store["sets"][0]["work"] = work.to_str().unwrap().into();
    fs::write(&file, store.to_string()).unwrap();
    server.rate.store(0, Relaxed);
    let app = App::open(&dir, &server);
    check(&app.settled(id).await);
    assert!(!work.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_part_can_be_downloaded_again() {
    let server = Mega::start().await;
    let urls = upload(&server, "nuevos");
    server.corrupt("arch1", 1500);
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(&dir, &server);
    let id = app.sets.create(new(inspect(&app, &urls).await)).unwrap().id;
    let set = app.settled(id).await;
    assert_eq!(set.phase, Phase::Failed);
    let broken = app.manager.get(set.parts[1].id).unwrap();
    assert!(broken.warning.is_some());
    server.corrupt("arch1", 1500);
    app.sets.redownload(id, broken.id).unwrap();
    let set = app.settled(id).await;
    check(&set);
    assert_eq!(fs::read_dir(&set.parts_dir).unwrap().count(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_requests_leave_nothing_behind() {
    let server = Mega::start().await;
    let urls = upload(&server, "nuevos");
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(&dir, &server);
    let found = inspect(&app, &urls).await;
    let skip = vec![found[0].clone(), found[2].clone()];
    let twice = vec![found[0].clone(), found[0].clone()];
    for links in [skip, twice, Vec::new()] {
        assert!(app.sets.create(new(links)).is_err());
    }
    assert!(app.manager.list().is_empty() && app.sets.list().is_empty());
    let huge = Found {
        size: Some(1 << 41),
        ..found[0].clone()
    };
    let error = app.sets.create(new(vec![huge])).unwrap_err();
    assert!(matches!(error, Error::NoSpace { .. }), "{error}");
    let left = fs::read_dir(dir.path().join("descargas")).unwrap();
    assert_eq!(left.count(), 0);

    // Quitarlo a medias borra lo parcial y la carpeta vacía.
    server.rate.store(1000, Relaxed);
    let set = app.sets.create(new(found)).unwrap();
    app.sets.remove(set.id).unwrap();
    let begin = Instant::now();
    while set.parts_dir.exists() {
        let left = fs::read_dir(&set.parts_dir).map(|d| d.flatten().map(|e| e.path()).collect());
        let left: Vec<PathBuf> = left.unwrap_or_default();
        let late = begin.elapsed() > Duration::from_secs(20);
        assert!(!late, "queda {left:?}\n{:?}", app.manager.list());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(app.manager.list().is_empty());
}

/// Copia un conjunto de `tests/datos` como si el usuario ya lo tuviera.
fn own(dir: &TempDir, name: &str) -> PathBuf {
    let own = dir.path().join("mis cosas");
    fs::create_dir(&own).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/datos");
    for entry in fs::read_dir(source.join(name)).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), own.join(entry.file_name())).unwrap();
    }
    own
}

#[tokio::test(flavor = "multi_thread")]
async fn parts_already_on_the_pc_are_joined_and_left_alone() {
    let server = Mega::start().await;
    let dir = tempfile::tempdir().unwrap();
    let own = own(&dir, "nuevos");
    fs::write(own.join("Otra cosa.part1.rar"), "x").unwrap();
    fs::write(own.join("Juego.part2 (1).rar"), "copia").unwrap();
    // Basta con elegir una.
    let found = find_local(&[own.join("Juego.part2.rar")]).unwrap();
    let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        names,
        ["Juego.part1.rar", "Juego.part2.rar", "Juego.part3.rar"]
    );
    let files: Vec<PathBuf> = found.into_iter().map(|f| f.path).collect();
    let app = App::open(&dir, &server);
    let asked = || NewSet {
        files: files.clone(),
        ..Default::default()
    };
    let id = app.sets.create(asked()).unwrap().id;
    let set = app.settled(id).await;
    check(&set);
    assert!(app.manager.list().is_empty() && !set.parts_dir.exists());
    // Ni borrar las partes ni quitar el conjunto tocan los archivos del usuario.
    app.sets.delete_parts(id).unwrap();
    app.sets.remove(id).unwrap();
    assert_eq!(fs::read_dir(&own).unwrap().count(), 5);

    // Dos veces la misma, o una que ya no está.
    let mut twice = asked();
    twice.files.push(files[0].clone());
    assert!(matches!(app.sets.create(twice), Err(Error::SameFile(_))));
    fs::remove_file(&files[2]).unwrap();
    assert!(matches!(app.sets.create(asked()), Err(Error::NoFile(_))));
    app.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn parts_on_the_pc_and_links_go_together() {
    let server = Mega::start().await;
    let urls = upload(&server, "nuevos");
    let dir = tempfile::tempdir().unwrap();
    let own = own(&dir, "nuevos");
    let app = App::open(&dir, &server);
    let mut asked = new(inspect(&app, &urls[1..2]).await);
    asked.files = vec![own.join("Juego.part1.rar")];
    let id = app.sets.create(asked).unwrap().id;
    // Falta la última: se añade desde el PC.
    assert_eq!(app.settled(id).await.phase, Phase::Failed);
    let last = [own.join("Juego.part3.rar")];
    app.sets.add_parts(id, Vec::new(), &last).unwrap();
    let set = app.settled(id).await;
    check(&set);
    assert_eq!(app.manager.list().len(), 1);
    assert_eq!(fs::read_dir(&own).unwrap().count(), 3);
    app.close().await;
}
