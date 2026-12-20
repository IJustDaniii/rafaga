//! El nodo: conexiones, invitaciones, ofertas y transferencias.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use iroh::address_lookup::MemoryLookup;
use iroh::endpoint::{presets, Connection, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey, TransportAddr};
use parking_lot::Mutex;
use rafaga_core::{sanitize_file_name, RateLimiter};
use serde::{Deserialize, Serialize};
use sha2::digest::common::hazmat::{SerializableState, SerializedState};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::error::{net, Error, Result};
use crate::store::{now, Contact, InRec, InviteRec, OutRec, Phase, Store};
use crate::wire::{read_msg, write_msg, Msg, ALPN};

const CHUNK: usize = 256 * 1024;
const INVITE_LIFE_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_INVITES: usize = 10;
const MAX_OPEN_OUT: usize = 50;
const MAX_PENDING_PER_PEER: usize = 20;
const MAX_OPEN_IN: usize = 100;
const MAX_NAME: usize = 1024;
const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
const SAVE_EVERY: Duration = Duration::from_secs(2);
const REFRESH: Duration = Duration::from_millis(250);
const CODE_PREFIX: &str = "rafaga1-";
const CHANGED: &str = "El archivo original cambió mientras se enviaba";

/// Un archivo recibido, verificado y ya en su carpeta.
pub struct Received {
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
    pub from: String,
}

/// Lo que el nodo necesita de la aplicación que lo usa.
pub trait Host: Send + Sync + 'static {
    /// Carpeta donde dejar un archivo recibido con ese nombre.
    fn download_dir(&self, file_name: &str) -> PathBuf;
    fn free_space(&self, dir: &Path) -> u64 {
        crate::space::free(dir)
    }
    /// El archivo llegó entero y con el SHA-256 correcto.
    fn received(&self, file: Received);
}

/// Averías provocadas, solo para pruebas.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Fault {
    #[default]
    None,
    /// El emisor miente en el SHA-256 final.
    WrongHash,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Network {
    /// Servidores públicos de n0 para encontrarse y como intermediario.
    #[default]
    Internet,
    /// Sin servidores externos: las direcciones viajan en la invitación. Para pruebas.
    Local,
}

pub struct Config {
    /// Archivo JSON donde se guardan contactos y envíos.
    pub data_file: PathBuf,
    /// Distingue copias de prueba que comparten usuario de Windows.
    pub copy: String,
    /// Clave privada; si falta se usa el Administrador de credenciales.
    pub secret: Option<[u8; 32]>,
    pub network: Network,
    pub fault: Fault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Out,
    In,
}

/// Un envío o recepción tal como lo ve la interfaz.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Transfer {
    pub id: String,
    pub direction: Direction,
    pub peer: String,
    pub peer_name: String,
    pub name: String,
    pub size: u64,
    pub done: u64,
    pub speed: u64,
    pub phase: Phase,
    /// Los datos pasan por un intermediario: más lento.
    pub relay: bool,
    pub error: Option<String>,
    pub created: u64,
    pub finished: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactView {
    pub id: String,
    pub name: String,
    pub connected: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub name: String,
    pub contacts: Vec<ContactView>,
    pub transfers: Vec<Transfer>,
    /// Si la red ya está en marcha.
    pub running: bool,
}

#[derive(Debug, Clone)]
pub enum Event {
    Transfer(Transfer),
    /// Oferta nueva que espera respuesta.
    Incoming(Transfer),
    Removed(String),
    Contacts,
}

struct Live {
    done: u64,
    speed: f64,
    last: Instant,
    last_done: u64,
    relay: bool,
}

impl Live {
    fn new(done: u64) -> Self {
        Self {
            done,
            speed: 0.0,
            last: Instant::now(),
            last_done: done,
            relay: false,
        }
    }
}

struct Shared {
    store: Arc<Store>,
    live: Mutex<HashMap<String, Live>>,
    events: broadcast::Sender<Event>,
    host: Arc<dyn Host>,
    limiter: Arc<RateLimiter>,
    fault: Fault,
    running: Mutex<HashSet<String>>,
    cancels: Mutex<HashMap<String, CancellationToken>>,
    hashes: Mutex<HashMap<u64, String>>,
    connected: Mutex<HashSet<String>>,
}

fn out_id(offer: u64) -> String {
    format!("out-{offer}")
}

fn in_id(peer: &str, offer: u64) -> String {
    format!("in-{peer}-{offer}")
}

enum Key {
    Out(u64),
    In(String, u64),
}

fn parse_id(id: &str) -> Option<Key> {
    if let Some(rest) = id.strip_prefix("out-") {
        return Some(Key::Out(rest.parse().ok()?));
    }
    let rest = id.strip_prefix("in-")?;
    let (peer, offer) = rest.rsplit_once('-')?;
    Some(Key::In(peer.to_owned(), offer.parse().ok()?))
}

struct Facts<'a> {
    peer: &'a str,
    name: &'a str,
    size: u64,
    phase: Phase,
    error: Option<String>,
    created: u64,
    finished: Option<u64>,
    saved: u64,
}

impl Shared {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn view(&self, id: &str) -> Option<Transfer> {
        let live = self.live.lock();
        let live = live.get(id);
        self.store.read(|d| {
            let (direction, facts) = match parse_id(id)? {
                Key::Out(offer) => {
                    let o = d.outgoing.iter().find(|o| o.offer == offer)?;
                    let facts = Facts {
                        peer: &o.peer,
                        name: &o.name,
                        size: o.size,
                        phase: o.phase,
                        error: o.error.clone(),
                        created: o.created,
                        finished: o.finished,
                        saved: 0,
                    };
                    (Direction::Out, facts)
                }
                Key::In(peer, offer) => {
                    let i = d
                        .incoming
                        .iter()
                        .find(|i| i.offer == offer && i.peer == peer)?;
                    let facts = Facts {
                        peer: &i.peer,
                        name: &i.name,
                        size: i.size,
                        phase: i.phase,
                        error: i.error.clone(),
                        created: i.created,
                        finished: i.finished,
                        saved: i.received,
                    };
                    (Direction::In, facts)
                }
            };
            let peer_name = d
                .contact(facts.peer)
                .map_or_else(|| "Alguien".to_owned(), |c| c.name.clone());
            let done = match facts.phase {
                Phase::Done => facts.size,
                _ => live.map_or(facts.saved, |l| l.done).min(facts.size),
            };
            let active = facts.phase == Phase::Active;
            Some(Transfer {
                id: id.to_owned(),
                direction,
                peer: facts.peer.to_owned(),
                peer_name,
                name: facts.name.to_owned(),
                size: facts.size,
                done,
                speed: if active {
                    live.map_or(0, |l| l.speed as u64)
                } else {
                    0
                },
                phase: facts.phase,
                relay: active && live.is_some_and(|l| l.relay),
                error: facts.error,
                created: facts.created,
                finished: facts.finished,
            })
        })
    }

    fn emit_transfer(&self, id: &str) {
        if let Some(view) = self.view(id) {
            self.emit(Event::Transfer(view));
        }
    }

    /// Anota el avance y avisa a la interfaz como mucho cuatro veces por segundo.
    fn progress(&self, id: &str, done: u64, relay: Option<bool>) {
        let due = {
            let mut live = self.live.lock();
            let l = live.entry(id.to_owned()).or_insert_with(|| Live::new(done));
            l.done = done;
            if let Some(relay) = relay {
                l.relay = relay;
            }
            let elapsed = l.last.elapsed();
            if elapsed >= REFRESH {
                let instant = done.saturating_sub(l.last_done) as f64 / elapsed.as_secs_f64();
                l.speed += (instant - l.speed) * 0.35;
                l.last = Instant::now();
                l.last_done = done;
                true
            } else {
                false
            }
        };
        if due {
            self.emit_transfer(id);
        }
    }

    fn calm(&self, id: &str) {
        if let Some(l) = self.live.lock().get_mut(id) {
            l.speed = 0.0;
        }
    }
}

struct Inner {
    shared: Arc<Shared>,
    endpoint: Endpoint,
    lookup: MemoryLookup,
    network: Network,
    conns: Mutex<HashMap<String, Connection>>,
    stop: CancellationToken,
}

/// La red en marcha. Clonarlo es barato.
#[derive(Clone)]
pub struct Node(Arc<Inner>);

/// Por qué se interrumpe una recepción.
enum Flow {
    /// Red caída o el otro ausente: se vuelve a intentar.
    Retry(String),
    Fatal(String),
    Stopped,
}

impl From<Error> for Flow {
    fn from(error: Error) -> Self {
        match error {
            Error::Connect(_) | Error::Protocol => Self::Retry(error.to_string()),
            other => Self::Fatal(other.to_string()),
        }
    }
}

impl From<std::io::Error> for Flow {
    fn from(error: std::io::Error) -> Self {
        Self::Fatal(Error::Io(error).to_string())
    }
}

impl Node {
    async fn start(shared: Arc<Shared>, cfg: &Config) -> Result<Self> {
        let secret = match cfg.secret {
            Some(bytes) => SecretKey::from_bytes(&bytes),
            None => SecretKey::from_bytes(&crate::identity::load_or_create(&cfg.copy)?),
        };
        let lookup = MemoryLookup::new();
        let builder = match cfg.network {
            Network::Internet => Endpoint::builder(presets::N0),
            Network::Local => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
        };
        let endpoint = builder
            .secret_key(secret)
            .alpns(vec![ALPN.to_vec()])
            .address_lookup(lookup.clone())
            .bind()
            .await
            .map_err(net)?;
        let node = Self(Arc::new(Inner {
            shared,
            endpoint,
            lookup,
            network: cfg.network,
            conns: Mutex::default(),
            stop: CancellationToken::new(),
        }));
        tokio::spawn(node.clone().accept_loop());
        node.resume_all();
        Ok(node)
    }

    fn shared(&self) -> &Shared {
        &self.0.shared
    }

    pub fn id(&self) -> String {
        self.0.endpoint.id().to_string()
    }

    /// Dirección completa de este nodo, para pruebas en red local.
    pub fn address(&self) -> EndpointAddr {
        self.0.endpoint.addr()
    }

    /// Enseña a este nodo cómo llegar a otro sin servidores. Para pruebas.
    pub fn add_hint(&self, addr: EndpointAddr) {
        self.0.lookup.add_endpoint_info(addr);
    }

    /// Corta todas las conexiones abiertas, como un corte de red. Para pruebas.
    pub fn drop_connections(&self) {
        let conns: Vec<Connection> = self.0.conns.lock().drain().map(|(_, c)| c).collect();
        for conn in conns {
            conn.close(9u32.into(), b"corte");
        }
    }

    pub async fn shutdown(&self) {
        self.0.stop.cancel();
        self.0.endpoint.close().await;
    }

    // ---------------------------------------------------------------- red

    async fn accept_loop(self) {
        loop {
            let incoming = tokio::select! {
                () = self.0.stop.cancelled() => return,
                next = self.0.endpoint.accept() => match next {
                    Some(incoming) => incoming,
                    None => return,
                },
            };
            let node = self.clone();
            tokio::spawn(async move {
                let Ok(accepting) = incoming.accept() else {
                    return;
                };
                let Ok(conn) = accepting.await else {
                    return;
                };
                node.register(conn);
            });
        }
    }

    /// Guarda la conexión y atiende los flujos que abra el otro lado.
    fn register(&self, conn: Connection) {
        let peer = conn.remote_id().to_string();
        self.0.conns.lock().insert(peer.clone(), conn.clone());
        self.0.shared.connected.lock().insert(peer.clone());
        self.0.shared.emit(Event::Contacts);
        let node = self.clone();
        tokio::spawn(async move {
            node.serve_conn(conn, peer).await;
        });
    }

    async fn serve_conn(&self, conn: Connection, peer: String) {
        loop {
            let known = self.is_contact(&peer);
            let accepted = if known {
                conn.accept_bi().await.ok()
            } else {
                // Un desconocido solo puede traer una invitación, y pronto.
                match tokio::time::timeout(Duration::from_secs(15), conn.accept_bi()).await {
                    Ok(streams) => streams.ok(),
                    Err(_) => {
                        conn.close(2u32.into(), b"no");
                        None
                    }
                }
            };
            let Some((send, recv)) = accepted else {
                break;
            };
            let node = self.clone();
            let (conn, peer) = (conn.clone(), peer.clone());
            tokio::spawn(async move {
                if let Err(error) = node.handle_stream(&conn, &peer, send, recv).await {
                    tracing::debug!(%error, "flujo de envío terminado con error");
                }
            });
        }
        let mut conns = self.0.conns.lock();
        if conns
            .get(&peer)
            .is_some_and(|c| c.stable_id() == conn.stable_id())
        {
            conns.remove(&peer);
            drop(conns);
            self.0.shared.connected.lock().remove(&peer);
            self.0.shared.emit(Event::Contacts);
        }
    }

    fn is_contact(&self, peer: &str) -> bool {
        self.shared().store.read(|d| d.contact(peer).is_some())
    }

    async fn connection(&self, peer: &str) -> Result<Connection> {
        let cached = self.0.conns.lock().get(peer).cloned();
        if let Some(conn) = cached.filter(|c| c.close_reason().is_none()) {
            return Ok(conn);
        }
        let id: EndpointId = peer.parse().map_err(|_| Error::UnknownContact)?;
        let attempt = self.0.endpoint.connect(EndpointAddr::new(id), ALPN);
        let conn = tokio::time::timeout(Duration::from_secs(20), attempt)
            .await
            .map_err(|_| Error::Connect("se agotó el tiempo de espera".into()))?
            .map_err(net)?;
        self.register(conn.clone());
        Ok(conn)
    }

    fn via_relay(conn: &Connection) -> bool {
        conn.paths().iter().any(|p| p.is_selected() && p.is_relay())
    }

    fn relay_to(&self, peer: &str) -> Option<bool> {
        self.0.conns.lock().get(peer).map(Self::via_relay)
    }

    async fn handle_stream(
        &self,
        conn: &Connection,
        peer: &str,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> Result<()> {
        let msg = tokio::time::timeout(CONTROL_TIMEOUT, read_msg(&mut recv))
            .await
            .map_err(|_| Error::Protocol)??;
        if !self.is_contact(peer) && !matches!(msg, Msg::Invite { .. }) {
            // A los desconocidos no se les dice nada.
            conn.close(1u32.into(), b"no");
            return Ok(());
        }
        match msg {
            Msg::Invite { token, name } => self.serve_invite(peer, &token, &name, send).await,
            Msg::Offer {
                offer,
                name,
                size,
                mtime,
                from,
            } => {
                self.serve_offer(conn, peer, (offer, name, size, mtime), &from, send)
                    .await
            }
            Msg::Get { offer, start } => self.serve_get(peer, offer, start, send).await,
            Msg::Fin { offer } => self.serve_fin(peer, offer, send, recv).await,
            Msg::Cancel { offer, by_sender } => {
                self.on_cancel(peer, offer, by_sender);
                Ok(())
            }
            _ => {
                let reason = "mensaje inesperado".to_owned();
                write_msg(&mut send, &Msg::Refused { reason }).await?;
                finish(send)
            }
        }
    }

    // ---------------------------------------------------------- invitaciones

    fn my_name(&self) -> String {
        self.shared().store.read(|d| d.name.clone())
    }

    /// Crea un código de un solo uso, válido 24 horas.
    pub fn create_invite(&self) -> String {
        let token = URL_SAFE_NO_PAD.encode(std::array::from_fn::<u8, 16, _>(|_| fastrand::u8(..)));
        let now = now();
        self.shared().store.edit(|d| {
            d.invites.retain(|i| i.expires > now);
            while d.invites.len() >= MAX_INVITES {
                d.invites.remove(0);
            }
            d.invites.push(InviteRec {
                token: token.clone(),
                expires: now + INVITE_LIFE_MS,
                used_by: None,
            });
        });
        let addrs: Vec<String> = match self.0.network {
            Network::Local => self
                .0
                .endpoint
                .addr()
                .ip_addrs()
                .map(ToString::to_string)
                .collect(),
            Network::Internet => Vec::new(),
        };
        let body = Invite {
            v: 1,
            id: self.id(),
            name: self.my_name(),
            token,
            addrs,
        };
        let json = serde_json::to_vec(&body).unwrap_or_default();
        format!("{CODE_PREFIX}{}", URL_SAFE_NO_PAD.encode(json))
    }

    async fn serve_invite(
        &self,
        peer: &str,
        token: &str,
        name: &str,
        mut send: SendStream,
    ) -> Result<()> {
        let now = now();
        let name = clean_name(name);
        let accepted = self.shared().store.edit(|d| {
            d.invites.retain(|i| i.expires > now);
            let Some(invite) = d.invites.iter_mut().find(|i| i.token == token) else {
                return false;
            };
            if invite.used_by.as_deref().is_some_and(|u| u != peer) {
                return false;
            }
            invite.used_by = Some(peer.to_owned());
            match d.contacts.iter_mut().find(|c| c.id == peer) {
                Some(contact) => contact.name.clone_from(&name),
                None => d.contacts.push(Contact {
                    id: peer.to_owned(),
                    name: name.clone(),
                    added: now,
                }),
            }
            true
        });
        if accepted {
            self.shared().emit(Event::Contacts);
            let reply = Msg::InviteOk {
                name: self.my_name(),
            };
            write_msg(&mut send, &reply).await?;
        } else {
            let reason = "invitación no válida".to_owned();
            write_msg(&mut send, &Msg::Refused { reason }).await?;
        }
        finish(send)
    }

    /// Usa el código de un amigo; los dos quedan como contactos.
    pub async fn join(&self, code: &str) -> Result<ContactView> {
        let invite = Invite::parse(code)?;
        let peer: EndpointId = invite.id.parse().map_err(|_| Error::BadInvite)?;
        if peer == self.0.endpoint.id() {
            return Err(Error::OwnInvite);
        }
        let key = peer.to_string();
        if self.is_contact(&key) {
            return Err(Error::AlreadyContact);
        }
        if !invite.addrs.is_empty() {
            let addrs = invite
                .addrs
                .iter()
                .filter_map(|a| a.parse().ok())
                .map(TransportAddr::Ip);
            self.0
                .lookup
                .add_endpoint_info(EndpointAddr::from_parts(peer, addrs));
        }
        let conn = self.connection(&key).await?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(net)?;
        let hello = Msg::Invite {
            token: invite.token,
            name: self.my_name(),
        };
        write_msg(&mut send, &hello).await?;
        let reply = tokio::time::timeout(CONTROL_TIMEOUT, read_msg(&mut recv))
            .await
            .map_err(|_| Error::Connect("no hubo respuesta".into()))??;
        let Msg::InviteOk { name } = reply else {
            return Err(Error::InviteRejected);
        };
        let name = clean_name(&if name.trim().is_empty() {
            invite.name
        } else {
            name
        });
        self.shared().store.edit(|d| {
            if d.contact(&key).is_none() {
                d.contacts.push(Contact {
                    id: key.clone(),
                    name: name.clone(),
                    added: now(),
                });
            }
        });
        self.shared().emit(Event::Contacts);
        Ok(ContactView {
            id: key,
            name,
            connected: true,
        })
    }

    pub fn remove_contact(&self, id: &str) -> Result<()> {
        let existed = self.shared().store.edit(|d| {
            let before = d.contacts.len();
            d.contacts.retain(|c| c.id != id);
            before != d.contacts.len()
        });
        if !existed {
            return Err(Error::UnknownContact);
        }
        // Lo que quedaba a medias con esa persona ya no puede continuar.
        let open: Vec<String> = self.shared().store.read(|d| {
            let out = d
                .outgoing
                .iter()
                .filter(|o| o.peer == id && !o.phase.is_final())
                .map(|o| out_id(o.offer));
            let inn = d
                .incoming
                .iter()
                .filter(|i| i.peer == id && !i.phase.is_final())
                .map(|i| in_id(&i.peer, i.offer));
            out.chain(inn).collect()
        });
        for transfer in open {
            let _ = self.cancel_local(&transfer, "Quitaste a esa persona de tus contactos");
        }
        let conn = self.0.conns.lock().remove(id);
        if let Some(conn) = conn {
            conn.close(1u32.into(), b"no");
        }
        self.shared().emit(Event::Contacts);
        Ok(())
    }

    // ------------------------------------------------------- ofertas: emisor

    /// Ofrece un archivo a un contacto. Devuelve el id del envío.
    pub async fn send(&self, peer: &str, path: PathBuf) -> Result<String> {
        if !self.is_contact(peer) {
            return Err(Error::UnknownContact);
        }
        let meta = tokio::fs::metadata(&path).await?;
        if !meta.is_file() {
            return Err(Error::NotAFile);
        }
        let mtime = mtime_of(&meta);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or(Error::NotAFile)?;
        let offer = self.shared().store.edit(|d| {
            let open = d.outgoing.iter().filter(|o| !o.phase.is_final());
            if open.clone().count() >= MAX_OPEN_OUT {
                return Err(Error::TooMany);
            }
            if open.clone().any(|o| o.peer == peer && o.path == path) {
                return Err(Error::Duplicate);
            }
            let mut offer = fastrand::u64(1..1 << 52);
            while d.outgoing.iter().any(|o| o.offer == offer) {
                offer = fastrand::u64(1..1 << 52);
            }
            d.outgoing.push(OutRec {
                offer,
                peer: peer.to_owned(),
                path,
                name,
                size: meta.len(),
                mtime,
                phase: Phase::Offline,
                error: None,
                created: now(),
                finished: None,
            });
            Ok(offer)
        })?;
        let id = out_id(offer);
        self.shared().emit_transfer(&id);
        self.spawn_driver(id.clone());
        Ok(id)
    }

    fn out_phase(&self, offer: u64, phase: Phase, error: Option<String>) -> bool {
        let changed = self.shared().store.edit(|d| {
            let Some(o) = d.out_mut(offer) else {
                return false;
            };
            if o.phase.is_final() || (o.phase == phase && error.is_none()) {
                return false;
            }
            o.phase = phase;
            o.error = error;
            if phase.is_final() {
                o.finished = Some(now());
            }
            true
        });
        if changed {
            let id = out_id(offer);
            self.shared().calm(&id);
            self.shared().emit_transfer(&id);
        }
        changed
    }

    fn out_state(&self, offer: u64) -> Option<(String, Phase)> {
        self.shared().store.read(|d| {
            d.outgoing
                .iter()
                .find(|o| o.offer == offer)
                .map(|o| (o.peer.clone(), o.phase))
        })
    }

    async fn drive_out(&self, offer: u64, cancel: CancellationToken) {
        let mut wait = Backoff::default();
        loop {
            let Some((peer, phase)) = self.out_state(offer) else {
                return;
            };
            if phase.is_final() || cancel.is_cancelled() {
                return;
            }
            if phase != Phase::Offline {
                self.out_phase(offer, Phase::Offline, None);
            }
            let conn = tokio::select! {
                () = cancel.cancelled() => return,
                conn = self.connection(&peer) => conn,
            };
            let conn = match conn {
                Ok(conn) => conn,
                Err(error) => {
                    tracing::debug!(%error, "el contacto no responde");
                    tokio::select! {
                        () = cancel.cancelled() => return,
                        () = tokio::time::sleep(wait.next()) => continue,
                    }
                }
            };
            wait.reset();
            self.out_phase(offer, Phase::Awaiting, None);
            let answer = tokio::select! {
                () = cancel.cancelled() => return,
                answer = self.offer_once(&conn, &peer, offer) => answer,
            };
            match answer {
                Ok(Msg::Answer { accept: false, .. }) => {
                    self.out_phase(offer, Phase::Rejected, None);
                    return;
                }
                Ok(Msg::Answer { done: true, .. }) => {
                    self.out_phase(offer, Phase::Done, None);
                    return;
                }
                Ok(Msg::Answer { .. }) => {
                    self.out_phase(offer, Phase::Active, None);
                    // El receptor ya tira del archivo; solo hay que seguir disponible.
                    loop {
                        tokio::select! {
                            () = cancel.cancelled() => return,
                            () = tokio::time::sleep(Duration::from_millis(300)) => {}
                        }
                        if self.out_state(offer).is_none_or(|(_, p)| p.is_final()) {
                            return;
                        }
                        if conn.close_reason().is_some() {
                            break;
                        }
                    }
                }
                Ok(Msg::Refused { reason }) => {
                    self.out_phase(offer, Phase::Failed, Some(refusal(&reason)));
                    return;
                }
                Ok(_) | Err(_) => {
                    tokio::select! {
                        () = cancel.cancelled() => return,
                        () = tokio::time::sleep(wait.next()) => {}
                    }
                }
            }
        }
    }

    async fn offer_once(&self, conn: &Connection, peer: &str, offer: u64) -> Result<Msg> {
        let (name, size, mtime) = self
            .shared()
            .store
            .read(|d| {
                d.outgoing
                    .iter()
                    .find(|o| o.offer == offer && o.peer == peer)
                    .map(|o| (o.name.clone(), o.size, o.mtime))
            })
            .ok_or(Error::NotFound)?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(net)?;
        let msg = Msg::Offer {
            offer,
            name,
            size,
            mtime,
            from: self.my_name(),
        };
        write_msg(&mut send, &msg).await?;
        // Sin límite de tiempo: la otra persona puede tardar en decidir.
        tokio::select! {
            answer = read_msg(&mut recv) => answer,
            _ = conn.closed() => Err(Error::Connect("conexión cerrada".into())),
        }
    }

    /// Atiende `Get`: manda el archivo desde `start`.
    async fn serve_get(
        &self,
        peer: &str,
        offer: u64,
        start: u64,
        mut send: SendStream,
    ) -> Result<()> {
        let rec = self.shared().store.read(|d| {
            d.outgoing
                .iter()
                .find(|o| o.offer == offer && o.peer == peer && !o.phase.is_final())
                .cloned()
        });
        let Some(rec) = rec else {
            write_msg(&mut send, &Msg::Gone).await?;
            return finish(send);
        };
        if let Err(why) = unchanged(&rec.path, rec.size, rec.mtime) {
            self.out_phase(offer, Phase::Failed, Some(why.to_owned()));
            write_msg(&mut send, &Msg::Changed).await?;
            return finish(send);
        }
        if start > rec.size {
            let reason = "tramo fuera del archivo".to_owned();
            write_msg(&mut send, &Msg::Refused { reason }).await?;
            return finish(send);
        }
        write_msg(&mut send, &Msg::Data { size: rec.size }).await?;
        let id = out_id(offer);
        self.out_phase(offer, Phase::Active, None);
        let file = std::fs::File::open(&rec.path)?;
        let mut hasher = (start == 0).then(Sha256::new);
        let mut buffer = vec![0u8; CHUNK];
        let mut offset = start;
        let mut checked = Instant::now();
        self.shared().progress(&id, offset, self.relay_to(peer));
        while offset < rec.size {
            let want = ((rec.size - offset) as usize).min(CHUNK);
            let read = tokio::task::block_in_place(|| read_at(&file, offset, &mut buffer[..want]))?;
            if read == 0 {
                self.out_phase(offer, Phase::Failed, Some(CHANGED.into()));
                let _ = send.reset(3u32.into());
                return Ok(());
            }
            if let Some(h) = &mut hasher {
                h.update(&buffer[..read]);
            }
            // Si falla, el receptor se fue: volverá a pedir desde donde le quedó.
            send.write_all(&buffer[..read]).await.map_err(net)?;
            offset += read as u64;
            self.shared().progress(&id, offset, self.relay_to(peer));
            if checked.elapsed() > Duration::from_secs(1) {
                checked = Instant::now();
                if let Err(why) = unchanged(&rec.path, rec.size, rec.mtime) {
                    self.out_phase(offer, Phase::Failed, Some(why.to_owned()));
                    let _ = send.reset(3u32.into());
                    return Ok(());
                }
                if self.out_state(offer).is_none_or(|(_, p)| p.is_final()) {
                    let _ = send.reset(4u32.into());
                    return Ok(());
                }
            }
        }
        if let Some(h) = hasher {
            if unchanged(&rec.path, rec.size, rec.mtime).is_ok() {
                self.shared()
                    .hashes
                    .lock()
                    .insert(offer, hex(&h.finalize()));
            }
        }
        send.finish().map_err(net)?;
        let _ = tokio::time::timeout(CONTROL_TIMEOUT, send.stopped()).await;
        Ok(())
    }

    /// Atiende `Fin`: da el SHA-256 y espera el veredicto del receptor.
    async fn serve_fin(
        &self,
        peer: &str,
        offer: u64,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> Result<()> {
        let rec = self.shared().store.read(|d| {
            d.outgoing
                .iter()
                .find(|o| o.offer == offer && o.peer == peer && !o.phase.is_final())
                .cloned()
        });
        let Some(rec) = rec else {
            write_msg(&mut send, &Msg::Gone).await?;
            return finish(send);
        };
        let cached = self.shared().hashes.lock().get(&offer).cloned();
        let sha256 = match cached {
            Some(sha) => sha,
            None => {
                let (path, size, mtime) = (rec.path.clone(), rec.size, rec.mtime);
                let hashed = tokio::task::spawn_blocking(move || hash_file(&path, size, mtime))
                    .await
                    .map_err(|e| Error::Internal(e.to_string()))?;
                match hashed {
                    Ok(sha) => sha,
                    Err(why) => {
                        self.out_phase(offer, Phase::Failed, Some(why));
                        write_msg(&mut send, &Msg::Changed).await?;
                        return finish(send);
                    }
                }
            }
        };
        let shown = if self.shared().fault == Fault::WrongHash {
            let first = if sha256.starts_with('0') { '1' } else { '0' };
            format!("{first}{}", sha256.get(1..).unwrap_or_default())
        } else {
            sha256
        };
        write_msg(&mut send, &Msg::FinOk { sha256: shown }).await?;
        match tokio::time::timeout(CONTROL_TIMEOUT, read_msg(&mut recv)).await {
            Ok(Ok(Msg::Verified { ok: true })) => {
                self.out_phase(offer, Phase::Done, None);
            }
            Ok(Ok(Msg::Verified { ok: false })) => {
                let why = "Llegó dañado: la huella no coincide".to_owned();
                self.out_phase(offer, Phase::Failed, Some(why));
            }
            // Sin veredicto: se aclarará cuando vuelvan a hablar.
            _ => {}
        }
        finish(send)
    }

    // ------------------------------------------------------- ofertas: receptor

    async fn serve_offer(
        &self,
        conn: &Connection,
        peer: &str,
        (offer, name, size, mtime): (u64, String, u64, u64),
        from: &str,
        mut send: SendStream,
    ) -> Result<()> {
        let id = in_id(peer, offer);
        // Quien ofrece es un contacto de verdad (la conexión lo prueba): se actualiza su nombre.
        let from = clean_name(from);
        if !from.is_empty() {
            let renamed = self.shared().store.edit(|d| {
                let contact = d.contacts.iter_mut().find(|c| c.id == peer)?;
                (contact.name != from).then(|| contact.name.clone_from(&from))
            });
            if renamed.is_some() {
                self.shared().emit(Event::Contacts);
            }
        }
        let created = self.shared().store.edit(|d| {
            if d.incoming
                .iter()
                .any(|i| i.offer == offer && i.peer == peer)
            {
                return Ok(false);
            }
            if name.trim().is_empty() || name.len() > MAX_NAME {
                return Err("nombre no válido");
            }
            let open = d.incoming.iter().filter(|i| !i.phase.is_final());
            if open.clone().count() >= MAX_OPEN_IN {
                return Err("demasiadas ofertas en curso");
            }
            let pending = open
                .clone()
                .filter(|i| i.peer == peer && i.phase == Phase::Pending);
            if pending.clone().count() >= MAX_PENDING_PER_PEER {
                return Err("demasiadas ofertas pendientes");
            }
            if pending.clone().any(|i| i.name == name && i.size == size) {
                return Err("ese archivo ya está pendiente");
            }
            d.incoming.push(InRec {
                offer,
                peer: peer.to_owned(),
                name: name.clone(),
                size,
                mtime,
                phase: Phase::Pending,
                error: None,
                target: None,
                received: 0,
                hash_state: String::new(),
                created: now(),
                finished: None,
            });
            Ok(true)
        });
        match created {
            Err(reason) => {
                let reason = reason.to_owned();
                write_msg(&mut send, &Msg::Refused { reason }).await?;
                return finish(send);
            }
            Ok(true) => {
                if let Some(view) = self.shared().view(&id) {
                    self.shared().emit(Event::Incoming(view));
                }
            }
            Ok(false) => {}
        }
        // Se contesta cuando el usuario decide; si el emisor se va, volverá a ofrecer.
        loop {
            let phase = self.shared().store.read(|d| {
                d.incoming
                    .iter()
                    .find(|i| i.offer == offer && i.peer == peer)
                    .map(|i| i.phase)
            });
            let reply = match phase {
                None | Some(Phase::Rejected | Phase::Cancelled | Phase::Failed) => Msg::Answer {
                    accept: false,
                    done: false,
                },
                Some(Phase::Done) => Msg::Answer {
                    accept: true,
                    done: true,
                },
                Some(Phase::Pending) => {
                    if conn.close_reason().is_some() {
                        return Ok(());
                    }
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    continue;
                }
                Some(_) => {
                    self.spawn_driver(id.clone());
                    Msg::Answer {
                        accept: true,
                        done: false,
                    }
                }
            };
            write_msg(&mut send, &reply).await?;
            return finish(send);
        }
    }

    /// El usuario acepta o rechaza una oferta recibida.
    pub async fn answer(&self, id: &str, accept: bool) -> Result<()> {
        let Some(Key::In(peer, offer)) = parse_id(id) else {
            return Err(Error::NotFound);
        };
        let rec = self
            .shared()
            .store
            .read(|d| {
                d.incoming
                    .iter()
                    .find(|i| i.offer == offer && i.peer == peer)
                    .cloned()
            })
            .ok_or(Error::NotFound)?;
        if rec.phase != Phase::Pending {
            return Err(Error::WrongState);
        }
        if !accept {
            self.in_phase(&peer, offer, Phase::Rejected, None);
            return Ok(());
        }
        let dir = self.shared().host.download_dir(&rec.name);
        tokio::fs::create_dir_all(&dir).await?;
        let free = self.shared().host.free_space(&dir);
        if rec.size > free {
            return Err(Error::NoSpace {
                needed: rec.size,
                free,
            });
        }
        let target = self.reserve(&dir, &rec.name, rec.size)?;
        self.shared().store.edit(|d| {
            if let Some(i) = d.in_mut(&peer, offer) {
                i.target = Some(target);
                i.received = 0;
                i.hash_state.clear();
                i.phase = Phase::Offline;
            }
        });
        self.shared().emit_transfer(id);
        self.spawn_driver(id.to_owned());
        Ok(())
    }

    /// Elige un nombre libre y deja creado el parcial, para que nadie más lo use.
    fn reserve(&self, dir: &Path, name: &str, size: u64) -> Result<PathBuf> {
        let taken: HashSet<PathBuf> = self.shared().store.read(|d| {
            d.incoming
                .iter()
                .filter(|i| !i.phase.is_final())
                .filter_map(|i| i.target.clone())
                .collect()
        });
        reserve_in(dir, name, size, &taken)
    }

    fn in_phase(&self, peer: &str, offer: u64, phase: Phase, error: Option<String>) -> bool {
        let mut partial = None;
        let changed = self.shared().store.edit(|d| {
            let Some(i) = d.in_mut(peer, offer) else {
                return false;
            };
            if i.phase.is_final() || (i.phase == phase && error.is_none()) {
                return false;
            }
            i.phase = phase;
            i.error = error;
            if phase.is_final() {
                i.finished = Some(now());
                if phase != Phase::Done {
                    partial = i.target.take();
                }
            }
            true
        });
        if let Some(target) = partial {
            let _ = std::fs::remove_file(part_of(&target));
        }
        if changed {
            let id = in_id(peer, offer);
            self.shared().calm(&id);
            self.shared().emit_transfer(&id);
        }
        changed
    }

    async fn drive_in(&self, peer: String, offer: u64, cancel: CancellationToken) {
        let mut wait = Backoff::default();
        loop {
            let phase = self.shared().store.read(|d| {
                d.incoming
                    .iter()
                    .find(|i| i.offer == offer && i.peer == peer)
                    .map(|i| i.phase)
            });
            if phase.is_none_or(Phase::is_final) || cancel.is_cancelled() {
                return;
            }
            match self.pull(&peer, offer, &cancel).await {
                Ok(()) | Err(Flow::Stopped) => return,
                Err(Flow::Fatal(why)) => {
                    self.in_phase(&peer, offer, Phase::Failed, Some(why));
                    return;
                }
                Err(Flow::Retry(why)) => {
                    tracing::debug!(%why, "recepción interrumpida; se reintentará");
                    self.in_phase(&peer, offer, Phase::Offline, None);
                    tokio::select! {
                        () = cancel.cancelled() => return,
                        () = tokio::time::sleep(wait.next()) => {}
                    }
                }
            }
        }
    }

    /// Una pasada: conecta, pide desde donde se quedó, escribe, verifica y termina.
    async fn pull(&self, peer: &str, offer: u64, cancel: &CancellationToken) -> Result<(), Flow> {
        let id = in_id(peer, offer);
        let rec = self
            .shared()
            .store
            .read(|d| {
                d.incoming
                    .iter()
                    .find(|i| i.offer == offer && i.peer == peer)
                    .cloned()
            })
            .ok_or(Flow::Stopped)?;
        let target = rec
            .target
            .clone()
            .ok_or_else(|| Flow::Fatal("falta el destino".into()))?;
        let part = part_of(&target);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&part)?;
        file.set_len(rec.size)?;
        let (mut received, mut hasher) = resume_hash(&rec);
        let conn = tokio::select! {
            () = cancel.cancelled() => return Err(Flow::Stopped),
            conn = self.connection(peer) => conn?,
        };
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| Flow::Retry(e.to_string()))?;
        write_msg(
            &mut send,
            &Msg::Get {
                offer,
                start: received,
            },
        )
        .await?;
        match read_msg(&mut recv).await? {
            Msg::Data { size } if size == rec.size => {}
            Msg::Changed => return Err(Flow::Fatal(CHANGED.into())),
            Msg::Gone => return Err(Flow::Fatal("El envío ya no está disponible".into())),
            Msg::Refused { reason } => return Err(Flow::Fatal(refusal(&reason))),
            _ => {
                return Err(Flow::Fatal(
                    "El otro Ráfaga respondió algo inesperado".into(),
                ))
            }
        }
        self.in_phase(peer, offer, Phase::Active, None);
        let mut buffer = vec![0u8; CHUNK];
        let mut saved = Instant::now();
        self.shared()
            .progress(&id, received, Some(Self::via_relay(&conn)));
        while received < rec.size {
            let read = tokio::select! {
                () = cancel.cancelled() => return Err(Flow::Stopped),
                read = recv.read(&mut buffer) => read.map_err(|e| Flow::Retry(e.to_string()))?,
            };
            let Some(n) = read.filter(|&n| n > 0) else {
                break;
            };
            let n = n.min((rec.size - received) as usize);
            self.shared().limiter.acquire(n as u64).await;
            tokio::task::block_in_place(|| write_at(&file, received, &buffer[..n]))?;
            hasher.update(&buffer[..n]);
            received += n as u64;
            self.shared()
                .progress(&id, received, Some(Self::via_relay(&conn)));
            if saved.elapsed() >= SAVE_EVERY {
                saved = Instant::now();
                self.checkpoint(peer, offer, &file, received, &hasher)?;
            }
        }
        self.checkpoint(peer, offer, &file, received, &hasher)?;
        if received != rec.size {
            return Err(Flow::Retry("se cortó la conexión".into()));
        }
        // Todo recibido: se pide la huella al emisor y se compara.
        let (mut fin_send, mut fin_recv) = conn
            .open_bi()
            .await
            .map_err(|e| Flow::Retry(e.to_string()))?;
        write_msg(&mut fin_send, &Msg::Fin { offer }).await?;
        let theirs = match tokio::time::timeout(CONTROL_TIMEOUT, read_msg(&mut fin_recv)).await {
            Ok(reply) => reply?,
            Err(_) => return Err(Flow::Retry("el otro no contestó".into())),
        };
        let sha256 = match theirs {
            Msg::FinOk { sha256 } => sha256,
            Msg::Changed => return Err(Flow::Fatal(CHANGED.into())),
            _ => {
                return Err(Flow::Fatal(
                    "El otro Ráfaga respondió algo inesperado".into(),
                ))
            }
        };
        let mine = hex(&hasher.finalize());
        let ok = sha256.eq_ignore_ascii_case(&mine);
        let _ = write_msg(&mut fin_send, &Msg::Verified { ok }).await;
        let _ = finish(fin_send);
        if !ok {
            return Err(Flow::Fatal(
                "El archivo llegó dañado: la huella SHA-256 no coincide".into(),
            ));
        }
        self.finalize(peer, offer, file, (&part, &target), rec.size, mine)
    }

    fn checkpoint(
        &self,
        peer: &str,
        offer: u64,
        file: &std::fs::File,
        received: u64,
        hasher: &Sha256,
    ) -> Result<(), Flow> {
        // Primero los datos: el estado no debe prometer bytes que no llegaron al disco.
        file.sync_data()?;
        let state = URL_SAFE_NO_PAD.encode(hasher.serialize());
        self.shared().store.edit_quiet(|d| {
            if let Some(i) = d.in_mut(peer, offer) {
                i.received = received;
                i.hash_state = state;
            }
        });
        self.shared().store.save();
        Ok(())
    }

    fn finalize(
        &self,
        peer: &str,
        offer: u64,
        file: std::fs::File,
        (part, target): (&Path, &Path),
        size: u64,
        sha256: String,
    ) -> Result<(), Flow> {
        file.sync_all()?;
        drop(file);
        // `hard_link` no sobrescribe: si alguien creó ese nombre mientras tanto, se elige otro.
        let base = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut final_path = None;
        for n in 0..10_000u32 {
            let candidate = target.with_file_name(numbered(&base, n));
            match std::fs::hard_link(part, &candidate) {
                Ok(()) => {
                    final_path = Some(candidate);
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        let path = final_path.ok_or_else(|| Flow::Fatal("no hay un nombre libre".into()))?;
        let _ = std::fs::remove_file(part);
        let from = self.shared().store.edit(|d| {
            let from = d
                .contact(peer)
                .map_or_else(|| "Alguien".to_owned(), |c| c.name.clone());
            if let Some(i) = d.in_mut(peer, offer) {
                i.phase = Phase::Done;
                i.finished = Some(now());
                i.received = size;
                i.hash_state.clear();
                i.target = None;
            }
            from
        });
        let id = in_id(peer, offer);
        self.shared().calm(&id);
        self.shared().emit_transfer(&id);
        self.shared().host.received(Received {
            path,
            size,
            sha256,
            from,
        });
        Ok(())
    }

    // ---------------------------------------------------------------- cancelar

    fn cancel_token(&self, id: &str) -> Option<CancellationToken> {
        self.shared().cancels.lock().get(id).cloned()
    }

    fn cancel_local(&self, id: &str, why: &str) -> Result<()> {
        match parse_id(id).ok_or(Error::NotFound)? {
            Key::Out(offer) => {
                if !self.out_state(offer).is_some_and(|(_, p)| !p.is_final()) {
                    return Err(Error::WrongState);
                }
                self.out_phase(offer, Phase::Cancelled, Some(why.to_owned()));
            }
            Key::In(peer, offer) => {
                let open = self.shared().store.read(|d| {
                    d.incoming
                        .iter()
                        .any(|i| i.offer == offer && i.peer == peer && !i.phase.is_final())
                });
                if !open {
                    return Err(Error::WrongState);
                }
                self.in_phase(&peer, offer, Phase::Cancelled, Some(why.to_owned()));
            }
        }
        if let Some(token) = self.cancel_token(id) {
            token.cancel();
        }
        Ok(())
    }

    /// El usuario cancela un envío o una recepción; se avisa al otro si se puede.
    pub fn cancel(&self, id: &str) -> Result<()> {
        self.cancel_local(id, "Lo cancelaste tú")?;
        let (peer, offer, by_sender) = match parse_id(id).ok_or(Error::NotFound)? {
            Key::Out(offer) => (self.out_state(offer).map(|(p, _)| p), offer, true),
            Key::In(peer, offer) => (Some(peer), offer, false),
        };
        if let Some(peer) = peer {
            let node = self.clone();
            tokio::spawn(async move {
                let Ok(conn) = node.connection(&peer).await else {
                    return;
                };
                if let Ok((mut send, _)) = conn.open_bi().await {
                    let _ = write_msg(&mut send, &Msg::Cancel { offer, by_sender }).await;
                    let _ = finish(send);
                }
            });
        }
        Ok(())
    }

    fn on_cancel(&self, peer: &str, offer: u64, by_sender: bool) {
        if by_sender {
            self.in_phase(
                peer,
                offer,
                Phase::Cancelled,
                Some("Tu amigo canceló el envío".into()),
            );
            if let Some(token) = self.cancel_token(&in_id(peer, offer)) {
                token.cancel();
            }
        } else if self.out_state(offer).is_some_and(|(p, _)| p == peer) {
            self.out_phase(
                offer,
                Phase::Cancelled,
                Some("Tu amigo canceló la recepción".into()),
            );
            if let Some(token) = self.cancel_token(&out_id(offer)) {
                token.cancel();
            }
        }
    }

    // ----------------------------------------------------------------- tareas

    fn spawn_driver(&self, id: String) {
        let Some(key) = parse_id(&id) else {
            return;
        };
        if !self.shared().running.lock().insert(id.clone()) {
            return;
        }
        let token = self.0.stop.child_token();
        self.shared()
            .cancels
            .lock()
            .insert(id.clone(), token.clone());
        let node = self.clone();
        tokio::spawn(async move {
            match key {
                Key::Out(offer) => node.drive_out(offer, token).await,
                Key::In(peer, offer) => node.drive_in(peer, offer, token).await,
            }
            node.shared().running.lock().remove(&id);
            node.shared().cancels.lock().remove(&id);
        });
    }

    /// Reanuda lo que quedó a medias antes de cerrar.
    fn resume_all(&self) {
        let ids: Vec<String> = self.shared().store.edit(|d| {
            let mut ids = Vec::new();
            for o in d.outgoing.iter_mut().filter(|o| !o.phase.is_final()) {
                o.phase = Phase::Offline;
                ids.push(out_id(o.offer));
            }
            for i in d.incoming.iter_mut().filter(|i| !i.phase.is_final()) {
                if i.phase == Phase::Pending {
                    continue;
                }
                i.phase = Phase::Offline;
                ids.push(in_id(&i.peer, i.offer));
            }
            ids
        });
        for id in ids {
            self.spawn_driver(id);
        }
    }

    /// Quita de la lista lo que ya terminó, sin tocar ningún archivo.
    pub fn clear_finished(&self) {
        let removed: Vec<String> = self.shared().store.edit(|d| {
            let mut ids: Vec<String> = d
                .outgoing
                .iter()
                .filter(|o| o.phase.is_final())
                .map(|o| out_id(o.offer))
                .collect();
            ids.extend(
                d.incoming
                    .iter()
                    .filter(|i| i.phase.is_final())
                    .map(|i| in_id(&i.peer, i.offer)),
            );
            d.outgoing.retain(|o| !o.phase.is_final());
            d.incoming.retain(|i| !i.phase.is_final());
            ids
        });
        for id in removed {
            self.shared().live.lock().remove(&id);
            self.shared().emit(Event::Removed(id));
        }
    }
}

// ------------------------------------------------------------------ fachada

/// Lo que usa la aplicación: guarda los datos siempre, y solo abre la red
/// cuando hay con quién hablar o se pide una invitación.
pub struct Share {
    shared: Arc<Shared>,
    cfg: Config,
    node: tokio::sync::OnceCell<Node>,
}

impl Share {
    pub fn new(cfg: Config, host: Arc<dyn Host>, limiter: Arc<RateLimiter>) -> Self {
        let store = Store::open(&cfg.data_file);
        store.edit_quiet(|d| {
            if d.name.trim().is_empty() {
                d.name = std::env::var("USERNAME")
                    .ok()
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| "Ráfaga".into());
            }
        });
        let shared = Arc::new(Shared {
            store,
            live: Mutex::default(),
            events: broadcast::channel(1024).0,
            host,
            limiter,
            fault: cfg.fault,
            running: Mutex::default(),
            cancels: Mutex::default(),
            hashes: Mutex::default(),
            connected: Mutex::default(),
        });
        Self {
            shared,
            cfg,
            node: tokio::sync::OnceCell::new(),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.shared.events.subscribe()
    }

    /// Arranca la red si ya hay contactos o envíos pendientes.
    pub async fn autostart(&self) -> Result<()> {
        let needed = self
            .shared
            .store
            .read(|d| !d.contacts.is_empty() || d.outgoing.iter().any(|o| !o.phase.is_final()));
        if needed {
            self.node().await?;
        }
        Ok(())
    }

    pub async fn node(&self) -> Result<&Node> {
        self.node
            .get_or_try_init(|| Node::start(self.shared.clone(), &self.cfg))
            .await
    }

    pub fn running(&self) -> bool {
        self.node.get().is_some()
    }

    pub fn snapshot(&self) -> Snapshot {
        let connected = self.shared.connected.lock().clone();
        let (name, contacts, mut ids) = self.shared.store.read(|d| {
            let contacts = d
                .contacts
                .iter()
                .map(|c| ContactView {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    connected: connected.contains(&c.id),
                })
                .collect();
            let mut ids: Vec<(u64, String)> = d
                .outgoing
                .iter()
                .map(|o| (o.created, out_id(o.offer)))
                .collect();
            ids.extend(
                d.incoming
                    .iter()
                    .map(|i| (i.created, in_id(&i.peer, i.offer))),
            );
            (d.name.clone(), contacts, ids)
        });
        ids.sort_by_key(|(created, _)| std::cmp::Reverse(*created));
        Snapshot {
            name,
            contacts,
            transfers: ids
                .into_iter()
                .filter_map(|(_, id)| self.shared.view(&id))
                .collect(),
            running: self.running(),
        }
    }

    pub fn set_name(&self, name: &str) {
        let name = clean_name(name);
        if !name.is_empty() {
            self.shared.store.edit(|d| d.name = name);
        }
    }

    pub async fn create_invite(&self) -> Result<String> {
        Ok(self.node().await?.create_invite())
    }

    pub async fn join(&self, code: &str) -> Result<ContactView> {
        self.node().await?.join(code).await
    }

    pub async fn remove_contact(&self, id: &str) -> Result<()> {
        self.node().await?.remove_contact(id)
    }

    pub async fn send(&self, peer: &str, path: PathBuf) -> Result<String> {
        self.node().await?.send(peer, path).await
    }

    pub async fn answer(&self, id: &str, accept: bool) -> Result<()> {
        self.node().await?.answer(id, accept).await
    }

    pub async fn cancel(&self, id: &str) -> Result<()> {
        self.node().await?.cancel(id)
    }

    pub async fn clear_finished(&self) -> Result<()> {
        self.node().await?.clear_finished();
        Ok(())
    }

    /// Caduca todas las invitaciones. Para pruebas.
    #[doc(hidden)]
    pub fn expire_invites(&self) {
        self.shared.store.edit(|d| {
            for invite in &mut d.invites {
                invite.expires = 1;
            }
        });
    }

    pub async fn shutdown(&self) {
        if let Some(node) = self.node.get() {
            node.shutdown().await;
        }
    }
}

// ------------------------------------------------------------------ ayudas

#[derive(Serialize, Deserialize)]
struct Invite {
    v: u8,
    id: String,
    name: String,
    token: String,
    #[serde(default)]
    addrs: Vec<String>,
}

impl Invite {
    fn parse(code: &str) -> Result<Self> {
        let body = code
            .trim()
            .strip_prefix(CODE_PREFIX)
            .ok_or(Error::BadInvite)?;
        let raw = URL_SAFE_NO_PAD.decode(body).map_err(|_| Error::BadInvite)?;
        if raw.len() > 4096 {
            return Err(Error::BadInvite);
        }
        let invite: Self = serde_json::from_slice(&raw).map_err(|_| Error::BadInvite)?;
        if invite.v != 1 || invite.token.is_empty() || invite.token.len() > 64 {
            return Err(Error::BadInvite);
        }
        Ok(invite)
    }
}

/// Espera creciente entre reintentos: 2, 4, 8… hasta 30 segundos.
#[derive(Default)]
struct Backoff(u32);

impl Backoff {
    fn next(&mut self) -> Duration {
        self.0 = (self.0 + 1).min(5);
        Duration::from_secs((1u64 << self.0).min(30))
    }

    fn reset(&mut self) {
        self.0 = 0;
    }
}

fn clean_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(40)
        .collect()
}

fn refusal(reason: &str) -> String {
    format!("El otro Ráfaga lo rechazó: {}", clean_name(reason))
}

fn finish(mut send: SendStream) -> Result<()> {
    send.finish().map_err(net)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(64), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn mtime_of(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// Comprueba que el original sigue siendo el que se ofreció.
fn unchanged(path: &Path, size: u64, mtime: u64) -> std::result::Result<(), &'static str> {
    let meta = std::fs::metadata(path).map_err(|_| "El archivo original ya no está")?;
    if meta.len() != size || mtime_of(&meta) != mtime {
        return Err(CHANGED);
    }
    Ok(())
}

fn hash_file(path: &Path, size: u64, mtime: u64) -> std::result::Result<String, String> {
    use std::io::Read;
    unchanged(path, size, mtime).map_err(str::to_owned)?;
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    unchanged(path, size, mtime).map_err(str::to_owned)?;
    Ok(hex(&hasher.finalize()))
}

fn part_of(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

/// El nombre llega de fuera: se sanea, nunca es una ruta y nunca pisa otro archivo.
fn reserve_in(dir: &Path, name: &str, size: u64, taken: &HashSet<PathBuf>) -> Result<PathBuf> {
    let name = sanitize_file_name(name);
    for n in 0..10_000u32 {
        let candidate = dir.join(numbered(&name, n));
        if candidate.exists() || taken.contains(&candidate) {
            continue;
        }
        let part = part_of(&candidate);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
        {
            Ok(file) => {
                file.set_len(size)?;
                return Ok(candidate);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(Error::Internal("no hay un nombre libre".into()))
}

/// `a.zip`, `a (1).zip`, `a (2).zip`…
fn numbered(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_owned();
    }
    match name.rfind('.').filter(|&i| i > 0) {
        Some(dot) => format!("{} ({n}){}", &name[..dot], &name[dot..]),
        None => format!("{name} ({n})"),
    }
}

/// Recupera el avance guardado; si no cuadra, se empieza de cero.
fn resume_hash(rec: &InRec) -> (u64, Sha256) {
    if rec.received > 0 {
        let hasher = URL_SAFE_NO_PAD
            .decode(&rec.hash_state)
            .ok()
            .and_then(|raw| SerializedState::<Sha256>::try_from(raw.as_slice()).ok())
            .and_then(|raw| Sha256::deserialize(&raw).ok());
        if let Some(hasher) = hasher {
            return (rec.received, hasher);
        }
    }
    (0, Sha256::new())
}

fn write_at(file: &std::fs::File, mut offset: u64, mut data: &[u8]) -> std::io::Result<()> {
    while !data.is_empty() {
        let written = std::os::windows::fs::FileExt::seek_write(file, data, offset)?;
        if written == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        data = &data[written..];
        offset += written as u64;
    }
    Ok(())
}

fn read_at(file: &std::fs::File, offset: u64, buffer: &mut [u8]) -> std::io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buffer, offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_names_stay_inside_the_folder() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("bajadas");
        std::fs::create_dir_all(&dir).unwrap();
        let taken = HashSet::new();
        for name in [
            r"..\..\evil.exe",
            "../../evil.exe",
            r"C:\Windows\evil.exe",
            "con.txt",
            "a:b*c?.txt",
            "..",
            "",
            "doc.pdf .exe",
        ] {
            let path = reserve_in(&dir, name, 10, &taken).unwrap();
            assert_eq!(path.parent().unwrap(), dir, "{name:?} → {path:?}");
            assert!(part_of(&path).exists());
        }
        assert!(!root.path().join("evil.exe").exists());
        assert!(!root.path().join("evil.exe.part").exists());
    }

    #[test]
    fn existing_files_are_never_chosen() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.zip"), "mío").unwrap();
        let taken = HashSet::new();
        let first = reserve_in(dir.path(), "a.zip", 1, &taken).unwrap();
        let second = reserve_in(dir.path(), "a.zip", 1, &taken).unwrap();
        assert_eq!(first.file_name().unwrap(), "a (1).zip");
        assert_eq!(second.file_name().unwrap(), "a (2).zip");
        assert_eq!(
            std::fs::read(dir.path().join("a.zip")).unwrap(),
            "mío".as_bytes()
        );
    }
}
