//! Enlaces públicos de Mega.
//!
//! Mega guarda los archivos cifrados y la clave viaja en el enlace, detrás de
//! la almohadilla: nunca se le manda al servidor. Se pregunta a su API por el
//! tamaño, el nombre (también cifrado) y una dirección temporal; los datos se
//! descifran según llegan y al final se comprueba el código de integridad que
//! va dentro de la propia clave.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use aes::cipher::{Array, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use aes::Aes128;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use bytes::{Bytes, BytesMut};
use ctr::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use url::Url;

use crate::error::{Error, Result};
use crate::filename::sanitize_file_name;
use crate::http::RemoteInfo;

pub const API: &str = "https://g.api.mega.co.nz";
/// Las mismas que usan como mucho las aplicaciones de Mega.
pub const MAX_CONNECTIONS: usize = 6;

const MAX_ATTEMPTS: u32 = 5;
const MAX_REPLY: usize = 64 * 1024 * 1024;
/// Si Mega no dice cuánto falta para recuperar la cuota.
const DEFAULT_WAIT: Duration = Duration::from_secs(3600);
const PUZZLE_TIMEOUT: Duration = Duration::from_secs(90);

type Block = [u8; 16];

/// Lo que señala un enlace de Mega.
#[derive(Clone, PartialEq, Eq)]
pub enum Link {
    File {
        handle: String,
        key: [u8; 32],
    },
    /// Un archivo suelto de una carpeta compartida.
    InFolder {
        folder: String,
        key: Block,
        node: String,
    },
    /// Una carpeta compartida entera, o solo una de sus subcarpetas.
    Folder {
        folder: String,
        key: Block,
        inside: Option<String>,
    },
}

/// Un archivo encontrado en un enlace, con el enlace que lleva solo a él.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Found {
    pub url: String,
    pub name: String,
    pub size: Option<u64>,
}

/// Un archivo listo para descargar.
pub struct Remote {
    /// `final_url` es la dirección temporal.
    pub info: RemoteInfo,
    pub cipher: Cipher,
}

/// `None` si el enlace no es de Mega.
pub fn parse(url: &Url) -> Option<Result<Link>> {
    let host = url.host_str()?.trim_start_matches("www.");
    if !matches!(host, "mega.nz" | "mega.co.nz" | "mega.io") {
        return None;
    }
    Some(parse_parts(url).ok_or(Error::MegaLink))
}

fn parse_parts(url: &Url) -> Option<Link> {
    let fragment = url.fragment()?;
    // Formato antiguo: «#!id!clave» y «#F!id!clave», con «?archivo» o «!subcarpeta».
    if let Some(rest) = fragment.strip_prefix("F!") {
        let (folder, rest) = rest.split_once('!')?;
        let cut = rest.find(['!', '?']).unwrap_or(rest.len());
        let (key, tail) = rest.split_at(cut);
        return folder_link(folder, key, tail);
    }
    if let Some(rest) = fragment.strip_prefix('!') {
        let (handle, key) = rest.split_once('!')?;
        return file_link(handle, key);
    }
    let mut path = url.path_segments()?;
    match (path.next()?, path.next()?) {
        ("file", handle) => file_link(handle, fragment),
        ("folder", folder) => {
            let (key, tail) = fragment.split_at(fragment.find('/').unwrap_or(fragment.len()));
            folder_link(folder, key, tail)
        }
        _ => None,
    }
}

fn file_link(handle: &str, key: &str) -> Option<Link> {
    Some(Link::File {
        handle: identifier(handle)?,
        key: decode(key)?,
    })
}

fn folder_link(folder: &str, key: &str, tail: &str) -> Option<Link> {
    let (folder, key) = (identifier(folder)?, decode(key)?);
    let node = tail
        .strip_prefix("/file/")
        .or_else(|| tail.strip_prefix('?'));
    if let Some(node) = node {
        let node = identifier(node)?;
        return Some(Link::InFolder { folder, key, node });
    }
    let inside = tail
        .strip_prefix("/folder/")
        .or_else(|| tail.strip_prefix('!'));
    let inside = match inside {
        Some(id) => Some(identifier(id)?),
        None => None,
    };
    Some(Link::Folder {
        folder,
        key,
        inside,
    })
}

fn identifier(raw: &str) -> Option<String> {
    let valid = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    (!raw.is_empty() && raw.len() <= 32 && raw.chars().all(valid)).then(|| raw.to_owned())
}

fn decode<const N: usize>(raw: &str) -> Option<[u8; N]> {
    decode_any(raw)?.try_into().ok()
}

fn decode_any(raw: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(raw.trim_end_matches('=')).ok()
}

// -------------------------------------------------------------------- cifrado

/// Clave de un archivo ya separada en sus tres partes.
#[derive(Clone, PartialEq, Eq)]
pub struct Cipher {
    key: Block,
    nonce: [u8; 8],
    mac: [u8; 8],
}

impl Cipher {
    fn new(packed: &[u8; 32]) -> Self {
        let mut key = [0; 16];
        for (i, byte) in key.iter_mut().enumerate() {
            *byte = packed[i] ^ packed[i + 16];
        }
        let (mut nonce, mut mac) = ([0; 8], [0; 8]);
        nonce.copy_from_slice(&packed[16..24]);
        mac.copy_from_slice(&packed[24..]);
        Self { key, nonce, mac }
    }

    /// Descifra un tramo que empieza en el byte `offset` del archivo.
    pub fn decrypt(&self, offset: u64, data: Bytes) -> Result<Bytes> {
        let mut data = data
            .try_into_mut()
            .unwrap_or_else(|data| BytesMut::from(&data[..]));
        let mut iv = [0; 16];
        iv[..8].copy_from_slice(&self.nonce);
        let mut stream = ctr::Ctr64BE::<Aes128>::new(&self.key.into(), &iv.into());
        stream
            .try_seek(offset)
            .and_then(|()| stream.try_apply_keystream(&mut data))
            .map_err(|e| Error::Internal(e.to_string()))?;
        Ok(data.freeze())
    }

    /// Código del archivo, en texto: cambia si cambia un solo byte.
    fn tag(&self) -> String {
        format!("\"mega-{}\"", URL_SAFE_NO_PAD.encode(self.mac))
    }
}

/// Calcula el código de integridad de Mega mientras pasan los datos, en orden.
///
/// El archivo se divide en trozos de 128 KB, 256 KB… hasta 1 MB, y de ahí en
/// adelante de 1 MB. Cada trozo da un CBC-MAC y todos ellos, otro más.
pub struct Mac {
    aes: Aes128,
    start: Block,
    expected: [u8; 8],
    pos: u64,
    chunk_end: u64,
    chunk: Block,
    whole: Block,
}

const MAC_STEP: u64 = 128 * 1024;

impl Mac {
    pub fn new(cipher: &Cipher) -> Self {
        let mut start = [0; 16];
        start[..8].copy_from_slice(&cipher.nonce);
        start[8..].copy_from_slice(&cipher.nonce);
        Self {
            aes: Aes128::new(&cipher.key.into()),
            start,
            expected: cipher.mac,
            pos: 0,
            chunk_end: chunk_end(0),
            chunk: start,
            whole: [0; 16],
        }
    }

    /// Estado para poder seguir otro día: no revela la clave.
    pub fn save(&self) -> Vec<u8> {
        [self.chunk, self.whole].concat()
    }

    pub fn restore(&mut self, pos: u64, saved: &[u8]) -> bool {
        let Some((chunk, whole)) = saved.split_at_checked(16) else {
            return false;
        };
        let (Ok(chunk), Ok(whole)) = (chunk.try_into(), whole.try_into()) else {
            return false;
        };
        (self.chunk, self.whole) = (chunk, whole);
        self.pos = pos;
        self.chunk_end = chunk_end(pos);
        true
    }

    pub fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let at = (self.pos % 16) as usize;
            let (now, rest) = data.split_at(data.len().min(16 - at));
            for (state, byte) in self.chunk[at..].iter_mut().zip(now) {
                *state ^= byte;
            }
            self.pos += now.len() as u64;
            data = rest;
            if self.pos.is_multiple_of(16) {
                self.encrypt_chunk();
                if self.pos == self.chunk_end {
                    self.close_chunk();
                    self.chunk_end = chunk_end(self.pos);
                }
            }
        }
    }

    /// ¿Es el archivo exactamente el que se subió a Mega?
    pub fn matches(&self) -> bool {
        let mut last = Self {
            aes: self.aes.clone(),
            ..*self
        };
        if !last.pos.is_multiple_of(16) {
            last.encrypt_chunk();
        }
        if last.chunk != last.start {
            last.close_chunk();
        }
        let w = last.whole;
        (0..4).all(|i| {
            w[i] ^ w[i + 4] == self.expected[i] && w[i + 8] ^ w[i + 12] == self.expected[i + 4]
        })
    }

    fn encrypt_chunk(&mut self) {
        let mut block = Array::from(self.chunk);
        self.aes.encrypt_block(&mut block);
        self.chunk = block.into();
    }

    fn close_chunk(&mut self) {
        let mut block = Array::from(self.whole);
        for (state, byte) in block.iter_mut().zip(self.chunk) {
            *state ^= byte;
        }
        self.aes.encrypt_block(&mut block);
        self.whole = block.into();
        self.chunk = self.start;
    }
}

/// Dónde acaba el trozo que contiene el byte `pos`.
fn chunk_end(pos: u64) -> u64 {
    let mut end = 0;
    for step in 1..=8 {
        end += step * MAC_STEP;
        if pos < end {
            return end;
        }
    }
    end + ((pos - end) / (8 * MAC_STEP) + 1) * 8 * MAC_STEP
}

/// Nombre del archivo, o `None` si la clave no es la suya.
fn open_attributes(key: &Block, raw: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Attributes {
        n: String,
    }
    let mut data = decode_any(raw)?;
    let aes = Aes128::new(&(*key).into());
    let mut previous = [0; 16];
    for block in data.as_chunks_mut::<16>().0 {
        let cipher = *block;
        let mut plain = Array::from(cipher);
        aes.decrypt_block(&mut plain);
        for (out, (a, b)) in block.iter_mut().zip(plain.iter().zip(previous)) {
            *out = a ^ b;
        }
        previous = cipher;
    }
    let text = data.split(|&b| b == 0).next()?;
    let attributes: Attributes = serde_json::from_slice(text.strip_prefix(b"MEGA")?).ok()?;
    Some(sanitize_file_name(&attributes.n))
}

// ------------------------------------------------------------------------ API

/// Dirección temporal, nombre y tamaño de un archivo.
pub async fn resolve(client: &Client, api: &str, link: &Link) -> Result<Remote> {
    let (folder, query, known) = match link {
        Link::File { handle, key } => (None, json!({"p": handle}), (*key, None)),
        Link::InFolder { folder, key, node } => {
            let listing = list(client, api, folder, key).await?;
            let entry = listing.into_iter().find(|e| e.handle == *node);
            let entry = entry.ok_or(Error::MegaGone)?;
            let packed = entry.key.ok_or(Error::MegaFolder)?;
            (
                Some(folder.as_str()),
                json!({"n": node}),
                (packed, Some(entry.name)),
            )
        }
        Link::Folder { .. } => return Err(Error::MegaFolder),
    };
    let mut command = json!({"a": "g", "g": 1, "ssl": 2});
    if let (Value::Object(all), Value::Object(one)) = (&mut command, query) {
        all.extend(one);
    }
    #[derive(Deserialize)]
    struct Reply {
        s: u64,
        #[serde(default)]
        at: String,
        g: Option<String>,
        e: Option<i64>,
    }
    let reply: Reply = call(client, api, folder, &command).await?;
    if let Some(code) = reply.e.filter(|&code| code < 0) {
        return Err(describe(code));
    }
    let (packed, name) = known;
    let cipher = Cipher::new(&packed);
    let file_name = match name {
        Some(name) => name,
        None => open_attributes(&cipher.key, &reply.at).ok_or(Error::MegaKey)?,
    };
    let address = reply.g.ok_or(Error::MegaGone)?;
    Ok(Remote {
        info: RemoteInfo {
            final_url: crate::http::parse_url(&address)?,
            size: Some(reply.s),
            accepts_ranges: true,
            file_name,
            // Con la misma clave y el mismo código solo puede ser el mismo archivo.
            etag: Some(cipher.tag()),
            last_modified: None,
            content_type: None,
        },
        cipher,
    })
}

/// Los archivos de una carpeta compartida, en orden de nombre.
pub async fn files(
    client: &Client,
    api: &str,
    folder: &str,
    key: &Block,
    inside: Option<&str>,
) -> Result<Vec<Found>> {
    let entries = list(client, api, folder, key).await?;
    let parents: HashMap<&str, &str> = entries
        .iter()
        .map(|e| (e.handle.as_str(), e.parent.as_str()))
        .collect();
    let within = |entry: &Entry| {
        let Some(wanted) = inside else { return true };
        let mut seen = HashSet::new();
        let mut at = entry.parent.as_str();
        // `seen`: los padres vienen de fuera y podrían formar un círculo.
        while at != wanted && seen.insert(at) {
            let Some(up) = parents.get(at) else {
                return false;
            };
            at = up;
        }
        at == wanted
    };
    let code = URL_SAFE_NO_PAD.encode(key);
    let mut found: Vec<Found> = entries
        .iter()
        .filter(|e| e.key.is_some() && within(e))
        .map(|e| Found {
            url: format!("https://mega.nz/folder/{folder}#{code}/file/{}", e.handle),
            name: e.name.clone(),
            size: Some(e.size),
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

struct Entry {
    handle: String,
    parent: String,
    name: String,
    size: u64,
    /// Solo la tienen los archivos.
    key: Option<[u8; 32]>,
}

async fn list(client: &Client, api: &str, folder: &str, key: &Block) -> Result<Vec<Entry>> {
    #[derive(Deserialize)]
    struct Node {
        h: String,
        #[serde(default)]
        p: String,
        t: u8,
        #[serde(default)]
        a: String,
        #[serde(default)]
        k: String,
        #[serde(default)]
        s: u64,
    }
    #[derive(Deserialize)]
    struct Reply {
        f: Vec<Node>,
    }
    let command = json!({"a": "f", "c": 1, "r": 1, "ca": 1});
    let reply: Reply = call(client, api, Some(folder), &command).await?;
    let aes = Aes128::new(&(*key).into());
    let total = reply.f.len();
    let entries: Vec<Entry> = reply
        .f
        .into_iter()
        .filter_map(|node| {
            // Puede traer la clave cifrada para varios dueños: vale la que abre el nombre.
            let (packed, name) = node.k.split('/').find_map(|pair| {
                let mut raw = decode_any(pair.rsplit_once(':')?.1)?;
                for block in raw.as_chunks_mut::<16>().0 {
                    let mut plain = Array::from(*block);
                    aes.decrypt_block(&mut plain);
                    *block = plain.into();
                }
                let packed: Option<[u8; 32]> = raw.as_slice().try_into().ok();
                let own = match &packed {
                    Some(packed) => Cipher::new(packed).key,
                    None => raw.try_into().ok()?,
                };
                Some((packed, open_attributes(&own, &node.a)?))
            })?;
            Some(Entry {
                handle: identifier(&node.h)?,
                parent: node.p,
                name,
                size: node.s,
                key: packed.filter(|_| node.t == 0),
            })
        })
        .collect();
    if entries.is_empty() && total > 0 {
        return Err(Error::MegaKey);
    }
    Ok(entries)
}

/// Lanza una orden y espera lo que haga falta si Mega está ocupado.
async fn call<T: serde::de::DeserializeOwned>(
    client: &Client,
    api: &str,
    folder: Option<&str>,
    command: &Value,
) -> Result<T> {
    let mut url = Url::parse(api)
        .and_then(|base| base.join("cs"))
        .map_err(|_| Error::InvalidUrl)?;
    url.query_pairs_mut()
        .append_pair("id", &fastrand::u32(..).to_string());
    if let Some(folder) = folder {
        url.query_pairs_mut().append_pair("n", folder);
    }
    let body = serde_json::to_vec(&[command])?;
    let mut proof: Option<String> = None;
    let mut attempt = 0;
    loop {
        attempt += 1;
        let mut request = client
            .post(url.clone())
            .header("content-type", "application/json")
            .body(body.clone());
        if let Some(proof) = proof.take() {
            request = request.header("x-hashcash", proof);
        }
        let error = match answer(request).await {
            Ok(Answer::Value(value)) => match value.as_i64() {
                // -3: inténtalo de nuevo; -4 y -6: demasiadas peticiones; -18: ahora no.
                Some(code @ (-3 | -4 | -6 | -18)) => describe(code),
                Some(code) => return Err(describe(code)),
                None => return Ok(serde_json::from_value(value)?),
            },
            Ok(Answer::Puzzle(challenge)) => {
                proof = Some(solve(challenge).await?);
                Error::Status(402)
            }
            Err(error @ Error::Network(_)) => error,
            Err(error @ Error::Status(429 | 500..=599)) => error,
            Err(error) => return Err(error),
        };
        if attempt >= MAX_ATTEMPTS {
            return Err(error);
        }
        if proof.is_none() {
            let wait = Duration::from_millis(500) * 2u32.pow(attempt - 1);
            tokio::time::sleep(wait.mul_f64(0.75 + fastrand::f64() * 0.5)).await;
        }
    }
}

enum Answer {
    Value(Value),
    /// Mega pide un cálculo costoso antes de contestar, para frenar abusos.
    Puzzle(String),
}

async fn answer(request: reqwest::RequestBuilder) -> Result<Answer> {
    let mut response = request.send().await?;
    if let Some(challenge) = response.headers().get("x-hashcash") {
        let text = challenge.to_str().unwrap_or_default();
        return Ok(Answer::Puzzle(text.to_owned()));
    }
    if response.status() != StatusCode::OK {
        return Err(Error::Status(response.status().as_u16()));
    }
    let mut raw = Vec::new();
    while let Some(data) = response.chunk().await? {
        raw.extend_from_slice(&data);
        if raw.len() > MAX_REPLY {
            return Err(Error::Internal("respuesta de Mega demasiado larga".into()));
        }
    }
    // Un error general llega como número suelto; lo demás, dentro de una lista.
    Ok(Answer::Value(match serde_json::from_slice(&raw)? {
        Value::Array(mut all) if !all.is_empty() => all.swap_remove(0),
        other => other,
    }))
}

async fn solve(challenge: String) -> Result<String> {
    tokio::task::spawn_blocking(move || solve_puzzle(&challenge))
        .await
        .map_err(|e| Error::Internal(e.to_string()))?
        .ok_or(Error::Mega(402))
}

/// «1:dificultad:fecha:ficha»: buscar un prefijo cuyo SHA-256, junto con la
/// ficha repetida, quede por debajo de un umbral.
fn solve_puzzle(challenge: &str) -> Option<String> {
    const REPEAT: usize = 262_144;
    let mut parts = challenge.split(':');
    if parts.next()? != "1" {
        return None;
    }
    let easiness: u32 = parts.next()?.parse().ok()?;
    let token = parts.nth(1)?;
    let raw: [u8; 48] = decode(token)?;
    let base = u64::from(((easiness & 63) << 1) + 1);
    let threshold = base.checked_shl((easiness >> 6) * 7 + 3)?;
    let mut buffer = vec![0; 4];
    buffer.extend(raw.repeat(REPEAT));
    let begin = Instant::now();
    for prefix in 0..=u32::MAX {
        buffer[..4].copy_from_slice(&prefix.to_le_bytes());
        let digest = Sha256::digest(&buffer);
        let head = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
        if u64::from(head) <= threshold {
            return Some(format!(
                "1:{token}:{}",
                URL_SAFE_NO_PAD.encode(&buffer[..4])
            ));
        }
        if begin.elapsed() > PUZZLE_TIMEOUT {
            return None;
        }
    }
    None
}

fn describe(code: i64) -> Error {
    match code {
        -2 | -7 | -9 | -11 | -16 => Error::MegaGone,
        -14 => Error::MegaKey,
        -17 => Error::MegaQuota(DEFAULT_WAIT),
        other => Error::Mega(other),
    }
}

/// Mega contesta 509 al agotarse la cuota gratuita y dice cuánto falta.
pub fn quota(headers: &reqwest::header::HeaderMap) -> Error {
    let left = headers
        .get("x-mega-time-left")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
        .map_or(DEFAULT_WAIT, Duration::from_secs);
    Error::MegaQuota(left.clamp(Duration::from_secs(60), Duration::from_secs(24 * 3600)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(raw: &str) -> Option<Link> {
        parse(&Url::parse(raw).unwrap())?.ok()
    }

    #[test]
    fn understands_every_kind_of_link() {
        let (file, folder) = ([7u8; 32], [9u8; 16]);
        let (k32, k16) = (URL_SAFE_NO_PAD.encode(file), URL_SAFE_NO_PAD.encode(folder));
        let expected = Link::File {
            handle: "AbC-1_23".into(),
            key: file,
        };
        for raw in [
            format!("https://mega.nz/file/AbC-1_23#{k32}"),
            format!("https://mega.nz/#!AbC-1_23!{k32}"),
            format!("https://www.mega.co.nz/#!AbC-1_23!{k32}"),
        ] {
            assert!(link(&raw) == Some(expected.clone()), "{raw}");
        }
        let inside = |inside: Option<&str>| Link::Folder {
            folder: "F0ld3r".into(),
            key: folder,
            inside: inside.map(str::to_owned),
        };
        let node = Link::InFolder {
            folder: "F0ld3r".into(),
            key: folder,
            node: "n0de".into(),
        };
        for (raw, expected) in [
            (
                format!("https://mega.nz/folder/F0ld3r#{k16}"),
                &inside(None),
            ),
            (format!("https://mega.nz/#F!F0ld3r!{k16}"), &inside(None)),
            (
                format!("https://mega.nz/folder/F0ld3r#{k16}/folder/sub"),
                &inside(Some("sub")),
            ),
            (
                format!("https://mega.nz/#F!F0ld3r!{k16}!sub"),
                &inside(Some("sub")),
            ),
            (
                format!("https://mega.nz/folder/F0ld3r#{k16}/file/n0de"),
                &node,
            ),
            (format!("https://mega.nz/#F!F0ld3r!{k16}?n0de"), &node),
        ] {
            assert!(link(&raw).as_ref() == Some(expected), "{raw}");
        }
        // Sin clave, con la clave cortada o con algo que no es un archivo.
        for raw in [
            "https://mega.nz/file/AbC-1_23".to_owned(),
            format!("https://mega.nz/file/AbC-1_23#{}", &k32[..20]),
            format!("https://mega.nz/file/../x#{k32}"),
            "https://mega.nz/login".to_owned(),
        ] {
            let parsed = parse(&Url::parse(&raw).unwrap());
            assert!(matches!(parsed, Some(Err(Error::MegaLink))), "{raw}");
        }
        assert!(parse(&Url::parse("https://a.test/file/x#y").unwrap()).is_none());
        assert!(parse(&Url::parse("https://nomega.nz/file/x#y").unwrap()).is_none());
    }

    /// Clave, cifrado y código generados con megajs 1.3.10, otra implementación.
    #[test]
    fn agrees_with_another_implementation() {
        for (size, key, sha256) in include!("../tests/datos/mega.in") {
            let plain: Vec<u8> = (0..size).map(|i: u32| (i * 7 + i / 251) as u8).collect();
            let cipher = Cipher::new(&decode(key).unwrap());
            let mut mac = Mac::new(&cipher);
            mac.update(&plain);
            assert!(mac.matches(), "{size}");
            // Cifrar y descifrar son la misma operación; a saltos, para probar el desplazamiento.
            let mut encrypted = Sha256::new();
            for (i, piece) in plain.chunks(77_777).enumerate() {
                let piece = Bytes::copy_from_slice(piece);
                encrypted.update(cipher.decrypt(i as u64 * 77_777, piece).unwrap());
            }
            assert_eq!(URL_SAFE_NO_PAD.encode(encrypted.finalize()), sha256);
        }
    }

    #[test]
    fn integrity_code_survives_a_pause_and_sees_one_changed_byte() {
        let mut plain: Vec<u8> = (0..3_000_001u32).map(|i| (i * 13 % 253) as u8).collect();
        let mut cipher = Cipher::new(&[5; 32]);
        let run = |cipher: &Cipher, data: &[u8], cut: usize| {
            let mut mac = Mac::new(cipher);
            mac.update(&data[..cut]);
            let saved = mac.save();
            let mut mac = Mac::new(cipher);
            assert!(mac.restore(cut as u64, &saved));
            mac.update(&data[cut..]);
            mac
        };
        let whole = {
            let mut mac = run(&cipher, &plain, 0);
            mac.encrypt_chunk();
            mac.close_chunk();
            mac.whole
        };
        for i in 0..4 {
            cipher.mac[i] = whole[i] ^ whole[i + 4];
            cipher.mac[i + 4] = whole[i + 8] ^ whole[i + 12];
        }
        for cut in [0, 5, 16, 131_072, 131_080, 2_000_000, plain.len()] {
            assert!(run(&cipher, &plain, cut).matches(), "corte en {cut}");
        }
        plain[1_234_567] ^= 1;
        assert!(!run(&cipher, &plain, 99).matches());
    }

    #[test]
    fn solves_the_puzzle() {
        // Dificultad mínima: basta con que el resultado cumpla lo que se pide.
        let token = URL_SAFE_NO_PAD.encode([3u8; 48]);
        let proof = solve_puzzle(&format!("1:255:1731410499:{token}")).unwrap();
        assert!(proof.starts_with(&format!("1:{token}:")));
        assert!(solve_puzzle("2:255:0:abc").is_none());
    }
}
