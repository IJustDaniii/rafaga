//! Descarga de un único archivo.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use parking_lot::Mutex;
use reqwest::header::{CONTENT_RANGE, ETAG, IF_RANGE, RANGE};
use reqwest::{Client, Response, StatusCode};
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::error::{Error, Result};
use crate::filename::{numbered, sanitize_file_name, Category};
use crate::http::{self, RemoteInfo, RequestHeaders};
use crate::limiter::RateLimiter;
use crate::ranges::RangeSet;
use crate::state::{part_path, remove_partial, PartState};
use crate::writer::{Piece, Writer};

const MIB: u64 = 1024 * 1024;
/// Por debajo de esto no compensa partir el trabajo de una conexión lenta.
const MIN_STEAL: u64 = 512 * 1024;
const MAX_RETRY_AFTER: Duration = Duration::from_secs(300);
const UNKNOWN: u64 = u64::MAX;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub connections: u8,
    /// Tamaño a partir del cual se descarga por segmentos.
    pub segment_threshold: u64,
    /// `None` elige entre 1 y 4 MB según el tamaño del archivo.
    pub chunk_size: Option<u64>,
    pub max_retries: u32,
    pub backoff_base: Duration,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            connections: 8,
            segment_threshold: 4 * MIB,
            chunk_size: None,
            max_retries: 6,
            backoff_base: Duration::from_millis(500),
            connect_timeout: Duration::from_secs(15),
            read_timeout: Duration::from_secs(30),
        }
    }
}

impl EngineConfig {
    fn chunk_for(&self, total: u64) -> u64 {
        self.chunk_size.unwrap_or(match total {
            0..=67_108_864 => MIB,
            67_108_865..=536_870_912 => 2 * MIB,
            _ => 4 * MIB,
        })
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

/// Contadores compartidos con quien observa la descarga.
#[derive(Debug)]
pub struct Progress {
    pub(crate) done: Mutex<RangeSet>,
    /// Bytes escritos en esta sesión, para medir la velocidad.
    received: AtomicU64,
    total: AtomicU64,
    connections: AtomicUsize,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            done: Mutex::default(),
            received: AtomicU64::new(0),
            total: AtomicU64::new(UNKNOWN),
            connections: AtomicUsize::new(0),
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
    let (mut info, whole) = probe_with_retries(ctx, job, cancel)
        .await
        .map_err(|e| (job.target.clone(), e))?;
    if force_single {
        info.accepts_ranges = false;
    }

    let saved = job
        .target
        .as_ref()
        .and_then(|t| Some((t, PartState::load(t)?)));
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
    let (size, sha256) = match info.size {
        Some(total) if info.accepts_ranges => {
            drop(whole);
            segmented(ctx, job, &info, total, state, &target, progress, cancel).await
        }
        _ => single(ctx, job, &info, whole, &target, progress, cancel).await,
    }
    .map_err(fail)?;

    let path = publish(&target).map_err(fail)?;
    Ok(Completed { path, size, sha256 })
}

async fn probe_with_retries(
    ctx: &EngineContext,
    job: &Job,
    cancel: &CancellationToken,
) -> Result<(RemoteInfo, Option<Response>)> {
    let mut attempt = 0;
    loop {
        let result = tokio::select! {
            () = cancel.cancelled() => return Err(Error::Cancelled),
            result = http::probe_open(&ctx.client, &job.url, &job.headers) => result,
        };
        let error = match result {
            Ok(found) => return Ok(found),
            Err(error) => error,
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
        wait(ctx.config.backoff(attempt), cancel).await?;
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

type WriterHandle = JoinHandle<Result<(u64, String)>>;

fn spawn_writer(writer: Writer) -> (mpsc::Sender<Piece>, WriterHandle) {
    let (tx, rx) = mpsc::channel(256);
    (tx, tokio::task::spawn_blocking(move || writer.run(rx)))
}

async fn join_writer(handle: WriterHandle) -> Result<(u64, String)> {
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
) -> Result<(u64, String)> {
    let mut attempt = 0;
    loop {
        // Sin rangos no hay forma de continuar: cada intento empieza de cero.
        progress.reset(RangeSet::default(), info.size);
        progress.connections.store(1, Ordering::Relaxed);
        let file = open_part(target, info.size, false)?;
        let (tx, handle) = spawn_writer(Writer {
            file,
            progress: progress.clone(),
            state: None,
        });
        let outcome = tokio::select! {
            () = cancel.cancelled() => Err(Error::Cancelled),
            r = stream_whole(ctx, job, info, first.take(), tx) => r,
        };
        // Si el escritor falló (disco lleno), su error es el que explica el resto.
        let (hashed, sha256) = join_writer(handle).await?;
        let error = match outcome {
            Ok(received) if hashed == received && info.size.is_none_or(|s| s == received) => {
                return Ok((received, sha256));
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

/// Tramo asignado a una conexión. Otra puede recortarle el final (`steal`).
struct Lease(Mutex<(u64, u64)>);

impl Lease {
    fn new(start: u64, end: u64) -> Arc<Self> {
        Arc::new(Self(Mutex::new((start, end))))
    }

    fn bounds(&self) -> (u64, u64) {
        *self.0.lock()
    }

    /// Reserva hasta `len` bytes: devuelve desde dónde y cuántos le tocan.
    fn claim(&self, len: u64) -> (u64, u64) {
        let mut range = self.0.lock();
        let start = range.0;
        let taken = len.min(range.1.saturating_sub(start));
        range.0 += taken;
        (start, taken)
    }

    fn steal(&self) -> Option<Arc<Self>> {
        let mut range = self.0.lock();
        let left = range.1.saturating_sub(range.0);
        if left < MIN_STEAL * 2 {
            return None;
        }
        let middle = range.0 + left / 2;
        let end = std::mem::replace(&mut range.1, middle);
        Some(Self::new(middle, end))
    }
}

/// Cola de trozos pendientes más los que están en curso.
struct Queue {
    pending: VecDeque<(u64, u64)>,
    active: Vec<Option<Arc<Lease>>>,
    live: usize,
}

impl Queue {
    fn new(gaps: &[(u64, u64)], chunk: u64, workers: usize) -> Self {
        // Con una sola conexión, pedir a trozos solo añadiría esperas.
        let step = if workers == 1 { u64::MAX } else { chunk.max(1) };
        let mut pending = VecDeque::new();
        for &(mut start, end) in gaps {
            while start < end {
                let stop = start.saturating_add(step).min(end);
                pending.push_back((start, stop));
                start = stop;
            }
        }
        Self {
            pending,
            active: vec![None; workers],
            live: workers,
        }
    }

    /// Siguiente tramo para la conexión `id`. Cuando la cola se vacía, parte
    /// por la mitad el tramo al que más le queda: nadie espera a la más lenta.
    fn next(&mut self, id: usize) -> Option<Arc<Lease>> {
        self.active[id] = None;
        let lease = match self.pending.pop_front() {
            Some((start, end)) => Some(Lease::new(start, end)),
            None => self
                .active
                .iter()
                .flatten()
                .max_by_key(|l| {
                    let (pos, end) = l.bounds();
                    end.saturating_sub(pos)
                })
                .and_then(|l| l.steal()),
        };
        if lease.is_none() {
            self.live -= 1;
        }
        self.active[id].clone_from(&lease);
        lease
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

#[allow(clippy::too_many_arguments)]
async fn segmented(
    ctx: &EngineContext,
    job: &Job,
    info: &RemoteInfo,
    total: u64,
    state: PartState,
    target: &Path,
    progress: &Arc<Progress>,
    cancel: &CancellationToken,
) -> Result<(u64, String)> {
    let done = RangeSet::from_pairs(&state.done);
    let resuming = done.covered() > 0;
    let gaps = done.missing(total);
    progress.reset(done, Some(total));
    let file = open_part(target, Some(total), resuming)?;
    state.save(target)?;

    let workers = if total > ctx.config.segment_threshold {
        usize::from(ctx.config.connections.clamp(1, 32))
    } else {
        1
    };
    let shared = Arc::new(Segmented {
        ctx: ctx.clone(),
        origin: job.url.clone(),
        headers: job.headers.clone(),
        current: Mutex::new(info.final_url.clone()),
        validator: info.validator().map(str::to_owned),
        etag: info.etag.clone(),
        total,
        queue: Mutex::new(Queue::new(&gaps, ctx.config.chunk_for(total), workers)),
        progress: progress.clone(),
    });
    let (tx, handle) = spawn_writer(Writer {
        file,
        progress: progress.clone(),
        state: Some((target.to_owned(), state)),
    });

    let stop = cancel.child_token();
    let mut set = JoinSet::new();
    for id in 0..workers {
        let (shared, tx, stop) = (shared.clone(), tx.clone(), stop.clone());
        set.spawn(async move {
            shared.progress.connections.fetch_add(1, Ordering::Relaxed);
            let result = tokio::select! {
                () = stop.cancelled() => Err(Error::Cancelled),
                r = shared.work(id, &tx) => r,
            };
            shared.progress.connections.fetch_sub(1, Ordering::Relaxed);
            result
        });
    }
    drop(tx);

    let mut failure = None;
    while let Some(joined) = set.join_next().await {
        let result = joined.unwrap_or_else(|e| Err(Error::Internal(e.to_string())));
        if let Err(error) = result {
            failure.get_or_insert(error);
            stop.cancel();
        }
    }
    let (hashed, sha256) = join_writer(handle).await?;
    match failure {
        Some(_) if cancel.is_cancelled() => Err(Error::Cancelled),
        Some(error) => Err(error),
        None if hashed == total && progress.downloaded() == total => Ok((total, sha256)),
        None => Err(Error::Incomplete),
    }
}

impl Segmented {
    async fn work(&self, id: usize, tx: &mpsc::Sender<Piece>) -> Result<()> {
        loop {
            let Some(lease) = self.queue.lock().next(id) else {
                return Ok(());
            };
            let mut attempt = 0;
            let mut last_pos = lease.bounds().0;
            while {
                let (pos, end) = lease.bounds();
                pos < end
            } {
                let Err(fault) = self.fetch(&lease, tx).await else {
                    continue;
                };
                // Si hubo avance, el contador de reintentos vuelve a empezar.
                let pos = lease.bounds().0;
                attempt = if pos > last_pos { 1 } else { attempt + 1 };
                last_pos = pos;

                let (error, pause, limit) = match fault {
                    Fault::Fatal(error) => return Err(error),
                    Fault::Refused(error) => {
                        let others_continue = self.queue.lock().retire(id);
                        return if others_continue { Ok(()) } else { Err(error) };
                    }
                    Fault::Retry(error, pause) => {
                        // Un 429/503 con más conexiones vivas suele ser un tope
                        // de conexiones: insistir solo lo empeora.
                        let limit = if pause.is_some() {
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
                tokio::time::sleep(pause.unwrap_or_default().max(backoff)).await;
            }
        }
    }

    async fn fetch(&self, lease: &Lease, tx: &mpsc::Sender<Piece>) -> Result<(), Fault> {
        let (start, end) = lease.bounds();
        let target = self.current.lock().clone();
        let mut request = http::request(&self.ctx.client, &self.origin, &target, &self.headers)
            .header(RANGE, format!("bytes={start}-{}", end - 1));
        if let Some(validator) = &self.validator {
            request = request.header(IF_RANGE, validator);
        }
        let response = request.send().await?;
        self.check(&response, start, &target)?;

        let mut body = response.bytes_stream();
        while let Some(data) = body.next().await {
            let mut data = data?;
            let (offset, taken) = lease.claim(data.len() as u64);
            if taken == 0 {
                return Ok(());
            }
            data.truncate(taken as usize);
            self.ctx.limiter.acquire(taken).await;
            if tx.send(Piece { offset, data }).await.is_err() {
                // El escritor ya devolvió su propio error, que es el que se muestra.
                return Err(Fault::Fatal(Error::Incomplete));
            }
        }
        let (pos, end) = lease.bounds();
        if pos < end {
            return Err(Fault::Retry(Error::Incomplete, None));
        }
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

    #[test]
    fn idle_connection_splits_the_slowest_lease() {
        let mut queue = Queue::new(&[(0, 4 * MIB)], 4 * MIB, 2);
        let slow = queue.next(0).unwrap();
        slow.claim(MIB);
        let stolen = queue.next(1).unwrap();
        assert_eq!(slow.bounds(), (MIB, 2 * MIB + MIB / 2));
        assert_eq!(stolen.bounds(), (2 * MIB + MIB / 2, 4 * MIB));
    }

    #[test]
    fn last_connection_cannot_retire() {
        let mut queue = Queue::new(&[(0, 3 * MIB)], MIB, 2);
        queue.next(0);
        queue.next(1);
        assert!(queue.retire(1));
        assert_eq!(queue.pending.front(), Some(&(MIB, 2 * MIB)));
        assert!(!queue.retire(0));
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
