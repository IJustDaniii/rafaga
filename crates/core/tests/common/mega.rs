//! Un Mega de mentira: la misma API y el mismo cifrado, en este equipo.
#![allow(dead_code, clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aes::cipher::{BlockCipherEncrypt, KeyInit};
use aes::Aes128;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ctr::cipher::{KeyIvInit, StreamCipher};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub struct Mega {
    files: Mutex<HashMap<String, Stored>>,
    folder_key: [u8; 16],
    pub addr: String,
    /// Las direcciones temporales anteriores a este número han caducado.
    pub oldest: AtomicU64,
    issued: AtomicU64,
    /// Peticiones de datos que se sirven antes de agotar la cuota.
    pub quota: AtomicUsize,
    /// Cuántas veces responder «estoy ocupado» (-3).
    pub busy: AtomicUsize,
    /// Cuántas veces pedir el cálculo previo.
    pub puzzles: AtomicUsize,
    /// Bytes por segundo de cada conexión; 0 es sin límite.
    pub rate: AtomicU64,
    pub served: AtomicU64,
    pub calls: AtomicUsize,
}

struct Stored {
    name: String,
    encrypted: Arc<Vec<u8>>,
    packed: [u8; 32],
}

impl Stored {
    fn key(&self) -> [u8; 16] {
        std::array::from_fn(|i| self.packed[i] ^ self.packed[i + 16])
    }

    fn attributes(&self) -> String {
        attributes(&self.key(), &self.name)
    }
}

fn encrypt(key: &[u8; 16], block: &mut [u8; 16]) {
    let mut out = (*block).into();
    Aes128::new(&(*key).into()).encrypt_block(&mut out);
    *block = out.into();
}

/// AES-CBC de lo que haya, desde `state`, rellenando con ceros.
fn cbc(key: &[u8; 16], mut state: [u8; 16], data: &[u8]) -> (Vec<u8>, [u8; 16]) {
    let mut out = Vec::new();
    for part in data.chunks(16) {
        for (a, b) in state.iter_mut().zip(part) {
            *a ^= b;
        }
        encrypt(key, &mut state);
        out.extend(state);
    }
    (out, state)
}

fn attributes(key: &[u8; 16], name: &str) -> String {
    let text = format!("MEGA{}", json!({ "n": name }));
    URL_SAFE_NO_PAD.encode(cbc(key, [0; 16], text.as_bytes()).0)
}

/// Código de integridad, hecho por trozos enteros y no según llegan los datos.
fn code(key: &[u8; 16], nonce: &[u8; 8], data: &[u8]) -> [u8; 8] {
    let start: [u8; 16] = std::array::from_fn(|i| nonce[i % 8]);
    let (mut all, mut pos, mut size) = (Vec::new(), 0, 0x20000);
    while pos < data.len() {
        let end = (pos + size).min(data.len());
        all.extend(cbc(key, start, &data[pos..end]).1);
        pos = end;
        size = (size + 0x20000).min(0x100000);
    }
    let whole = cbc(key, [0; 16], &all).1;
    std::array::from_fn(|i| {
        let at = if i < 4 { i } else { i + 4 };
        whole[at] ^ whole[at + 4]
    })
}

impl Mega {
    pub async fn start() -> Arc<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Arc::new(Self {
            files: Mutex::default(),
            folder_key: *b"clave de carpeta",
            addr: format!("http://{}", listener.local_addr().unwrap()),
            oldest: AtomicU64::new(0),
            issued: AtomicU64::new(0),
            quota: AtomicUsize::new(usize::MAX),
            busy: AtomicUsize::new(0),
            puzzles: AtomicUsize::new(0),
            rate: AtomicU64::new(0),
            served: AtomicU64::new(0),
            calls: AtomicUsize::new(0),
        });
        let shared = server.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let server = shared.clone();
                tokio::spawn(async move {
                    let _ = server.serve(socket).await;
                });
            }
        });
        server
    }

    /// Sube un archivo y devuelve su enlace.
    pub fn put(&self, handle: &str, name: &str, data: &[u8]) -> String {
        let seed = handle.bytes().fold(7u8, |a, b| a.wrapping_mul(31) ^ b);
        let key: [u8; 16] = std::array::from_fn(|i| seed.wrapping_add(i as u8 * 17));
        let nonce: [u8; 8] = std::array::from_fn(|i| seed ^ (i as u8 * 29));
        let mut packed = [0; 32];
        packed[16..24].copy_from_slice(&nonce);
        packed[24..].copy_from_slice(&code(&key, &nonce, data));
        for i in 0..16 {
            packed[i] = key[i] ^ packed[i + 16];
        }
        let mut iv = [0; 16];
        iv[..8].copy_from_slice(&nonce);
        let mut encrypted = data.to_vec();
        ctr::Ctr64BE::<Aes128>::new(&key.into(), &iv.into()).apply_keystream(&mut encrypted);
        let stored = Stored {
            name: name.into(),
            encrypted: encrypted.into(),
            packed,
        };
        self.files.lock().unwrap().insert(handle.into(), stored);
        format!(
            "https://mega.nz/file/{handle}#{}",
            URL_SAFE_NO_PAD.encode(packed)
        )
    }

    /// Cambia un byte de lo guardado sin que el enlace se entere.
    pub fn corrupt(&self, handle: &str, at: usize) {
        let mut files = self.files.lock().unwrap();
        let file = files.get_mut(handle).unwrap();
        Arc::make_mut(&mut file.encrypted)[at] ^= 0x55;
    }

    /// Enlace a una carpeta compartida con todo lo subido.
    pub fn folder(&self) -> String {
        let key = URL_SAFE_NO_PAD.encode(self.folder_key);
        format!("https://mega.nz/folder/carpeta1#{key}")
    }

    async fn serve(&self, mut socket: TcpStream) -> std::io::Result<()> {
        loop {
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(socket.read_u8().await?);
            }
            let head = String::from_utf8_lossy(&head).to_lowercase();
            let original = head.lines().next().unwrap_or_default().to_owned();
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok())
                .unwrap_or(0usize);
            let mut body = vec![0; length];
            socket.read_exact(&mut body).await?;
            let path = original.split(' ').nth(1).unwrap_or("/").to_owned();
            if path.starts_with("/cs") {
                self.calls.fetch_add(1, Ordering::Relaxed);
                if !head.contains("x-hashcash:") && take(&self.puzzles) {
                    let token = URL_SAFE_NO_PAD.encode([1u8; 48]);
                    let reply = format!("HTTP/1.1 402 Payment Required\r\nX-Hashcash: 1:255:1:{token}\r\nContent-Length: 0\r\n\r\n");
                    socket.write_all(reply.as_bytes()).await?;
                    continue;
                }
                let reply = self.command(&path, &serde_json::from_slice(&body)?);
                let text = reply.to_string();
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", text.len());
                socket.write_all((head + &text).as_bytes()).await?;
            } else {
                self.data(&mut socket, &path).await?;
            }
        }
    }

    fn command(&self, path: &str, body: &Value) -> Value {
        if take(&self.busy) {
            return json!(-3);
        }
        let files = self.files.lock().unwrap();
        let command = &body[0];
        match command["a"].as_str() {
            Some("g") => {
                let handle = command["p"].as_str().or(command["n"].as_str()).unwrap();
                let Some((handle, file)) = files.iter().find(|(h, _)| *h == handle) else {
                    return json!([-9]);
                };
                let issue = self.issued.fetch_add(1, Ordering::Relaxed);
                json!([{
                    "s": file.encrypted.len(),
                    "at": file.attributes(),
                    "g": format!("{}/dl/{issue}/{handle}", self.addr),
                }])
            }
            Some("f") => {
                assert!(path.contains("n=carpeta1"));
                let wrap = |mut key: Vec<u8>| {
                    for block in key.as_chunks_mut::<16>().0 {
                        encrypt(&self.folder_key, block);
                    }
                    format!("raiz:{}", URL_SAFE_NO_PAD.encode(key))
                };
                let root = [3u8; 16];
                let mut nodes = vec![json!({
                    "h": "raiz", "p": "fuera", "t": 1, "k": wrap(root.to_vec()),
                    "a": attributes(&root, "Mi carpeta"),
                })];
                nodes.extend(files.iter().map(|(handle, file)| {
                    json!({
                        "h": handle, "p": "raiz", "t": 0, "s": file.encrypted.len(),
                        "a": file.attributes(), "k": wrap(file.packed.to_vec()),
                    })
                }));
                json!([{ "f": nodes }])
            }
            _ => json!([-2]),
        }
    }

    /// `/dl/<número>/<archivo>/<desde>-<hasta>`
    async fn data(&self, socket: &mut TcpStream, path: &str) -> std::io::Result<()> {
        let mut parts = path.trim_start_matches("/dl/").split('/');
        let issue: u64 = parts.next().unwrap().parse().unwrap();
        let handle = parts.next().unwrap();
        let (start, end) = parts.next().unwrap().split_once('-').unwrap();
        let (start, end): (usize, usize) = (start.parse().unwrap(), end.parse().unwrap());
        if issue < self.oldest.load(Ordering::Relaxed) {
            let reply = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
            return socket.write_all(reply).await;
        }
        if self.quota.load(Ordering::Relaxed) != usize::MAX && !take(&self.quota) {
            let reply = b"HTTP/1.1 509 Bandwidth Limit Exceeded\r\nX-MEGA-Time-Left: 7200\r\nContent-Length: 0\r\n\r\n";
            return socket.write_all(reply).await;
        }
        let all = {
            let files = self.files.lock().unwrap();
            let found = files.iter().find(|(h, _)| h.to_lowercase() == handle);
            found.unwrap().1.encrypted.clone()
        };
        let piece = &all[start..=end];
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", piece.len());
        socket.write_all(head.as_bytes()).await?;
        for part in piece.chunks(16 * 1024) {
            // Antes de enviar: si no, un archivo pequeño llegaría entero al instante.
            let rate = self.rate.load(Ordering::Relaxed);
            if rate > 0 {
                let pause = part.len() as f64 / rate as f64;
                tokio::time::sleep(std::time::Duration::from_secs_f64(pause)).await;
            }
            socket.write_all(part).await?;
            self.served.fetch_add(part.len() as u64, Ordering::Relaxed);
        }
        Ok(())
    }
}

fn take(counter: &AtomicUsize) -> bool {
    counter
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok()
}
