//! Servidor HTTP mínimo con los defectos que hacen falta para probar el motor.
#![allow(dead_code, clippy::unwrap_used)]

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Instant;

pub struct Server {
    pub body: Mutex<Arc<Vec<u8>>>,
    pub etag: Mutex<String>,
    pub ranges: AtomicBool,
    /// Bytes por segundo de cada conexión; 0 es sin límite.
    pub rate: AtomicU64,
    /// Bytes por segundo entre todas las conexiones, como una línea real; 0 es sin límite.
    pub line: AtomicU64,
    line_slot: Mutex<Instant>,
    /// Milisegundos que tarda en llegar cada respuesta.
    pub latency: AtomicU64,
    /// Cuántas respuestas de datos dejar colgadas a los 64 KB.
    pub stall: AtomicUsize,
    /// Cuántas peticiones de datos contestar con 503 + `Retry-After: 1`.
    pub reject: AtomicUsize,
    /// Cuántas respuestas de datos cortar a mitad.
    pub cut: AtomicUsize,
    /// Conexiones de datos simultáneas permitidas; el resto recibe 403.
    pub max_parallel: AtomicUsize,
    pub parallel: AtomicUsize,
    pub peak: AtomicUsize,
    pub served: AtomicU64,
    pub requests: Mutex<Vec<String>>,
    pub addr: String,
}

pub fn sample(len: usize, seed: u64) -> Vec<u8> {
    let mut rng = fastrand::Rng::with_seed(seed);
    let mut data = vec![0; len];
    rng.fill(&mut data);
    data
}

pub fn sha256(data: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Server {
    pub async fn start(body: Vec<u8>) -> Arc<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Arc::new(Self {
            body: Mutex::new(Arc::new(body)),
            etag: Mutex::new("\"v1\"".into()),
            ranges: AtomicBool::new(true),
            rate: AtomicU64::new(0),
            line: AtomicU64::new(0),
            line_slot: Mutex::new(Instant::now()),
            latency: AtomicU64::new(0),
            stall: AtomicUsize::new(0),
            reject: AtomicUsize::new(0),
            cut: AtomicUsize::new(0),
            max_parallel: AtomicUsize::new(usize::MAX),
            parallel: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            served: AtomicU64::new(0),
            requests: Mutex::default(),
            addr: listener.local_addr().unwrap().to_string(),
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

    pub fn url(&self, path: &str) -> String {
        format!("http://{}/{path}", self.addr)
    }

    async fn serve(&self, mut socket: TcpStream) -> std::io::Result<()> {
        socket.set_nodelay(true)?;
        loop {
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let byte = socket.read_u8().await?;
                head.push(byte);
            }
            let head = String::from_utf8_lossy(&head).into_owned();
            self.requests.lock().unwrap().push(head.clone());
            if !self.respond(&mut socket, &head).await? {
                return Ok(());
            }
        }
    }

    /// Devuelve `false` si hay que cerrar la conexión.
    async fn respond(&self, socket: &mut TcpStream, head: &str) -> std::io::Result<bool> {
        let header = |name: &str| {
            head.lines().find_map(|l| {
                let (key, value) = l.split_once(':')?;
                key.eq_ignore_ascii_case(name)
                    .then(|| value.trim().to_string())
            })
        };
        let latency = self.latency.load(Ordering::Relaxed);
        if latency > 0 {
            tokio::time::sleep(Duration::from_millis(latency)).await;
        }
        let path = head.split(' ').nth(1).unwrap_or("/");
        if let Some(to) = path.strip_prefix("/redirect/") {
            let reply =
                format!("HTTP/1.1 302 Found\r\nLocation: /{to}\r\nContent-Length: 0\r\n\r\n");
            socket.write_all(reply.as_bytes()).await?;
            return Ok(true);
        }
        let body = self.body.lock().unwrap().clone();
        let etag = self.etag.lock().unwrap().clone();
        let total = body.len();
        let same = header("if-range").is_none_or(|tag| tag == etag);
        let range = header("range")
            .filter(|_| self.ranges.load(Ordering::Relaxed) && same)
            .and_then(|r| {
                let (a, b) = r.strip_prefix("bytes=")?.split_once('-')?;
                let start: usize = a.parse().ok()?;
                let end = b.parse::<usize>().map_or(total, |e| (e + 1).min(total));
                Some((start, end))
            });
        let is_probe = range == Some((0, 1));
        if !is_probe && take(&self.reject) {
            let reply = "HTTP/1.1 503 Busy\r\nRetry-After: 1\r\nContent-Length: 0\r\n\r\n";
            socket.write_all(reply.as_bytes()).await?;
            return Ok(true);
        }
        let parallel = self.parallel.fetch_add(1, Ordering::SeqCst) + 1;
        let _guard = Guard(&self.parallel);
        if parallel > self.max_parallel.load(Ordering::Relaxed) {
            let reply = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
            socket.write_all(reply.as_bytes()).await?;
            return Ok(true);
        }
        self.peak.fetch_max(parallel, Ordering::SeqCst);
        let (start, end) = range.unwrap_or((0, total));
        let status = if range.is_some() {
            format!(
                "206 Partial Content\r\nContent-Range: bytes {start}-{}/{total}",
                end - 1
            )
        } else {
            "200 OK".into()
        };
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nETag: {etag}\r\n\r\n",
            end - start
        );
        socket.write_all(reply.as_bytes()).await?;
        // La que empieza el archivo no: se prueba una que se atasca a mitad.
        if start > 0 && take(&self.stall) {
            self.send(socket, &body[start..end.min(start + 65_536)])
                .await?;
            tokio::time::sleep(Duration::from_secs(120)).await;
            return Ok(false);
        }
        let cut = !is_probe && take(&self.cut);
        let stop = if cut { start + (end - start) / 2 } else { end };
        self.send(socket, &body[start..stop]).await?;
        Ok(!cut)
    }

    async fn send(&self, socket: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
        let rate = self.rate.load(Ordering::Relaxed);
        let line = self.line.load(Ordering::Relaxed);
        let piece = if rate == 0 && line == 0 {
            256 * 1024
        } else {
            16 * 1024
        };
        let begin = Instant::now();
        let mut sent = 0u64;
        for part in data.chunks(piece) {
            if line > 0 {
                let slot = {
                    let mut next = self.line_slot.lock().unwrap();
                    let slot = (*next).max(Instant::now() - Duration::from_millis(20));
                    *next = slot + Duration::from_secs_f64(part.len() as f64 / line as f64);
                    slot
                };
                tokio::time::sleep_until(slot).await;
            }
            socket.write_all(part).await?;
            sent += part.len() as u64;
            self.served.fetch_add(part.len() as u64, Ordering::Relaxed);
            if rate > 0 {
                let due = Duration::from_secs_f64(sent as f64 / rate as f64);
                tokio::time::sleep_until(begin + due).await;
            }
        }
        Ok(())
    }
}

struct Guard<'a>(&'a AtomicUsize);

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn take(counter: &AtomicUsize) -> bool {
    counter
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok()
}
