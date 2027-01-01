//! Cola de descargas: simultaneidad, pausa, persistencia y eventos.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::engine::{
    self, Bottleneck, Destination, EngineConfig, EngineContext, EngineEvent, Job, Progress,
};
use crate::error::{Error, Result};
use crate::filename::Category;
use crate::http::{self, RemoteInfo, RequestHeaders};
use crate::limiter::RateLimiter;
use crate::mega::{self, Found};
use crate::{secret, state};

const TICK: Duration = Duration::from_millis(250);
/// Partes en que se resume el progreso para dibujarlo.
const BUCKETS: usize = 80;
/// Cada cuánto se mira el reloj al esperar por la cuota de Mega.
const CLOCK: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub download_dir: PathBuf,
    /// Conexiones por descarga, de 1 a 32, si no son automáticas.
    pub connections: u8,
    pub auto_connections: bool,
    pub max_concurrent: usize,
    /// Bytes por segundo entre todas las descargas; 0 es sin límite.
    pub speed_limit: u64,
    pub segment_threshold: u64,
    pub folders_by_type: BTreeMap<Category, PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            download_dir: PathBuf::from("."),
            connections: 8,
            auto_connections: true,
            max_concurrent: 3,
            speed_limit: 0,
            segment_threshold: EngineConfig::default().segment_threshold,
            folders_by_type: BTreeMap::new(),
        }
    }
}

impl Settings {
    fn normalized(mut self) -> Self {
        self.connections = self.connections.clamp(1, 32);
        self.max_concurrent = self.max_concurrent.clamp(1, 20);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Queued,
    Connecting,
    Downloading,
    Paused,
    Finished,
    Failed,
}

impl Status {
    fn is_running(self) -> bool {
        matches!(self, Self::Connecting | Self::Downloading)
    }
}

/// Foto de una descarga, lista para mostrarse o guardarse.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    pub id: u64,
    pub url: String,
    pub file_name: String,
    pub path: Option<PathBuf>,
    pub status: Status,
    pub total: Option<u64>,
    pub downloaded: u64,
    /// Bytes por segundo.
    #[serde(skip_deserializing, default)]
    pub speed: u64,
    #[serde(skip_deserializing, default)]
    pub eta_seconds: Option<u64>,
    #[serde(skip_deserializing, default)]
    pub connections: usize,
    #[serde(skip_deserializing, default)]
    pub bottleneck: Option<Bottleneck>,
    /// Porcentaje completado de cada parte del archivo, en orden.
    #[serde(default)]
    pub segments: Vec<u8>,
    pub resumable: bool,
    pub error: Option<String>,
    pub warning: Option<String>,
    pub sha256: Option<String>,
    pub created_at: u64,
    pub finished_at: Option<u64>,
    /// Si falló por algo que se arregla esperando, cuándo volverá a intentarse sola.
    #[serde(default)]
    pub retry_at: Option<u64>,
    /// Conjunto del que es una parte.
    #[serde(default)]
    pub group: Option<u64>,
    /// Datos de quien usa el motor (por ejemplo, el veredicto del análisis).
    #[serde(default)]
    pub annotation: Option<serde_json::Value>,
}

#[derive(Debug, Clone)]
pub enum Event {
    /// Alta, progreso o cambio de estado.
    Changed(Download),
    /// Terminó bien; el archivo ya está en su sitio.
    Finished(Download),
    Removed(u64),
}

#[derive(Debug, Clone, Default)]
pub struct AddRequest {
    pub url: String,
    pub headers: RequestHeaders,
    /// Carpeta elegida para esta descarga.
    pub dir: Option<PathBuf>,
    pub file_name: Option<String>,
    /// Conjunto del que es una parte.
    pub group: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    download: Download,
    /// Cabeceras cifradas con DPAPI.
    headers: Option<String>,
    dir: Option<PathBuf>,
    file_name: Option<String>,
}

struct Item {
    download: Download,
    headers: RequestHeaders,
    dir: Option<PathBuf>,
    file_name: Option<String>,
    running: Option<Running>,
}

struct Running {
    cancel: CancellationToken,
    /// Qué hacer cuando la tarea suelte los archivos.
    then: AfterStop,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AfterStop {
    Pause,
    Requeue,
    Remove,
}

struct Inner {
    items: Vec<Item>,
    settings: Settings,
    next_id: u64,
    closing: bool,
}

struct Shared {
    /// Para poder arrancar descargas desde cualquier hilo, como el de la ventana.
    runtime: tokio::runtime::Handle,
    inner: Mutex<Inner>,
    events: broadcast::Sender<Event>,
    running: watch::Sender<usize>,
    limiter: Arc<RateLimiter>,
    client: Client,
    config: EngineConfig,
    store: Option<PathBuf>,
}

/// Punto de entrada del motor. Clonarlo es barato: todos los clones comparten cola.
#[derive(Clone)]
pub struct Manager {
    shared: Arc<Shared>,
}

impl Manager {
    /// Debe llamarse dentro de un runtime de tokio. `store` es el JSON donde
    /// se conserva la lista entre sesiones.
    pub fn new(settings: Settings, config: EngineConfig, store: Option<PathBuf>) -> Result<Self> {
        let settings = settings.normalized();
        let items = store.as_ref().map(load).unwrap_or_default();
        let manager = Self {
            shared: Arc::new(Shared {
                runtime: tokio::runtime::Handle::current(),
                client: http::build_client(&config)?,
                limiter: Arc::new(RateLimiter::new(settings.speed_limit)),
                events: broadcast::channel(1024).0,
                running: watch::channel(0).0,
                inner: Mutex::new(Inner {
                    next_id: items.iter().map(|i| i.download.id + 1).max().unwrap_or(1),
                    items,
                    settings,
                    closing: false,
                }),
                config,
                store,
            }),
        };
        for download in manager.list() {
            if let Some(at) = download.retry_at {
                manager.retry_later(download.id, at);
            }
        }
        manager.pump();
        Ok(manager)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.shared.events.subscribe()
    }

    /// Todas las descargas, la más reciente primero.
    pub fn list(&self) -> Vec<Download> {
        let inner = self.shared.inner.lock();
        inner
            .items
            .iter()
            .rev()
            .map(|i| i.download.clone())
            .collect()
    }

    pub fn get(&self, id: u64) -> Option<Download> {
        let inner = self.shared.inner.lock();
        inner
            .items
            .iter()
            .find(|i| i.download.id == id)
            .map(|i| i.download.clone())
    }

    pub fn settings(&self) -> Settings {
        self.shared.inner.lock().settings.clone()
    }

    /// El límite de velocidad se aplica al momento; las conexiones, a las
    /// descargas que arranquen después.
    pub fn set_settings(&self, settings: Settings) {
        let settings = settings.normalized();
        self.shared.limiter.set_rate(settings.speed_limit);
        self.shared.inner.lock().settings = settings;
        self.pump();
    }

    /// Consulta un enlace sin añadirlo a la cola.
    pub async fn probe(&self, url: &str, headers: &RequestHeaders) -> Result<RemoteInfo> {
        let url = http::parse_url(url)?;
        let Shared { client, config, .. } = &*self.shared;
        match mega::parse(&url) {
            Some(link) => Ok(mega::resolve(client, &config.mega_api, &link?).await?.info),
            None => http::probe(client, &url, headers).await,
        }
    }

    /// Qué archivos hay detrás de un enlace. Casi siempre es uno; una carpeta
    /// de Mega puede traer varios.
    pub async fn inspect(&self, url: &str) -> Result<Vec<Found>> {
        let parsed = http::parse_url(url)?;
        if let Some(Ok(mega::Link::Folder {
            folder,
            key,
            inside,
        })) = mega::parse(&parsed)
        {
            let Shared { client, config, .. } = &*self.shared;
            return mega::files(client, &config.mega_api, &folder, &key, inside.as_deref()).await;
        }
        let info = self.probe(url, &RequestHeaders::default()).await?;
        let kind = info.content_type.as_deref().unwrap_or_default();
        if kind
            .trim_start()
            .to_ascii_lowercase()
            .starts_with("text/html")
        {
            return Err(Error::WebPage);
        }
        Ok(vec![Found {
            url: parsed.into(),
            name: info.file_name,
            size: info.size,
        }])
    }

    pub fn add(&self, request: AddRequest) -> Result<Download> {
        let url = http::parse_url(&request.url)?;
        let mega = mega::parse(&url).transpose()?;
        if matches!(mega, Some(mega::Link::Folder { .. })) {
            return Err(Error::MegaFolder);
        }
        let provisional = match &request.file_name {
            Some(name) => name.clone(),
            None if mega.is_some() => "Archivo de Mega".into(),
            None => crate::filename::from_response(None, &url, &url, None),
        };
        let download = {
            let mut inner = self.shared.inner.lock();
            let id = inner.next_id;
            inner.next_id += 1;
            let download = Download {
                id,
                url: url.into(),
                file_name: provisional,
                path: None,
                status: Status::Queued,
                total: None,
                downloaded: 0,
                speed: 0,
                eta_seconds: None,
                connections: 0,
                bottleneck: None,
                segments: Vec::new(),
                resumable: false,
                error: None,
                warning: None,
                sha256: None,
                created_at: now(),
                finished_at: None,
                retry_at: None,
                group: request.group,
                annotation: None,
            };
            inner.items.push(Item {
                download: download.clone(),
                headers: request.headers,
                dir: request.dir,
                file_name: request.file_name,
                running: None,
            });
            download
        };
        self.emit(Event::Changed(download.clone()));
        self.save();
        self.pump();
        Ok(download)
    }

    /// Límite de velocidad compartido, para otros usos del ancho de banda.
    pub fn limiter(&self) -> Arc<RateLimiter> {
        self.shared.limiter.clone()
    }

    /// Añade a la lista un archivo que ya está en disco y verificado (por ejemplo,
    /// uno recibido de un amigo). El llamante lo analiza como cualquier descarga.
    pub fn adopt(&self, path: PathBuf, size: u64, sha256: String, source: &str) -> Download {
        let download = {
            let mut inner = self.shared.inner.lock();
            let id = inner.next_id;
            inner.next_id += 1;
            let download = Download {
                id,
                url: format!("rafaga-envio:{source}"),
                file_name: file_name(&path),
                path: Some(path),
                status: Status::Finished,
                total: Some(size),
                downloaded: size,
                speed: 0,
                eta_seconds: None,
                connections: 0,
                bottleneck: None,
                segments: Vec::new(),
                resumable: false,
                error: None,
                warning: None,
                sha256: Some(sha256),
                created_at: now(),
                finished_at: Some(now()),
                retry_at: None,
                group: None,
                annotation: None,
            };
            inner.items.push(Item {
                download: download.clone(),
                headers: RequestHeaders::default(),
                dir: None,
                file_name: None,
                running: None,
            });
            download
        };
        self.emit(Event::Finished(download.clone()));
        self.save();
        download
    }

    pub fn pause(&self, id: u64) -> Result<()> {
        self.edit(id, |item| match &mut item.running {
            Some(running) => {
                running.then = AfterStop::Pause;
                running.cancel.cancel();
            }
            None if item.download.status == Status::Queued => {
                item.download.status = Status::Paused;
            }
            None => {}
        })
    }

    /// Reanuda una descarga en pausa o reintenta una fallida.
    pub fn resume(&self, id: u64) -> Result<()> {
        self.edit(id, |item| match &mut item.running {
            // Aún se está deteniendo: volverá a la cola cuando termine.
            Some(running) if running.cancel.is_cancelled() => running.then = AfterStop::Requeue,
            Some(_) => {}
            None if matches!(item.download.status, Status::Paused | Status::Failed) => {
                item.download.status = Status::Queued;
                item.download.error = None;
                item.download.warning = None;
                item.download.retry_at = None;
            }
            None => {}
        })
    }

    /// Quita la descarga de la lista. Si estaba a medias, borra sus archivos
    /// parciales; un archivo ya terminado nunca se toca.
    pub fn remove(&self, id: u64) -> Result<()> {
        let removed = {
            let mut inner = self.shared.inner.lock();
            let index = inner.index(id)?;
            if let Some(running) = &mut inner.items[index].running {
                running.then = AfterStop::Remove;
                running.cancel.cancel();
                None
            } else {
                Some(inner.items.remove(index))
            }
        };
        if let Some(item) = removed {
            self.discard(&item);
        }
        Ok(())
    }

    /// Quita de la lista todas las terminadas, menos las que son parte de un conjunto.
    pub fn clear_finished(&self) {
        let ids: Vec<u64> = {
            let mut inner = self.shared.inner.lock();
            let done =
                |i: &Item| i.download.status == Status::Finished && i.download.group.is_none();
            let ids = inner
                .items
                .iter()
                .filter(|i| done(i))
                .map(|i| i.download.id)
                .collect();
            inner.items.retain(|i| !done(i));
            ids
        };
        for id in ids {
            self.emit(Event::Removed(id));
        }
        self.save();
    }

    pub fn annotate(&self, id: u64, annotation: Option<serde_json::Value>) -> Result<()> {
        self.edit(id, |item| item.download.annotation = annotation)
    }

    /// Cambia la ruta de una descarga terminada (por ejemplo, tras moverla a cuarentena).
    pub fn relocate(&self, id: u64, path: PathBuf) -> Result<()> {
        self.edit(id, |item| item.download.path = Some(path))
    }

    /// Detiene todo guardando el avance. Lo que estaba activo seguirá solo en
    /// el próximo arranque.
    pub async fn shutdown(&self) {
        {
            let mut inner = self.shared.inner.lock();
            inner.closing = true;
            for running in inner.items.iter_mut().filter_map(|i| i.running.as_mut()) {
                if running.then == AfterStop::Pause && !running.cancel.is_cancelled() {
                    running.then = AfterStop::Requeue;
                }
                running.cancel.cancel();
            }
        }
        let mut active = self.shared.running.subscribe();
        let _ = tokio::time::timeout(Duration::from_secs(10), active.wait_for(|&n| n == 0)).await;
        self.save();
    }

    /// Vuelve a ponerla en la cola cuando llegue la hora, si nadie la tocó antes.
    fn retry_later(&self, id: u64, at: u64) {
        let manager = self.clone();
        self.shared.runtime.spawn(async move {
            // A ratos cortos: si el equipo se suspende, lo que cuenta es el reloj.
            while let Some(left) = at.checked_sub(now()).filter(|&left| left > 0) {
                tokio::time::sleep(Duration::from_millis(left).min(CLOCK)).await;
            }
            let waiting = |d: Download| d.status == Status::Failed && d.retry_at == Some(at);
            if manager.get(id).is_some_and(waiting) {
                let _ = manager.resume(id);
            }
        });
    }

    fn edit(&self, id: u64, change: impl FnOnce(&mut Item)) -> Result<()> {
        let download = {
            let mut inner = self.shared.inner.lock();
            let index = inner.index(id)?;
            change(&mut inner.items[index]);
            inner.items[index].download.clone()
        };
        self.emit(Event::Changed(download));
        self.save();
        self.pump();
        Ok(())
    }

    fn discard(&self, item: &Item) {
        if item.download.status != Status::Finished {
            if let Some(path) = &item.download.path {
                // Un antivirus puede tenerlo abierto un momento.
                if !state::remove_partial(path) {
                    let path = path.clone();
                    self.shared.runtime.spawn(async move {
                        for _ in 0..20 {
                            tokio::time::sleep(Duration::from_millis(500)).await;
                            if state::remove_partial(&path) {
                                return;
                            }
                        }
                    });
                }
            }
        }
        self.emit(Event::Removed(item.download.id));
        self.save();
        self.pump();
    }

    fn emit(&self, event: Event) {
        // Sin suscriptores `send` falla, y no pasa nada.
        let _ = self.shared.events.send(event);
    }

    fn save(&self) {
        let Some(store) = &self.shared.store else {
            return;
        };
        let inner = self.shared.inner.lock();
        let saved: Vec<Saved> = inner
            .items
            .iter()
            .map(|item| Saved {
                download: item.download.clone(),
                // Al terminar ya no hacen falta: no se conservan.
                headers: (!item.headers.is_empty() && item.download.status != Status::Finished)
                    .then(|| seal(&item.headers))
                    .flatten(),
                dir: item.dir.clone(),
                file_name: item.file_name.clone(),
            })
            .collect();
        let result = serde_json::to_vec(&saved)
            .map_err(Error::from)
            .and_then(|json| state::write_atomic(store, &json));
        if let Err(error) = result {
            tracing::error!(%error, "no se pudo guardar la lista de descargas");
        }
    }

    /// Arranca descargas en cola mientras queden huecos.
    fn pump(&self) {
        loop {
            let started = {
                let mut inner = self.shared.inner.lock();
                let active = inner.items.iter().filter(|i| i.running.is_some()).count();
                if inner.closing || active >= inner.settings.max_concurrent {
                    return;
                }
                let settings = inner.settings.clone();
                let waiting = inner
                    .items
                    .iter_mut()
                    .find(|i| i.download.status == Status::Queued && i.running.is_none());
                let Some(item) = waiting else { return };
                let Ok(url) = http::parse_url(&item.download.url) else {
                    item.download.status = Status::Failed;
                    item.download.error = Some(Error::InvalidUrl.to_string());
                    continue;
                };
                let cancel = CancellationToken::new();
                item.running = Some(Running {
                    cancel: cancel.clone(),
                    then: AfterStop::Pause,
                });
                item.download.status = Status::Connecting;
                item.download.error = None;
                let job = Job {
                    url,
                    headers: item.headers.clone(),
                    destination: Destination {
                        dir: item.dir.clone(),
                        default: settings.download_dir.clone(),
                        by_type: settings.folders_by_type.clone(),
                        file_name: item.file_name.clone(),
                    },
                    target: item.download.path.clone(),
                };
                let config = EngineConfig {
                    connections: if settings.auto_connections {
                        self.shared.config.connections
                    } else {
                        settings.connections
                    },
                    auto_connections: settings.auto_connections,
                    segment_threshold: settings.segment_threshold,
                    ..self.shared.config.clone()
                };
                (item.download.clone(), job, config, cancel)
            };
            let (download, job, config, cancel) = started;
            self.shared.running.send_modify(|n| *n += 1);
            let id = download.id;
            self.emit(Event::Changed(download));
            let manager = self.clone();
            self.shared.runtime.spawn(async move {
                manager.drive(id, job, config, cancel).await;
                manager.shared.running.send_modify(|n| *n -= 1);
                manager.pump();
            });
        }
    }

    async fn drive(&self, id: u64, job: Job, config: EngineConfig, cancel: CancellationToken) {
        let progress = Arc::new(Progress::default());
        let (tx, mut events) = mpsc::unbounded_channel();
        let ctx = EngineContext {
            client: self.shared.client.clone(),
            config,
            limiter: self.shared.limiter.clone(),
        };
        let mut task = tokio::spawn(engine::run(ctx, job, progress.clone(), tx, cancel));
        let mut tick = tokio::time::interval(TICK);
        let mut meter = Speedometer::new();
        let result = loop {
            tokio::select! {
                joined = &mut task => {
                    break joined.unwrap_or_else(|e| Err(Error::Internal(e.to_string())));
                }
                Some(event) = events.recv() => self.on_engine_event(id, event, &progress),
                _ = tick.tick() => {
                    let speed = meter.update(progress.received());
                    self.update(id, |d| {
                        refresh(d, &progress);
                        d.speed = speed;
                        d.eta_seconds = d.total.filter(|_| speed > 0)
                            .map(|t| t.saturating_sub(d.downloaded).div_ceil(speed));
                    });
                }
            }
        };
        while let Ok(event) = events.try_recv() {
            self.on_engine_event(id, event, &progress);
        }
        self.finish(id, result, &progress);
    }

    fn on_engine_event(&self, id: u64, event: EngineEvent, progress: &Progress) {
        self.update(id, |d| match event {
            EngineEvent::Started { target, resumable } => {
                d.file_name = file_name(&target);
                d.path = Some(target);
                d.resumable = resumable;
                d.status = Status::Downloading;
                refresh(d, progress);
            }
            EngineEvent::Warning(text) => d.warning = Some(text),
        });
        // La ruta del parcial debe sobrevivir a un cierre brusco.
        self.save();
    }

    fn finish(&self, id: u64, result: Result<engine::Completed>, progress: &Progress) {
        let mut removed = None;
        let mut retry_at = None;
        let event = {
            let mut inner = self.shared.inner.lock();
            let Ok(index) = inner.index(id) else { return };
            let item = &mut inner.items[index];
            let then = item.running.take().map_or(AfterStop::Pause, |r| r.then);
            let d = &mut item.download;
            d.speed = 0;
            d.eta_seconds = None;
            refresh(d, progress);
            d.connections = 0;
            d.bottleneck = None;
            let finished = match result {
                Ok(done) => {
                    d.status = Status::Finished;
                    d.file_name = file_name(&done.path);
                    d.path = Some(done.path);
                    d.total = Some(done.size);
                    d.downloaded = done.size;
                    d.sha256 = Some(done.sha256);
                    d.finished_at = Some(now());
                    d.segments.clear();
                    true
                }
                Err(Error::Cancelled) => {
                    d.status = match then {
                        AfterStop::Requeue => Status::Queued,
                        _ => Status::Paused,
                    };
                    false
                }
                Err(error) => {
                    tracing::warn!(id, %error, "descarga fallida");
                    d.status = Status::Failed;
                    d.error = Some(error.to_string());
                    if let Error::MegaQuota(wait) = error {
                        retry_at = Some(now() + wait.as_millis() as u64);
                        d.retry_at = retry_at;
                    }
                    false
                }
            };
            let download = d.clone();
            if then == AfterStop::Remove {
                removed = Some(inner.items.remove(index));
            }
            if finished {
                Event::Finished(download)
            } else {
                Event::Changed(download)
            }
        };
        match removed {
            Some(item) => self.discard(&item),
            None => {
                self.save();
                self.emit(event);
                if let Some(at) = retry_at {
                    self.retry_later(id, at);
                }
            }
        }
    }

    fn update(&self, id: u64, change: impl FnOnce(&mut Download)) {
        let download = {
            let mut inner = self.shared.inner.lock();
            let Ok(index) = inner.index(id) else { return };
            change(&mut inner.items[index].download);
            inner.items[index].download.clone()
        };
        self.emit(Event::Changed(download));
    }
}

impl Inner {
    fn index(&self, id: u64) -> Result<usize> {
        self.items
            .iter()
            .position(|i| i.download.id == id)
            .ok_or(Error::NotFound)
    }
}

fn refresh(download: &mut Download, progress: &Progress) {
    // Mientras conecta, el motor aún no sabe nada: se conserva lo anterior.
    if download.status.is_running() && progress.total().is_none() && progress.downloaded() == 0 {
        return;
    }
    download.total = progress.total().or(download.total);
    download.downloaded = progress.downloaded();
    download.connections = progress.connections();
    download.bottleneck = progress.bottleneck();
    download.segments = progress.histogram(BUCKETS);
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

fn seal(headers: &RequestHeaders) -> Option<String> {
    let sealed = serde_json::to_vec(headers)
        .map_err(Error::from)
        .and_then(|json| secret::seal(&json));
    sealed
        .inspect_err(|error| tracing::warn!(%error, "no se pudieron cifrar las cabeceras"))
        .ok()
}

fn load(store: &PathBuf) -> Vec<Item> {
    let Ok(raw) = std::fs::read(store) else {
        return Vec::new();
    };
    let saved: Vec<Saved> = match serde_json::from_slice(&raw) {
        Ok(saved) => saved,
        Err(error) => {
            tracing::error!(%error, "lista de descargas ilegible; se aparta una copia");
            let _ = std::fs::rename(store, store.with_extension("dañado.json"));
            return Vec::new();
        }
    };
    saved
        .into_iter()
        .map(|mut entry| {
            if entry.download.status.is_running() {
                entry.download.status = Status::Queued;
            }
            let headers = entry
                .headers
                .and_then(|sealed| secret::open(&sealed).ok())
                .and_then(|json| serde_json::from_slice(&json).ok())
                .unwrap_or_default();
            Item {
                download: entry.download,
                headers,
                dir: entry.dir,
                file_name: entry.file_name,
                running: None,
            }
        })
        .collect()
}

/// Media móvil de la velocidad: reacciona en un par de segundos sin dar saltos.
struct Speedometer {
    started: Instant,
    last: (Instant, u64),
    speed: f64,
}

impl Speedometer {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            started: now,
            last: (now, 0),
            speed: 0.0,
        }
    }

    fn update(&mut self, received: u64) -> u64 {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last.0).as_secs_f64();
        if elapsed > 0.05 {
            let instant = received.saturating_sub(self.last.1) as f64 / elapsed;
            // Al principio pesa más lo reciente para no arrancar desde cero.
            let warm = self.started.elapsed() > Duration::from_secs(2);
            self.speed += (instant - self.speed) * if warm { 0.12 } else { 0.5 };
            self.last = (now, received);
        }
        self.speed as u64
    }
}
