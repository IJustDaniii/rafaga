//! Descarga de un único archivo.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use parking_lot::Mutex;
use reqwest::header::{CONTENT_RANGE, ETAG, IF_RANGE, RANGE};
use reqwest::{Client, Response, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, Notify};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::error::{Error, Result};
use crate::filename::{numbered, sanitize_file_name, Category};
use crate::http::{self, RemoteInfo, RequestHeaders};
use crate::limiter::RateLimiter;
use crate::mega;
use crate::pacer::{Pacer, Step, MAX_CONNECTIONS};
use crate::ranges::RangeSet;
use crate::state::{part_path, remove_partial, PartState};
use crate::writer::{Hashed, Piece, Writer};

const MIB: u64 = 1024 * 1024;
/// Por debajo de esto no compensa partir el trabajo de una conexión lenta.
const MIN_STEAL: u64 = 256 * 1024;
/// Cuánto debería durar cada petición: si fueran cortas, en líneas rápidas se
/// perdería más tiempo pidiendo que recibiendo.
const LEASE_SECONDS: f64 = 2.0;
const MAX_LEASE: u64 = 16 * MIB;
/// La primera petición ya trae datos, no solo información.
const FIRST_REQUEST: u64 = 4 * MIB;
/// Silencio tras el que otra conexión puede quedarse con el tramo.
const STALLED: Duration = Duration::from_millis(1500);
/// Para que dos conexiones lentas no se quiten el mismo tramo sin parar.
const MAX_HANDOFFS: u8 = 3;
const IDLE_POLL: Duration = Duration::from_millis(100);
const PACER_TICK: Duration = Duration::from_millis(100);
const MAX_RETRY_AFTER: Duration = Duration::from_secs(300);
const UNKNOWN: u64 = u64::MAX;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub connections: u8,
    /// Abrir más conexiones, hasta 32, mientras la descarga se acelere.
    pub auto_connections: bool,
    /// Tamaño a partir del cual se descarga por segmentos.
    pub segment_threshold: u64,
    /// `None` lo ajusta a la velocidad de cada conexión.
    pub chunk_size: Option<u64>,
    pub max_retries: u32,
    pub backoff_base: Duration,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    /// Servidor al que se pregunta por los enlaces de Mega.
    pub mega_api: String,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            connections: 8,
            auto_connections: true,
            segment_threshold: 4 * MIB,
            chunk_size: None,
            max_retries: 6,
            backoff_base: Duration::from_millis(500),
            connect_timeout: Duration::from_secs(15),
            read_timeout: Duration::from_secs(30),
            mega_api: mega::API.into(),
        }
    }
}

impl EngineConfig {
    fn first_request(&self) -> u64 {
        self.chunk_size.unwrap_or(FIRST_REQUEST).max(1)
    }

    fn backoff(&self, attempt: u32) -> Duration {
        let base = self.backoff_base * 2u32.saturating_pow(attempt.saturating_sub(1).min(6));
        // Dispersión para que las conexiones no reintenten todas a la vez.
        base.mul_f64(0.75 + fastrand::f64() * 0.5)
    }
}

/// Dónde guardar el archivo. `dir` es una elección explícita y manda sobre todo.
#[derive(Debug, Clone, Default)]
pub struct Destination {
    pub dir: Option<PathBuf>,
    pub default: PathBuf,
    pub by_type: BTreeMap<Category, PathBuf>,
    pub file_name: Option<String>,
}

impl Destination {
    fn resolve(&self, info: &RemoteInfo) -> PathBuf {
        let name = match &self.file_name {
            Some(name) => sanitize_file_name(name),
            None => info.file_name.clone(),
        };
        let dir = self
            .dir
            .as_ref()
            .or_else(|| self.by_type.get(&Category::of(&name)?))
            .unwrap_or(&self.default);
        dir.join(name)
    }
}

#[derive(Debug, Clone)]
pub struct Job {
    pub url: Url,
    pub headers: RequestHeaders,
    pub destination: Destination,
    /// Archivo final de un intento anterior que quizá se pueda reanudar.
    pub target: Option<PathBuf>,
}

#[derive(Debug)]
pub struct Completed {
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub enum EngineEvent {
    Started { target: PathBuf, resumable: bool },
    Warning(String),
}

/// Qué impide que la descarga vaya más rápido, cuando se sabe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Bottleneck {
    /// Más conexiones no aceleran: el tope es la línea o el servidor entero.
    Line,
    /// Cada conexión va limitada y ya se usan todas las posibles.
    PerConnection,
    /// El servidor rechaza más conexiones.
    Refused,
    /// El servidor no admite descargar por partes.
    SingleConnection,
}

/// Contadores compartidos con quien observa la descarga.
#[derive(Debug)]
pub struct Progress {
    pub(crate) done: Mutex<RangeSet>,
    /// Bytes escritos en esta sesión, para medir la velocidad.
    received: AtomicU64,
    total: AtomicU64,
    connections: AtomicUsize,
    bottleneck: Mutex<Option<Bottleneck>>,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            done: Mutex::default(),
            received: AtomicU64::new(0),
            total: AtomicU64::new(UNKNOWN),
            connections: AtomicUsize::new(0),
            bottleneck: Mutex::new(None),
        }
    }
}

impl Progress {
    pub fn downloaded(&self) -> u64 {
        self.done.lock().covered()
    }

    pub fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    pub(crate) fn record(&self, start: u64, end: u64) {
        self.done.lock().insert(start, end);
        self.received.fetch_add(end - start, Ordering::Relaxed);
    }

    pub fn total(&self) -> Option<u64> {
        Some(self.total.load(Ordering::Relaxed)).filter(|&t| t != UNKNOWN)
    }

    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::Relaxed)
    }

    pub fn bottleneck(&self) -> Option<Bottleneck> {
        *self.bottleneck.lock()
    }

    fn set_bottleneck(&self, value: Option<Bottleneck>) {
        *self.bottleneck.lock() = value;
    }

    pub fn histogram(&self, buckets: usize) -> Vec<u8> {
        self.total()
            .map(|total| self.done.lock().histogram(total, buckets))
            .unwrap_or_default()
    }

    fn reset(&self, done: RangeSet, total: Option<u64>) {
        *self.done.lock() = done;
        self.total
            .store(total.unwrap_or(UNKNOWN), Ordering::Relaxed);
    }
}

#[derive(Clone)]
pub struct EngineContext {
    pub client: Client,
    pub config: EngineConfig,
    pub limiter: Arc<RateLimiter>,
}

/// Descarga `job` hasta el final, un error definitivo o la cancelación.
///
/// Al cancelar se conservan los archivos parciales para poder reanudar.
pub async fn run(
    ctx: EngineContext,
    mut job: Job,
    progress: Arc<Progress>,
    events: mpsc::UnboundedSender<EngineEvent>,
    cancel: CancellationToken,
) -> Result<Completed> {
    let mut force_single = false;
    let mut restarts = 0;
    loop {
        let result = run_once(&ctx, &job, force_single, &progress, &events, &cancel).await;
        progress.connections.store(0, Ordering::Relaxed);
        let (target, error) = match result {
            Ok(done) => return Ok(done),
            Err(failure) => failure,
        };
        let warning = match error {
            Error::RemoteChanged if restarts < 2 => {
                "El archivo cambió en el servidor: se empezó de cero"
            }
            Error::RangeIgnored if !force_single => {
                force_single = true;
                "El servidor dejó de admitir partes: se sigue con una sola conexión"
            }
            other => return Err(other),
        };
        restarts += 1;
        let _ = events.send(EngineEvent::Warning(warning.into()));
        if let Some(target) = target {
            remove_partial(&target);
            job.target = Some(target);
        }
    }
}

type Failure = (Option<PathBuf>, Error);

async fn run_once(
    ctx: &EngineContext,
    job: &Job,
    force_single: bool,
    progress: &Arc<Progress>,
    events: &mpsc::UnboundedSender<EngineEvent>,
    cancel: &CancellationToken,
) -> Result<Completed, Failure> {
    let saved = job
        .target
        .as_ref()
        .and_then(|t| Some((t, PartState::load(t)?)));
    // Al reanudar, el principio ya suele estar: basta con comprobar un byte.
    let ask = if saved.is_some() || force_single {
        1
    } else {
        ctx.config.first_request()
    };
    let located = match mega::parse(&job.url) {
        Some(link) => locate_in_mega(ctx, link, cancel).await,
        None => open_with_retries(ctx, job, ask, cancel).await,
    };
    let Located {
        mut info,
        response,
        mega,
    } = located.map_err(|e| (job.target.clone(), e))?;
    if force_single && mega.is_none() {
        info.accepts_ranges = false;
    }
    // La respuesta y la cancelación pudieron llegar a la vez: no se crea nada.
    if cancel.is_cancelled() {
        return Err((job.target.clone(), Error::Cancelled));
    }

    let (target, state) = match saved {
        Some((target, state)) if state.matches(&info) => {
            tracing::info!(done = state.done.len(), "reanudando descarga");
            (target.clone(), state)
        }
        stale => {
            if let Some((target, _)) = stale {
                let _ = events.send(EngineEvent::Warning(
                    "No se pudo confirmar que el archivo sea el mismo: se empezó de cero".into(),
                ));
                remove_partial(target);
            } else if let Some(target) = &job.target {
                remove_partial(target);
            }
            let target = reserve(&job.destination.resolve(&info)).map_err(|e| (None, e))?;
            (target, PartState::new(&info, info.size.unwrap_or(0)))
        }
    };
    let fail = |error| (Some(target.clone()), error);

    let _ = events.send(EngineEvent::Started {
        target: target.clone(),
        resumable: info.accepts_ranges,
    });
    let hashed = match info.size {
        Some(total) if info.accepts_ranges => {
            let first = response.filter(|_| ask > 1).map(|r| (r, ask.min(total)));
            segmented(
                ctx, job, &info, mega, total, state, first, &target, progress, cancel,
            )
            .await
        }
        _ => {
            let whole = response.filter(|r| r.status() == StatusCode::OK);
            single(ctx, job, &info, whole, &target, progress, cancel).await
        }
    }
    .map_err(fail)?;

    if !hashed.intact {
        // No se tira: hay archivos mal subidos que aun así sirven, y volver a
        // bajarlo daría lo mismo.
        let _ = events.send(EngineEvent::Warning(
            "El código de integridad de Mega no coincide: el archivo podría estar dañado".into(),
        ));
    }
    let path = publish(&target).map_err(fail)?;
    Ok(Completed {
        path,
        size: hashed.len,
        sha256: hashed.sha256,
    })
}

/// Un archivo del que ya se sabe todo lo necesario para descargarlo.
struct Located {
    info: RemoteInfo,
    /// Respuesta que ya trae el principio del archivo.
    response: Option<Response>,
    mega: Option<MegaSource>,
}

struct MegaSource {
    link: mega::Link,
    cipher: mega::Cipher,
    /// Solo una conexión renueva la dirección temporal; las demás la esperan.
    renewing: tokio::sync::Mutex<()>,
}

async fn locate_in_mega(
    ctx: &EngineContext,
    link: Result<mega::Link>,
    cancel: &CancellationToken,
) -> Result<Located> {
    let link = link?;
    let remote = tokio::select! {
        () = cancel.cancelled() => return Err(Error::Cancelled),
        remote = mega::resolve(&ctx.client, &ctx.config.mega_api, &link) => remote?,
    };
    Ok(Located {
        info: remote.info,
        response: None,
        mega: Some(MegaSource {
            link,
            cipher: remote.cipher,
            renewing: tokio::sync::Mutex::default(),
        }),
    })
}

async fn open_with_retries(
    ctx: &EngineContext,
    job: &Job,
    ask: u64,
    cancel: &CancellationToken,
) -> Result<Located> {
    let mut attempt = 0;
    loop {
        let result = tokio::select! {
            () = cancel.cancelled() => return Err(Error::Cancelled),
            result = http::open(&ctx.client, &job.url, &job.headers, ask) => result,
        };
        let (error, pause) = match result {
            Ok((info, response)) => {
                return Ok(Located {
                    info,
                    response: Some(response),
                    mega: None,
                })
            }
            Err((error, pause)) => (error, pause.unwrap_or_default()),
        };
        attempt += 1;
        let transient = match &error {
            Error::Network(_) => true,
            Error::Status(code) => is_transient(*code),
            _ => false,
        };
        if !transient || attempt > ctx.config.max_retries {
            return Err(error);
        }
        if pause > MAX_RETRY_AFTER {
            return Err(Error::Throttled);
        }
        wait(ctx.config.backoff(attempt).max(pause), cancel).await?;
    }
}

async fn wait(time: Duration, cancel: &CancellationToken) -> Result<()> {
    tokio::select! {
        () = cancel.cancelled() => Err(Error::Cancelled),
        () = tokio::time::sleep(time) => Ok(()),
    }
}

fn is_transient(status: u16) -> bool {
    matches!(status, 408 | 425 | 429 | 500 | 502 | 503 | 504)
}

/// Elige un nombre libre y crea ya su `.part`, para que dos descargas
/// simultáneas con el mismo nombre no se pisen.
fn reserve(wanted: &Path) -> Result<PathBuf> {
    let dir = wanted.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = wanted
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    for n in 0..10_000 {
        let candidate = dir.join(numbered(&name, n));
        if candidate.exists() {
            continue;
        }
        let part = part_path(&candidate);
        match OpenOptions::new().write(true).create_new(true).open(part) {
            Ok(_) => return Ok(candidate),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::Internal(
        "demasiados archivos con el mismo nombre".into(),
    ))
}

/// Pasa de `.part` al nombre definitivo sin sobrescribir nunca otro archivo.
fn publish(target: &Path) -> Result<PathBuf> {
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let path = (0..10_000)
        .map(|n| target.with_file_name(numbered(&name, n)))
        .find(|p| !p.exists())
        .ok_or_else(|| Error::Internal("demasiados archivos con el mismo nombre".into()))?;
    std::fs::rename(part_path(target), &path)?;
    remove_partial(target);
    Ok(path)
}

fn open_part(target: &Path, size: Option<u64>, keep: bool) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(!keep)
        .open(part_path(target))?;
    if let Some(size) = size {
        // Reserva el espacio: si no cabe, falla ahora y no al 90 %.
        file.set_len(size)?;
    }
    Ok(file)
}

type WriterHandle = JoinHandle<Result<Hashed>>;

fn spawn_writer(writer: Writer) -> (mpsc::Sender<Piece>, WriterHandle) {
    let (tx, rx) = mpsc::channel(256);
    (tx, tokio::task::spawn_blocking(move || writer.run(rx)))
}

async fn join_writer(handle: WriterHandle) -> Result<Hashed> {
    handle.await.map_err(|e| Error::Internal(e.to_string()))?
}

// ---------------------------------------------------------------- una conexión

async fn single(
    ctx: &EngineContext,
    job: &Job,
    info: &RemoteInfo,
    mut first: Option<Response>,
    target: &Path,
    progress: &Arc<Progress>,
    cancel: &CancellationToken,
) -> Result<Hashed> {
    let mut attempt = 0;
    loop {
        // Sin rangos no hay forma de continuar: cada intento empieza de cero.
        progress.reset(RangeSet::default(), info.size);
        progress.connections.store(1, Ordering::Relaxed);
        progress.set_bottleneck(Some(Bottleneck::SingleConnection));
        let file = open_part(target, info.size, false)?;
        let (tx, handle) = spawn_writer(Writer {
            file,
            progress: progress.clone(),
            state: None,
            cipher: None,
        });
        let outcome = tokio::select! {
            () = cancel.cancelled() => Err(Error::Cancelled),
            r = stream_whole(ctx, job, info, first.take(), tx) => r,
        };
        // Si el escritor falló (disco lleno), su error es el que explica el resto.
        let hashed = join_writer(handle).await?;
        let error = match outcome {
            Ok(received) if hashed.len == received && info.size.is_none_or(|s| s == received) => {
                return Ok(hashed);
            }
            Ok(_) => Error::Incomplete,
            Err(e) => e,
        };
        let transient = match &error {
            Error::Network(_) | Error::Incomplete => true,
            Error::Status(code) => is_transient(*code),
            _ => false,
        };
        attempt += 1;
        if !transient || attempt > ctx.config.max_retries {
            return Err(error);
        }
        tracing::debug!(attempt, %error, "reintentando desde cero");
        wait(ctx.config.backoff(attempt), cancel).await?;
    }
}

async fn stream_whole(
    ctx: &EngineContext,
    job: &Job,
    info: &RemoteInfo,
    first: Option<Response>,
    tx: mpsc::Sender<Piece>,
) -> Result<u64> {
    let response = match first {
        Some(response) => response,
        None if info.size == Some(0) => return Ok(0),
        None => {
            let request = http::request(&ctx.client, &job.url, &job.url, &job.headers);
            request.send().await?
        }
    };
    if response.status() != StatusCode::OK {
        return Err(Error::Status(response.status().as_u16()));
    }
    let mut offset = 0;
    let mut body = response.bytes_stream();
    while let Some(data) = body.next().await {
        let data = data?;
        let len = data.len() as u64;
        ctx.limiter.acquire(len).await;
        if tx.send(Piece { offset, data }).await.is_err() {
            return Err(Error::Incomplete);
        }
        offset += len;
    }
    Ok(offset)
}

// -------------------------------------------------------------- por segmentos

/// Tramo asignado a una conexión. Otra puede recortarle el final o, si se
/// queda parada, quitárselo entero.
struct Lease {
    range: Mutex<(u64, u64)>,
    begin: u64,
    since: Instant,
    last_data: Mutex<Instant>,
    handoffs: u8,
    /// Avisa a su dueña de que ya no tiene nada que esperar.
    taken: Notify,
}

impl Lease {
    fn new(start: u64, end: u64, handoffs: u8) -> Arc<Self> {
        let now = Instant::now();
        Arc::new(Self {
            range: Mutex::new((start, end)),
            begin: start,
            since: now,
            last_data: Mutex::new(now),
            handoffs,
            taken: Notify::new(),
        })
    }

    fn bounds(&self) -> (u64, u64) {
        *self.range.lock()
    }

    fn left(&self) -> u64 {
        let (pos, end) = self.bounds();
        end.saturating_sub(pos)
    }

    /// Bytes por segundo desde que se asignó, contando la espera inicial.
    fn rate(&self) -> f64 {
        let seconds = self.since.elapsed().as_secs_f64().max(0.001);
        (self.bounds().0 - self.begin) as f64 / seconds
    }

    /// Reserva hasta `len` bytes: devuelve desde dónde y cuántos le tocan.
    fn claim(&self, len: u64) -> (u64, u64) {
        *self.last_data.lock() = Instant::now();
        let mut range = self.range.lock();
        let start = range.0;
        let taken = len.min(range.1.saturating_sub(start));
        range.0 += taken;
        (start, taken)
    }

    fn steal_half(&self) -> Option<Arc<Self>> {
        let mut range = self.range.lock();
        let left = range.1.saturating_sub(range.0);
        if left < MIN_STEAL * 2 {
            return None;
        }
        let middle = range.0 + left / 2;
        let end = std::mem::replace(&mut range.1, middle);
        Some(Self::new(middle, end, self.handoffs))
    }

    /// ¿Va tan mal, comparada con las demás, que conviene volver a pedirlo?
    fn is_stuck(&self, typical: f64) -> bool {
        if self.handoffs >= MAX_HANDOFFS || self.since.elapsed() < STALLED {
            return false;
        }
        let rate = self.rate();
        let eta = self.left() as f64 / rate.max(1.0);
        self.last_data.lock().elapsed() >= STALLED
            || (rate < typical / 4.0 && eta > 2.0 * STALLED.as_secs_f64())
    }

    fn take_over(&self) -> Arc<Self> {
        let mut range = self.range.lock();
        let (pos, end) = *range;
        range.1 = pos;
        self.taken.notify_one();
        Self::new(pos, end, self.handoffs + 1)
    }
}

enum Next {
    Lease(Arc<Lease>),
    /// No queda nada libre, pero lo que está en curso aún podría fallar.
    Wait,
    Done,
}

/// Lo que falta por pedir más lo que está en curso.
struct Queue {
    pending: VecDeque<(u64, u64)>,
    active: Vec<Option<Arc<Lease>>>,
    live: usize,
    /// Conexiones que sobran: se van al terminar su tramo.
    surplus: usize,
    /// Velocidad habitual de una conexión.
    typical: f64,
    fixed_chunk: Option<u64>,
}

impl Queue {
    fn new(gaps: Vec<(u64, u64)>, fixed_chunk: Option<u64>) -> Self {
        Self {
            pending: gaps.into(),
            active: Vec::new(),
            live: 0,
            surplus: 0,
            typical: 0.0,
            fixed_chunk,
        }
    }

    fn join(&mut self) -> usize {
        self.active.push(None);
        self.live += 1;
        self.active.len() - 1
    }

    /// Tamaño del siguiente tramo, según lo que rinde quien lo pide.
    fn share(&self, rate: f64) -> u64 {
        if self.live == 1 {
            return u64::MAX;
        }
        if let Some(size) = self.fixed_chunk {
            return size.max(1);
        }
        let pending: u64 = self.pending.iter().map(|(start, end)| end - start).sum();
        // Hacia el final, tramos menores para que todas acaben a la vez.
        let fair = pending / (2 * self.live as u64);
        let wanted = if rate > 0.0 {
            (rate * LEASE_SECONDS) as u64
        } else {
            FIRST_REQUEST
        };
        wanted.min(fair).clamp(MIB, MAX_LEASE)
    }

    /// Asigna a `id` los primeros `len` bytes pendientes.
    fn assign(&mut self, id: usize, len: u64) -> Option<Arc<Lease>> {
        let (start, end) = self.pending.pop_front()?;
        let stop = start.saturating_add(len).min(end);
        if stop < end {
            self.pending.push_front((stop, end));
        }
        let lease = Lease::new(start, stop, 0);
        self.active[id] = Some(lease.clone());
        Some(lease)
    }

    /// Siguiente tramo para la conexión `id`. Cuando no queda nada por pedir,
    /// ayuda a la que más le falta: nadie espera a la más lenta.
    fn next(&mut self, id: usize) -> Next {
        let mut rate = 0.0;
        if let Some(lease) = self.active[id].take() {
            rate = lease.rate();
            let weight = if self.typical > 0.0 { 0.2 } else { 1.0 };
            self.typical += (rate - self.typical) * weight;
        }
        if self.surplus > 0 && self.live > 1 {
            self.surplus -= 1;
            self.live -= 1;
            return Next::Done;
        }
        let size = self.share(rate.max(self.typical));
        if let Some(lease) = self.assign(id, size) {
            return Next::Lease(lease);
        }
        let mut busy: Vec<_> = self.active.iter().flatten().collect();
        if busy.is_empty() {
            self.live -= 1;
            return Next::Done;
        }
        // `cached`: los demás hilos siguen avanzando, y un orden que cambia
        // mientras se ordena hace fallar a `sort_by_key`.
        busy.sort_by_cached_key(|lease| std::cmp::Reverse(lease.left()));
        let found = busy[0].steal_half().or_else(|| {
            busy.iter()
                .find(|lease| lease.left() > 0 && lease.is_stuck(self.typical))
                .map(|lease| lease.take_over())
        });
        match found {
            Some(lease) => {
                self.active[id] = Some(lease.clone());
                Next::Lease(lease)
            }
            None => Next::Wait,
        }
    }

    /// La conexión `id` abandona y devuelve lo suyo, salvo que sea la última.
    fn retire(&mut self, id: usize) -> bool {
        if self.live <= 1 {
            return false;
        }
        self.live -= 1;
        if let Some(lease) = self.active[id].take() {
            let (pos, end) = lease.bounds();
            if pos < end {
                self.pending.push_front((pos, end));
            }
        }
        true
    }
}

struct Segmented {
    ctx: EngineContext,
    origin: Url,
    headers: RequestHeaders,
    /// Dirección tras las redirecciones; se renueva si caduca.
    current: Mutex<Url>,
    validator: Option<String>,
    etag: Option<String>,
    total: u64,
    queue: Mutex<Queue>,
    progress: Arc<Progress>,
    /// El servidor rechazó alguna conexión: no se abren más.
    refused: AtomicBool,
    mega: Option<MegaSource>,
}

enum Fault {
    /// Reintentar, esperando lo que pida el servidor si lo dice.
    Retry(Error, Option<Duration>),
    /// El servidor rechaza esta conexión.
    Refused(Error),
    Fatal(Error),
}

impl From<reqwest::Error> for Fault {
    fn from(error: reqwest::Error) -> Self {
        Self::Retry(error.into(), None)
    }
}

/// Las conexiones de una descarga, que pueden aumentar sobre la marcha.
struct Crew {
    shared: Arc<Segmented>,
    tx: mpsc::Sender<Piece>,
    stop: CancellationToken,
    set: JoinSet<Result<()>>,
}

impl Crew {
    /// `first` es una respuesta ya abierta con el tramo que le corresponde.
    fn hire(&mut self, id: usize, first: Option<(Response, Arc<Lease>)>) {
        let (shared, tx, stop) = (self.shared.clone(), self.tx.clone(), self.stop.clone());
        self.set.spawn(async move {
            shared.progress.connections.fetch_add(1, Ordering::Relaxed);
            let result = tokio::select! {
                () = stop.cancelled() => Err(Error::Cancelled),
                r = shared.work(id, first, &tx) => r,
            };
            shared.progress.connections.fetch_sub(1, Ordering::Relaxed);
            result
        });
    }

    fn resize(&mut self, step: &Step) {
        let (Step::Grow(wanted) | Step::Shrink(wanted)) = *step else {
            return;
        };
        let ids: Vec<usize> = {
            let mut queue = self.shared.queue.lock();
            let staying = queue.live.saturating_sub(queue.surplus);
            queue.surplus = queue.live.saturating_sub(wanted);
            let missing = wanted.saturating_sub(queue.live.max(staying));
            (0..missing).map(|_| queue.join()).collect()
        };
        for id in ids {
            self.hire(id, None);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn segmented(
    ctx: &EngineContext,
    job: &Job,
    info: &RemoteInfo,
    mega: Option<MegaSource>,
    total: u64,
    state: PartState,
    first: Option<(Response, u64)>,
    target: &Path,
    progress: &Arc<Progress>,
    cancel: &CancellationToken,
) -> Result<Hashed> {
    let done = RangeSet::from_pairs(&state.done);
    let resuming = done.covered() > 0;
    let gaps = done.missing(total);
    progress.reset(done, Some(total));
    progress.set_bottleneck(None);
    let file = open_part(target, Some(total), resuming)?;
    state.save(target)?;

    let parallel = total > ctx.config.segment_threshold;
    let most = match &mega {
        Some(_) => mega::MAX_CONNECTIONS,
        None => MAX_CONNECTIONS,
    };
    let workers = if parallel {
        usize::from(ctx.config.connections).clamp(1, most)
    } else {
        1
    };
    let cipher = mega.as_ref().map(|m| m.cipher.clone());
    // Mega ya dice cuántas conexiones quiere: no se buscan más.
    let pacing = parallel && ctx.config.auto_connections && mega.is_none();
    let shared = Arc::new(Segmented {
        ctx: ctx.clone(),
        origin: job.url.clone(),
        headers: job.headers.clone(),
        current: Mutex::new(info.final_url.clone()),
        validator: info.validator().map(str::to_owned),
        etag: info.etag.clone(),
        total,
        queue: Mutex::new(Queue::new(gaps, ctx.config.chunk_size)),
        progress: progress.clone(),
        refused: AtomicBool::new(false),
        mega,
    });
    let (tx, handle) = spawn_writer(Writer {
        file,
        progress: progress.clone(),
        state: Some((target.to_owned(), state)),
        cipher,
    });

    let mut crew = Crew {
        shared: shared.clone(),
        tx,
        stop: cancel.child_token(),
        set: JoinSet::new(),
    };
    let (ids, mut first) = {
        let mut queue = shared.queue.lock();
        // Todas cuentan desde el principio, o la primera creería estar sola.
        let ids: Vec<usize> = (0..workers).map(|_| queue.join()).collect();
        let first = first.and_then(|(response, len)| Some((response, queue.assign(0, len)?)));
        (ids, first)
    };
    for id in ids {
        crew.hire(id, first.take());
    }

    let mut pacer = pacing.then(|| Pacer::new(workers, Instant::now()));
    let mut tick = tokio::time::interval(PACER_TICK);
    let mut failure = None;
    loop {
        tokio::select! {
            joined = crew.set.join_next() => {
                let Some(joined) = joined else { break };
                let result = joined.unwrap_or_else(|e| Err(Error::Internal(e.to_string())));
                if let Err(error) = result {
                    failure.get_or_insert(error);
                    crew.stop.cancel();
                }
            }
            _ = tick.tick(), if failure.is_none() => {
                if shared.refused.load(Ordering::Relaxed) {
                    progress.set_bottleneck(Some(Bottleneck::Refused));
                    pacer = None;
                }
                // Con un límite puesto por el usuario no hay nada que buscar.
                let Some(pacer) = pacer.as_mut().filter(|_| !ctx.limiter.is_active()) else {
                    continue;
                };
                let left = total.saturating_sub(progress.downloaded());
                let step = pacer.tick(Instant::now(), progress.received(), left);
                match step {
                    Step::Keep if pacer.at_limit() => {
                        progress.set_bottleneck(Some(Bottleneck::PerConnection));
                    }
                    Step::Keep => {}
                    Step::Grow(_) => progress.set_bottleneck(None),
                    Step::Shrink(_) => progress.set_bottleneck(Some(Bottleneck::Line)),
                }
                crew.resize(&step);
            }
        }
    }
    // Suelta el canal: es lo que indica al escritor que ya no llegará nada más.
    drop(crew);

    let hashed = join_writer(handle).await?;
    match failure {
        Some(_) if cancel.is_cancelled() => Err(Error::Cancelled),
        Some(error) => Err(error),
        None if hashed.len == total && progress.downloaded() == total => Ok(hashed),
        None => Err(Error::Incomplete),
    }
}

impl Segmented {
    async fn work(
        &self,
        id: usize,
        first: Option<(Response, Arc<Lease>)>,
        tx: &mpsc::Sender<Piece>,
    ) -> Result<()> {
        let (mut opened, mut given) = first.unzip();
        loop {
            let next = match given.take() {
                Some(lease) => Next::Lease(lease),
                None => self.queue.lock().next(id),
            };
            let lease = match next {
                Next::Lease(lease) => lease,
                Next::Done => return Ok(()),
                Next::Wait => {
                    tokio::time::sleep(IDLE_POLL).await;
                    continue;
                }
            };
            let mut attempt = 0;
            let mut last_pos = lease.bounds().0;
            while lease.left() > 0 {
                let Err(fault) = self.fetch(&lease, opened.take(), tx).await else {
                    continue;
                };
                // Si hubo avance, el contador de reintentos vuelve a empezar.
                let pos = lease.bounds().0;
                attempt = if pos > last_pos { 1 } else { attempt + 1 };
                last_pos = pos;

                let (error, pause, limit) = match fault {
                    Fault::Fatal(error) => return Err(error),
                    Fault::Refused(error) => {
                        self.refused.store(true, Ordering::Relaxed);
                        let others_continue = self.queue.lock().retire(id);
                        return if others_continue { Ok(()) } else { Err(error) };
                    }
                    Fault::Retry(error, pause) => {
                        // Un 429/503 con más conexiones vivas suele ser un tope
                        // de conexiones: insistir solo lo empeora.
                        let limit = if pause.is_some() {
                            self.refused.store(true, Ordering::Relaxed);
                            2
                        } else {
                            self.ctx.config.max_retries
                        };
                        (error, pause, limit)
                    }
                };
                tracing::debug!(id, attempt, %error, "fallo en un trozo");
                if attempt >= limit && self.queue.lock().retire(id) {
                    return Ok(());
                }
                if attempt > self.ctx.config.max_retries {
                    return Err(error);
                }
                if pause.is_some_and(|p| p > MAX_RETRY_AFTER) {
                    return Err(Error::Throttled);
                }
                let backoff = self.ctx.config.backoff(attempt);
                tokio::select! {
                    () = tokio::time::sleep(pause.unwrap_or_default().max(backoff)) => {}
                    () = lease.taken.notified() => {}
                }
            }
        }
    }

    /// Solo se puede interrumpir mientras espera a la red: entre reservar unos
    /// bytes y entregarlos al escritor no, o quedaría un hueco.
    async fn fetch(
        &self,
        lease: &Lease,
        opened: Option<Response>,
        tx: &mpsc::Sender<Piece>,
    ) -> Result<(), Fault> {
        let response = match opened {
            Some(response) => response,
            None => {
                let (start, end) = lease.bounds();
                if start >= end {
                    return Ok(());
                }
                let target = self.current.lock().clone();
                let request = self.request(&target, start, end);
                let response = tokio::select! {
                    response = request.send() => response?,
                    () = lease.taken.notified() => return Ok(()),
                };
                match &self.mega {
                    Some(mega) => {
                        self.check_mega(mega, &response, end - start, &target)
                            .await?
                    }
                    None => self.check(&response, start, &target)?,
                }
                response
            }
        };

        let mut body = response.bytes_stream();
        loop {
            let data = tokio::select! {
                data = body.next() => data,
                () = lease.taken.notified() => return Ok(()),
            };
            let Some(data) = data else { break };
            let mut data = data?;
            let (offset, taken) = lease.claim(data.len() as u64);
            if taken == 0 {
                return Ok(());
            }
            data.truncate(taken as usize);
            if let Some(mega) = &self.mega {
                data = mega.cipher.decrypt(offset, data).map_err(Fault::Fatal)?;
            }
            self.ctx.limiter.acquire(taken).await;
            if tx.send(Piece { offset, data }).await.is_err() {
                // El escritor ya devolvió su propio error, que es el que se muestra.
                return Err(Fault::Fatal(Error::Incomplete));
            }
        }
        if lease.left() > 0 {
            return Err(Fault::Retry(Error::Incomplete, None));
        }
        Ok(())
    }

    fn request(&self, target: &Url, start: u64, end: u64) -> reqwest::RequestBuilder {
        let last = end - 1;
        if self.mega.is_some() {
            // Mega quiere el tramo en la dirección, y nada de cabeceras ajenas.
            let mut url = target.clone();
            url.set_path(&format!("{}/{start}-{last}", target.path()));
            return self.ctx.client.get(url);
        }
        let request = http::request(&self.ctx.client, &self.origin, target, &self.headers)
            .header(RANGE, format!("bytes={start}-{last}"));
        match &self.validator {
            Some(validator) => request.header(IF_RANGE, validator),
            None => request,
        }
    }

    async fn check_mega(
        &self,
        mega: &MegaSource,
        response: &Response,
        len: u64,
        target: &Url,
    ) -> Result<(), Fault> {
        let status = response.status();
        let error = Error::Status(status.as_u16());
        match status.as_u16() {
            200 | 206 if response.content_length().is_none_or(|got| got == len) => Ok(()),
            200 | 206 => Err(Fault::Retry(Error::Incomplete, None)),
            509 => Err(Fault::Fatal(mega::quota(response.headers()))),
            429 | 503 => {
                let pause = http::retry_after(response.headers()).unwrap_or_default();
                Err(Fault::Retry(error, Some(pause)))
            }
            code if is_transient(code) => Err(Fault::Retry(error, None)),
            // La dirección temporal caducó: se pide otra.
            _ => match self.renew(mega, target).await {
                Ok(()) | Err(Error::Network(_)) => Err(Fault::Retry(error, None)),
                Err(error) => Err(Fault::Fatal(error)),
            },
        }
    }

    async fn renew(&self, mega: &MegaSource, stale: &Url) -> Result<()> {
        let _turn = mega.renewing.lock().await;
        if *self.current.lock() != *stale {
            return Ok(());
        }
        let config = &self.ctx.config;
        let fresh = mega::resolve(&self.ctx.client, &config.mega_api, &mega.link).await?;
        if fresh.info.etag != self.etag || fresh.info.size != Some(self.total) {
            return Err(Error::RemoteChanged);
        }
        *self.current.lock() = fresh.info.final_url;
        Ok(())
    }

    fn check(&self, response: &Response, start: u64, target: &Url) -> Result<(), Fault> {
        let status = response.status();
        let header = |name| response.headers().get(name).and_then(|v| v.to_str().ok());
        match status {
            StatusCode::PARTIAL_CONTENT => {
                let range = header(CONTENT_RANGE).and_then(http::parse_content_range);
                let same_range = range
                    .as_ref()
                    .is_some_and(|r| r.start == start && r.total.is_none_or(|t| t == self.total));
                let same_tag = match (&self.etag, header(ETAG)) {
                    (Some(expected), Some(actual)) => expected == actual,
                    _ => true,
                };
                if same_range && same_tag {
                    Ok(())
                } else {
                    Err(Fault::Fatal(Error::RemoteChanged))
                }
            }
            // Con `If-Range`, un 200 significa que el archivo ya es otro.
            StatusCode::OK if self.validator.is_some() => {
                let same = self.etag.is_some() && self.etag.as_deref() == header(ETAG);
                Err(Fault::Fatal(if same {
                    Error::RangeIgnored
                } else {
                    Error::RemoteChanged
                }))
            }
            StatusCode::OK => Err(Fault::Fatal(Error::RangeIgnored)),
            StatusCode::RANGE_NOT_SATISFIABLE => Err(Fault::Fatal(Error::RemoteChanged)),
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
                let pause = http::retry_after(response.headers()).unwrap_or_default();
                Err(Fault::Retry(Error::Status(status.as_u16()), Some(pause)))
            }
            _ if is_transient(status.as_u16()) => {
                Err(Fault::Retry(Error::Status(status.as_u16()), None))
            }
            // La dirección firmada pudo caducar: se vuelve a la original, que
            // redirigirá a una nueva.
            _ if *target != self.origin => {
                *self.current.lock() = self.origin.clone();
                Err(Fault::Retry(Error::Status(status.as_u16()), None))
            }
            _ => Err(Fault::Refused(Error::Status(status.as_u16()))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lease(next: Next) -> Arc<Lease> {
        match next {
            Next::Lease(lease) => lease,
            _ => panic!("sin tramo"),
        }
    }

    fn queue(total: u64, chunk: Option<u64>, workers: usize) -> Queue {
        let mut queue = Queue::new(vec![(0, total)], chunk);
        for _ in 0..workers {
            queue.join();
        }
        queue
    }

    #[test]
    fn idle_connection_splits_the_slowest_lease() {
        let mut queue = queue(4 * MIB, Some(4 * MIB), 2);
        let slow = lease(queue.next(0));
        slow.claim(MIB);
        let stolen = lease(queue.next(1));
        assert_eq!(slow.bounds(), (MIB, 2 * MIB + MIB / 2));
        assert_eq!(stolen.bounds(), (2 * MIB + MIB / 2, 4 * MIB));
    }

    #[test]
    fn last_connection_cannot_retire() {
        let mut queue = queue(3 * MIB, Some(MIB), 2);
        queue.next(0);
        queue.next(1);
        assert!(queue.retire(1));
        assert_eq!(queue.pending.front(), Some(&(MIB, 2 * MIB)));
        assert!(!queue.retire(0));
    }

    #[test]
    fn faster_connections_get_bigger_leases() {
        let queue = queue(4096 * MIB, None, 8);
        assert_eq!(queue.share(0.0), FIRST_REQUEST);
        assert_eq!(queue.share(1000.0), MIB);
        assert_eq!(queue.share(3.0 * MIB as f64), 6 * MIB);
        assert_eq!(queue.share(1e9), MAX_LEASE);
    }

    #[test]
    fn destination_prefers_explicit_folder() {
        let info = RemoteInfo {
            final_url: Url::parse("https://a.test/v.mp4").unwrap(),
            size: None,
            accepts_ranges: false,
            file_name: "v.mp4".into(),
            etag: None,
            last_modified: None,
            content_type: None,
        };
        let mut to = Destination {
            default: "d".into(),
            by_type: [(Category::Video, "videos".into())].into(),
            ..Default::default()
        };
        assert_eq!(to.resolve(&info), Path::new("videos").join("v.mp4"));
        to.dir = Some("x".into());
        to.file_name = Some("../otro.txt".into());
        assert_eq!(to.resolve(&info), Path::new("x").join("otro.txt"));
    }
}
