//! Conjuntos de partes: qué descargas los forman, en qué punto están y cuándo
//! toca juntarlos. Se recuerdan entre reinicios.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use rafaga_core::{
    sanitize_file_name, seal, unseal, write_atomic, AddRequest, Download, Found, Manager, Status,
};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::sync::broadcast;

use crate::error::{Error, Result};
use crate::join::{join, Job, Joined};
use crate::local::open_local;
use crate::output::{free_folder, Progress};
use crate::plan::{plan, title};

const TICK: Duration = Duration::from_millis(300);
const MAX_PARTS: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// Descargando las partes o esperando a que se analicen.
    Downloading,
    Joining,
    Done,
    /// Hace falta la contraseña.
    Password,
    Failed,
    /// El análisis encontró una amenaza en alguna parte.
    Blocked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Part {
    /// Descarga que la trae; 0 si ya estaba en el PC.
    pub id: u64,
    /// Nombre original, que es el que dice qué parte es.
    pub name: String,
    /// Dónde está, si ya estaba en el PC. Es del usuario: solo se lee.
    #[serde(default)]
    pub path: Option<PathBuf>,
    #[serde(default)]
    pub size: u64,
}

/// Lo que ve la ventana.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Set {
    pub id: u64,
    pub name: String,
    /// Carpeta donde quedará el resultado.
    pub dir: PathBuf,
    /// Carpeta de las partes, dentro de la anterior.
    pub parts_dir: PathBuf,
    pub parts: Vec<Part>,
    pub phase: Phase,
    pub error: Option<String>,
    pub notice: Option<String>,
    /// El resultado, cuando está.
    pub path: Option<PathBuf>,
    pub created_at: u64,
    pub finished_at: Option<u64>,
    /// Bytes escritos y en total mientras se juntan.
    #[serde(skip_deserializing)]
    pub joined: u64,
    #[serde(skip_deserializing)]
    pub total: u64,
    /// Datos de quien usa los conjuntos (el veredicto del resultado).
    #[serde(default)]
    pub annotation: Option<serde_json::Value>,
}

#[derive(Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    set: Set,
    /// Cifrada con la cuenta de Windows; se olvida en cuanto deja de hacer falta.
    #[serde(default)]
    password: Option<String>,
    /// Carpeta provisional en uso: si Ráfaga se cierra a medias, se borra al volver.
    #[serde(default)]
    work: Option<PathBuf>,
}

#[derive(Default, Serialize, Deserialize)]
struct Store {
    next_id: u64,
    sets: Vec<Record>,
}

#[derive(Debug, Clone)]
pub enum Event {
    Changed(Box<Set>),
    Removed(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Todavía se está analizando.
    Pending,
    Clear,
    Danger,
}

/// Lo que los conjuntos necesitan de la aplicación.
pub trait Host: Send + Sync + 'static {
    fn verdict(&self, download: &Download) -> Verdict;
    fn free_space(&self, dir: &Path) -> u64;
}

/// Lo que pide el usuario.
#[derive(Debug, Default)]
pub struct NewSet {
    pub links: Vec<Found>,
    /// Partes que ya están en el PC.
    pub files: Vec<PathBuf>,
    /// Vacío: se deduce de los archivos.
    pub name: String,
    pub dir: Option<PathBuf>,
    pub password: Option<String>,
}

#[derive(Clone)]
pub struct Sets {
    shared: Arc<Shared>,
}

struct Shared {
    manager: Manager,
    host: Arc<dyn Host>,
    file: PathBuf,
    store: Mutex<Store>,
    running: Mutex<HashMap<u64, Arc<Progress>>>,
    /// De uno en uno: dos a la vez solo harían esperar más al disco.
    turn: tokio::sync::Mutex<()>,
    events: broadcast::Sender<Event>,
    runtime: Handle,
    /// Quien mira cómo van las partes y quien cambia la fase van por turnos: si
    /// no, un veredicto ya viejo podría pisar un reintento.
    deciding: Mutex<()>,
    closing: AtomicBool,
}

impl Sets {
    /// Hay que llamarlo dentro de un runtime de tokio.
    pub fn new(file: PathBuf, manager: Manager, host: Arc<dyn Host>) -> Self {
        let mut store = load(&file);
        let mut leftovers = Vec::new();
        for record in &mut store.sets {
            if record.set.phase == Phase::Joining {
                record.set.phase = Phase::Downloading;
            }
            leftovers.extend(record.work.take());
        }
        // Si se perdiera la lista, que un conjunto nuevo no herede partes ajenas.
        let groups = manager.list().into_iter().filter_map(|d| d.group);
        store.next_id = groups.fold(store.next_id, u64::max);
        let runtime = Handle::current();
        runtime.spawn_blocking(move || {
            for work in leftovers {
                let _ = fs::remove_dir_all(work);
            }
        });
        Self {
            shared: Arc::new(Shared {
                manager,
                host,
                file,
                store: Mutex::new(store),
                running: Mutex::default(),
                turn: tokio::sync::Mutex::default(),
                events: broadcast::channel(256).0,
                runtime,
                deciding: Mutex::default(),
                closing: AtomicBool::new(false),
            }),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.shared.events.subscribe()
    }

    pub fn list(&self) -> Vec<Set> {
        let store = self.shared.store.lock();
        store.sets.iter().map(|r| self.view(&r.set)).collect()
    }

    pub fn get(&self, id: u64) -> Result<Set> {
        let store = self.shared.store.lock();
        let record = store.sets.iter().find(|r| r.set.id == id);
        record.map(|r| self.view(&r.set)).ok_or(Error::NotFound)
    }

    fn view(&self, set: &Set) -> Set {
        let mut set = set.clone();
        if let Some(progress) = self.shared.running.lock().get(&set.id) {
            set.joined = progress.done.load(Ordering::Relaxed);
            set.total = progress.total.load(Ordering::Relaxed);
        }
        set
    }

    pub fn create(&self, new: NewSet) -> Result<Set> {
        let (links, local) = check(&[], new.links, &new.files)?;
        let names = links.iter().map(|l| &l.name);
        let names: Vec<String> = names
            .chain(local.iter().map(|p| &p.name))
            .cloned()
            .collect();
        let name = match new.name.trim() {
            "" => title(&names),
            name => sanitize_file_name(name),
        };
        let Shared { manager, host, .. } = &*self.shared;
        let dir = new.dir.unwrap_or_else(|| manager.settings().download_dir);
        fs::create_dir_all(&dir)?;
        let need = links.iter().filter_map(|l| l.size).sum();
        let free = host.free_space(&dir);
        if need > free {
            return Err(Error::NoSpace { need, free });
        }
        let password = seal_password(new.password.as_deref())?;
        let parts_dir = free_folder(&dir, &format!("{name} (partes)"));
        // Ya: así otro conjunto con el mismo nombre no la elige también. Si no hay
        // nada que descargar, no hace falta.
        if !links.is_empty() {
            fs::create_dir(&parts_dir)?;
        }
        let id = {
            let mut store = self.shared.store.lock();
            store.next_id += 1;
            store.next_id
        };
        let parts = match self.download(id, &parts_dir, links) {
            Ok(parts) => parts.into_iter().chain(local).collect(),
            Err(error) => {
                let _ = fs::remove_dir(&parts_dir);
                return Err(error);
            }
        };
        let set = Set {
            id,
            name,
            dir,
            parts_dir,
            parts: in_order(parts),
            phase: Phase::Downloading,
            error: None,
            notice: None,
            path: None,
            created_at: now(),
            finished_at: None,
            joined: 0,
            total: 0,
            annotation: None,
        };
        self.shared.store.lock().sets.push(Record {
            set: set.clone(),
            password,
            work: None,
        });
        self.changed(id);
        self.advance();
        Ok(set)
    }

    /// Añade las partes que faltaban.
    pub fn add_parts(&self, id: u64, links: Vec<Found>, files: &[PathBuf]) -> Result<()> {
        let set = self.get(id)?;
        match set.phase {
            Phase::Joining => return Err(Error::Busy),
            Phase::Done => return Err(Error::NotFound),
            _ => {}
        }
        let (links, local) = check(&set.parts, links, files)?;
        for link in &links {
            if self.downloads(&set).any(|(_, d)| d.url == link.url) {
                return Err(Error::SameLink(link.name.clone()));
            }
        }
        let added = self.download(id, &set.parts_dir, links)?;
        self.edit(id, |record| {
            let parts = std::mem::take(&mut record.set.parts);
            record.set.parts = in_order(parts.into_iter().chain(added).chain(local).collect());
        })?;
        self.retry(id)
    }

    fn download(&self, id: u64, dir: &Path, links: Vec<Found>) -> Result<Vec<Part>> {
        let manager = &self.shared.manager;
        let mut parts: Vec<Part> = Vec::new();
        for link in links {
            let added = manager.add(AddRequest {
                url: link.url,
                dir: Some(dir.to_owned()),
                file_name: Some(link.name.clone()),
                group: Some(id),
                ..Default::default()
            });
            match added {
                Ok(download) => parts.push(Part {
                    id: download.id,
                    name: link.name,
                    path: None,
                    size: 0,
                }),
                Err(error) => {
                    for part in parts {
                        let _ = manager.remove(part.id);
                    }
                    return Err(error.into());
                }
            }
        }
        Ok(parts)
    }

    fn downloads<'a>(&'a self, set: &'a Set) -> impl Iterator<Item = (&'a Part, Download)> + 'a {
        let manager = &self.shared.manager;
        set.parts
            .iter()
            .filter(|part| part.path.is_none())
            .filter_map(|part| Some((part, manager.get(part.id)?)))
    }

    /// Descarga otra vez una parte que llegó mal. El archivo anterior se borra:
    /// quien llama ya lo ha confirmado con el usuario.
    pub fn redownload(&self, id: u64, part: u64) -> Result<()> {
        let set = self.get(id)?;
        if matches!(set.phase, Phase::Joining | Phase::Done) {
            return Err(Error::Busy);
        }
        let found = self.downloads(&set).find(|(p, _)| p.id == part);
        let (old, download) = found.ok_or(Error::NotFound)?;
        let link = Found {
            url: download.url.clone(),
            name: old.name.clone(),
            size: download.total,
        };
        self.shared.manager.remove(part)?;
        if let Some(path) = finished_in(&download, &set.parts_dir) {
            fs::remove_file(path)?;
        }
        let fresh = self.download(id, &set.parts_dir, vec![link])?;
        self.edit(id, |record| {
            for (slot, new) in record
                .set
                .parts
                .iter_mut()
                .filter(|p| p.id == part)
                .zip(fresh)
            {
                *slot = new;
            }
        })?;
        self.retry(id)
    }

    /// Mira qué conjuntos tienen ya todas sus partes y los junta. Se llama cada
    /// vez que una descarga termina, se analiza o desaparece.
    pub fn advance(&self) {
        let _deciding = self.shared.deciding.lock();
        for set in self.list() {
            if set.phase == Phase::Downloading {
                self.step(&set);
            }
        }
    }

    fn step(&self, set: &Set) {
        let Shared { manager, host, .. } = &*self.shared;
        let mut files = Vec::with_capacity(set.parts.len());
        let mut waiting = false;
        for part in &set.parts {
            // No se analiza aquí: se analiza lo que sale de juntarlas.
            if let Some(path) = &part.path {
                if !path.is_file() {
                    let error = Error::MissingVolume(part.name.clone());
                    return self.stop(set.id, Phase::Failed, &error);
                }
                files.push((part.name.clone(), path.clone()));
                continue;
            }
            let Some(download) = manager.get(part.id) else {
                return self.stop(
                    set.id,
                    Phase::Failed,
                    &Error::MissingVolume(part.name.clone()),
                );
            };
            if download.status != Status::Finished {
                waiting = true;
                continue;
            }
            match host.verdict(&download) {
                Verdict::Pending => waiting = true,
                Verdict::Danger => {
                    let error = format!("El análisis encontró una amenaza en «{}»", part.name);
                    return self.settle(set.id, |set| {
                        set.phase = Phase::Blocked;
                        set.error = Some(error);
                    });
                }
                Verdict::Clear => {}
            }
            match download.path {
                Some(path) if path.exists() => files.push((part.name.clone(), path)),
                _ => {
                    let error = Error::MissingVolume(part.name.clone());
                    return self.stop(set.id, Phase::Failed, &error);
                }
            }
        }
        if !waiting {
            self.start(set, files);
        }
    }

    fn start(&self, set: &Set, files: Vec<(String, PathBuf)>) {
        if self.shared.closing.load(Ordering::Relaxed) {
            return;
        }
        let progress = Arc::new(Progress::default());
        let work = free_folder(&set.dir, &format!("{} (juntando)", set.name));
        let mut password = None;
        let mut claimed = false;
        let edited = self.edit(set.id, |record| {
            // Solo quien cambia la fase lo junta, aunque lo intenten dos a la vez.
            claimed = record.set.phase == Phase::Downloading;
            if claimed {
                record.set.phase = Phase::Joining;
                record.set.error = None;
                record.work = Some(work.clone());
                password = record.password.clone();
                let mut running = self.shared.running.lock();
                running.insert(record.set.id, progress.clone());
            }
        });
        if edited.is_err() || !claimed {
            return;
        }
        tracing::info!(id = set.id, partes = files.len(), "juntando");
        let (this, set) = (self.clone(), set.clone());
        self.shared.runtime.spawn(async move {
            let result = this.run(&set, files, work, password, progress).await;
            this.finish(&set, result);
        });
    }

    async fn run(
        &self,
        set: &Set,
        files: Vec<(String, PathBuf)>,
        work: PathBuf,
        password: Option<String>,
        progress: Arc<Progress>,
    ) -> Result<Joined> {
        let _turn = self.shared.turn.lock().await;
        let password = password.as_deref().and_then(open_password);
        let (dest, name) = (set.dir.clone(), set.name.clone());
        let host = self.shared.host.clone();
        let parts = set.parts.iter().enumerate();
        let keep: HashSet<usize> = parts
            .filter_map(|(i, part)| part.path.as_ref().map(|_| i))
            .collect();
        let mut task = self.shared.runtime.spawn_blocking(move || {
            join(&Job {
                files: &files,
                keep: &keep,
                dest: &dest,
                name: &name,
                work: &work,
                password: password.as_deref(),
                progress: &progress,
                free_space: &|dir| host.free_space(dir),
            })
        });
        let mut tick = tokio::time::interval(TICK);
        loop {
            tokio::select! {
                result = &mut task => {
                    return result.unwrap_or_else(|error| {
                        Err(rafaga_core::Error::Internal(error.to_string()).into())
                    });
                }
                _ = tick.tick() => self.emit(set.id),
            }
        }
    }

    fn finish(&self, set: &Set, result: Result<Joined>) {
        self.shared.running.lock().remove(&set.id);
        match result {
            Ok(joined) => {
                tracing::info!(id = set.id, "juntado");
                for (index, path) in &joined.moved {
                    if let Some(part) = set.parts.get(*index) {
                        let _ = self.shared.manager.relocate(part.id, path.clone());
                    }
                }
                let _ = self.edit(set.id, |record| {
                    record.work = None;
                    record.password = None;
                    record.set.phase = Phase::Done;
                    record.set.path = Some(joined.path);
                    record.set.notice = joined.notice;
                    record.set.finished_at = Some(now());
                });
            }
            Err(error) => {
                tracing::info!(id = set.id, "no se pudo juntar");
                let phase = match error {
                    Error::NeedsPassword | Error::WrongPassword => Phase::Password,
                    // Ráfaga se está cerrando: se vuelve a empezar al abrirla.
                    Error::Cancelled => Phase::Downloading,
                    _ => Phase::Failed,
                };
                let _ = self.edit(set.id, |record| {
                    record.work = None;
                    record.set.phase = phase;
                    record.set.error = (phase != Phase::Downloading).then(|| error.to_string());
                    if phase == Phase::Password {
                        record.password = None;
                    }
                });
            }
        }
    }

    fn stop(&self, id: u64, phase: Phase, error: &Error) {
        self.settle(id, |set| {
            set.phase = phase;
            set.error = Some(error.to_string());
        });
    }

    fn settle(&self, id: u64, change: impl FnOnce(&mut Set)) {
        let _ = self.edit(id, |record| change(&mut record.set));
    }

    pub fn set_password(&self, id: u64, password: &str) -> Result<()> {
        let sealed = seal_password(Some(password))?;
        self.edit(id, |record| record.password = sealed)?;
        match self.get(id)?.phase {
            Phase::Password => self.retry(id),
            _ => Ok(()),
        }
    }

    /// Vuelve a intentarlo desde donde se quedó: lo ya descargado no se repite.
    pub fn retry(&self, id: u64) -> Result<()> {
        {
            let _deciding = self.shared.deciding.lock();
            if self.get(id)?.phase == Phase::Joining {
                return Err(Error::Busy);
            }
            self.edit(id, |record| {
                if record.set.phase != Phase::Done {
                    record.set.phase = Phase::Downloading;
                    record.set.error = None;
                }
            })?;
        }
        self.resume(id)?;
        self.advance();
        Ok(())
    }

    pub fn resume(&self, id: u64) -> Result<()> {
        self.each(id, |manager, download| {
            matches!(download.status, Status::Paused | Status::Failed)
                .then(|| manager.resume(download.id))
        })
    }

    pub fn pause(&self, id: u64) -> Result<()> {
        self.each(id, |manager, download| {
            (!matches!(download.status, Status::Finished | Status::Paused))
                .then(|| manager.pause(download.id))
        })
    }

    fn each(
        &self,
        id: u64,
        act: impl Fn(&Manager, &Download) -> Option<rafaga_core::Result<()>>,
    ) -> Result<()> {
        let set = self.get(id)?;
        for (_, download) in self.downloads(&set) {
            if let Some(Err(error)) = act(&self.shared.manager, &download) {
                // Cambió de estado mientras tanto: ya no hay nada que hacer con ella.
                tracing::debug!(%error, "parte sin cambios");
            }
        }
        Ok(())
    }

    /// Lo quita de la lista. Lo que ya se descargó o se juntó se queda en el disco.
    pub fn remove(&self, id: u64) -> Result<()> {
        let set = self.get(id)?;
        if let Some(progress) = self.shared.running.lock().get(&id) {
            progress.cancelled.store(true, Ordering::Relaxed);
        }
        self.shared.store.lock().sets.retain(|r| r.set.id != id);
        self.save();
        for part in set.parts.iter().filter(|p| p.path.is_none()) {
            let _ = self.shared.manager.remove(part.id);
        }
        self.tidy(set.parts_dir, set.parts.iter().map(|p| p.id).collect());
        let _ = self.shared.events.send(Event::Removed(id));
        Ok(())
    }

    /// Borra las partes de un conjunto ya juntado. Quien llama ya lo ha
    /// confirmado con el usuario.
    pub fn delete_parts(&self, id: u64) -> Result<()> {
        let set = self.get(id)?;
        if set.phase != Phase::Done {
            return Err(Error::Busy);
        }
        let mut gone = HashSet::new();
        let mut result = Ok(());
        for (part, download) in self.downloads(&set) {
            // Las sueltas que pasaron al resultado ya no están en esa carpeta.
            if let Some(path) = finished_in(&download, &set.parts_dir) {
                match fs::remove_file(path) {
                    Ok(()) => drop(gone.insert(part.id)),
                    Err(error) => result = Err(error.into()),
                }
            }
        }
        self.edit(id, |record| {
            record.set.parts.retain(|p| !gone.contains(&p.id))
        })?;
        for &id in &gone {
            let _ = self.shared.manager.remove(id);
        }
        self.tidy(set.parts_dir, gone.into_iter().collect());
        result
    }

    /// Quita la carpeta de las partes si queda vacía cuando las descargas `gone`
    /// terminen de irse: una que aún se está parando podría volver a crearla.
    fn tidy(&self, dir: PathBuf, gone: Vec<u64>) {
        let manager = self.shared.manager.clone();
        self.shared.runtime.spawn(async move {
            for _ in 0..200 {
                let leaving = gone.iter().any(|&id| manager.get(id).is_some());
                if !leaving {
                    match fs::read_dir(&dir).map(|mut entries| entries.next().is_none()) {
                        // Si entretanto apareciera algo dentro, `remove_dir` no lo toca.
                        Ok(true) if fs::remove_dir(&dir).is_ok() => return,
                        Ok(_) => {}
                        Err(_) => return,
                    }
                }
                tokio::time::sleep(TICK).await;
            }
        });
    }

    pub fn annotate(&self, id: u64, annotation: Option<serde_json::Value>) -> Result<()> {
        self.edit(id, |record| record.set.annotation = annotation)
    }

    /// Para lo que esté juntando y espera a que recoja.
    pub async fn shutdown(&self) {
        self.shared.closing.store(true, Ordering::Relaxed);
        for progress in self.shared.running.lock().values() {
            progress.cancelled.store(true, Ordering::Relaxed);
        }
        for _ in 0..100 {
            if self.shared.running.lock().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn edit(&self, id: u64, change: impl FnOnce(&mut Record)) -> Result<()> {
        {
            let mut store = self.shared.store.lock();
            let record = store.sets.iter_mut().find(|r| r.set.id == id);
            change(record.ok_or(Error::NotFound)?);
        }
        self.changed(id);
        Ok(())
    }

    fn changed(&self, id: u64) {
        self.save();
        self.emit(id);
    }

    fn emit(&self, id: u64) {
        if let Ok(set) = self.get(id) {
            let _ = self.shared.events.send(Event::Changed(Box::new(set)));
        }
    }

    fn save(&self) {
        // Con el candado puesto: si no, dos a la vez podrían dejar la versión vieja.
        let store = self.shared.store.lock();
        let saved = serde_json::to_vec(&*store)
            .map_err(rafaga_core::Error::from)
            .and_then(|raw| write_atomic(&self.shared.file, &raw));
        if let Err(error) = saved {
            tracing::error!(%error, "no se pudo guardar la lista de conjuntos");
        }
    }
}

fn load(file: &Path) -> Store {
    let Ok(raw) = fs::read(file) else {
        return Store::default();
    };
    serde_json::from_slice(&raw).unwrap_or_else(|error| {
        tracing::error!(%error, "la lista de conjuntos está dañada; se guarda una copia");
        let _ = fs::copy(file, file.with_extension("dañado.json"));
        Store::default()
    })
}

/// Valida los enlaces y archivos nuevos junto con las partes que ya había.
fn check(
    existing: &[Part],
    links: Vec<Found>,
    files: &[PathBuf],
) -> Result<(Vec<Found>, Vec<Part>)> {
    if links.is_empty() && files.is_empty() {
        return Err(Error::Empty);
    }
    if existing.len() + links.len() + files.len() > MAX_PARTS {
        return Err(Error::Unsupported("son demasiadas partes".into()));
    }
    let mut seen = HashSet::new();
    let mut checked = Vec::with_capacity(links.len());
    for mut link in links {
        link.name = sanitize_file_name(&link.name);
        if !seen.insert(link.url.clone()) {
            return Err(Error::SameLink(link.name));
        }
        checked.push(link);
    }
    let mut local: Vec<Part> = Vec::with_capacity(files.len());
    for path in files {
        let file = open_local(path)?;
        let mut known = existing.iter().chain(&local);
        if known.any(|p| p.path.as_ref() == Some(path)) {
            return Err(Error::SameFile(file.name));
        }
        local.push(Part {
            id: 0,
            name: file.name,
            path: Some(file.path),
            size: file.size,
        });
    }
    let parts = existing.iter().chain(&local).map(|p| &p.name);
    let names: Vec<String> = parts
        .chain(checked.iter().map(|l| &l.name))
        .cloned()
        .collect();
    plan(&names)?;
    Ok((checked, local))
}

/// La primera parte, la primera: así se descargan y se ven en orden.
fn in_order(parts: Vec<Part>) -> Vec<Part> {
    let names: Vec<String> = parts.iter().map(|p| p.name.clone()).collect();
    match plan(&names) {
        Ok(groups) => groups
            .iter()
            .flat_map(|g| &g.members)
            .map(|&i| parts[i].clone())
            .collect(),
        Err(_) => parts,
    }
}

/// Ruta de una parte terminada, si sigue en la carpeta de las partes.
fn finished_in(download: &Download, dir: &Path) -> Option<PathBuf> {
    let path = download.path.clone()?;
    let here = download.status == Status::Finished && path.parent() == Some(dir);
    (here && path.exists()).then_some(path)
}

fn seal_password(password: Option<&str>) -> Result<Option<String>> {
    let password = password.filter(|p| !p.is_empty());
    Ok(password.map(|p| seal(p.as_bytes())).transpose()?)
}

fn open_password(sealed: &str) -> Option<String> {
    String::from_utf8(unseal(sealed).ok()?).ok()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
