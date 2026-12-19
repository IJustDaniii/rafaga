//! Cliente mínimo de la API v3 de VirusTotal.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::{multipart, Client, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::error::{Error, Result};
use crate::file_name;

const API: &str = "https://www.virustotal.com/api/v3";
/// Por encima de esto hay que pedir una dirección de subida especial.
const DIRECT_UPLOAD: u64 = 32 * 1024 * 1024;
const MAX_UPLOAD: u64 = 650 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct FileReport {
    pub malicious: u32,
    pub suspicious: u32,
    pub harmless: u32,
    pub undetected: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Lookup {
    Found(FileReport),
    Unknown,
}

/// Límites del plan gratuito. Las peticiones de más esperan su turno en orden.
pub struct Quota {
    per_minute: usize,
    per_day: u32,
    window: Duration,
    store: Option<PathBuf>,
    state: Mutex<QuotaState>,
}

struct QuotaState {
    recent: VecDeque<Instant>,
    daily: Daily,
}

#[derive(Default, Serialize, Deserialize)]
struct Daily {
    day: u64,
    used: u32,
}

impl Quota {
    pub fn new(per_minute: usize, per_day: u32, window: Duration, store: Option<PathBuf>) -> Self {
        let daily = store
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default();
        let recent = VecDeque::new();
        Self {
            per_minute,
            per_day,
            window,
            store,
            state: Mutex::new(QuotaState { recent, daily }),
        }
    }

    /// 4 por minuto y 500 al día. `store` conserva la cuenta diaria.
    pub fn free_plan(store: Option<PathBuf>) -> Self {
        Self::new(4, 500, Duration::from_secs(60), store)
    }

    async fn acquire(&self) -> Result<()> {
        // El cerrojo se mantiene durante la espera: así se forma la cola.
        let mut state = self.state.lock().await;
        let day = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() / 86_400)
            .unwrap_or_default();
        if state.daily.day != day {
            state.daily = Daily { day, used: 0 };
        }
        if state.daily.used >= self.per_day {
            return Err(Error::DailyQuota(self.per_day));
        }
        while state.recent.len() >= self.per_minute {
            if let Some(oldest) = state.recent.pop_front() {
                tokio::time::sleep_until(oldest + self.window).await;
            }
        }
        state.recent.push_back(Instant::now());
        state.daily.used += 1;
        if let (Some(store), Ok(json)) = (&self.store, serde_json::to_vec(&state.daily)) {
            if let Err(error) = std::fs::write(store, json) {
                tracing::warn!(%error, "no se pudo guardar el uso de VirusTotal");
            }
        }
        Ok(())
    }
}

pub struct VirusTotal {
    client: Client,
    base: String,
    key: String,
    quota: Arc<Quota>,
    poll: Duration,
}

#[derive(Deserialize)]
struct Envelope<T> {
    data: T,
}

#[derive(Deserialize)]
struct Object<A> {
    attributes: A,
}

#[derive(Deserialize)]
struct FileAttributes {
    #[serde(default)]
    last_analysis_stats: FileReport,
}

#[derive(Deserialize)]
struct AnalysisAttributes {
    status: String,
    #[serde(default)]
    stats: FileReport,
}

#[derive(Deserialize)]
struct AnalysisId {
    id: String,
}

impl VirusTotal {
    pub fn new(key: String, quota: Arc<Quota>) -> Result<Self> {
        Self::with_base(API, key, quota, Duration::from_secs(20))
    }

    /// Permite apuntar a un servidor de pruebas.
    pub fn with_base(base: &str, key: String, quota: Arc<Quota>, poll: Duration) -> Result<Self> {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self {
            client,
            base: base.into(),
            key,
            quota,
            poll,
        })
    }

    async fn send(&self, request: RequestBuilder) -> Result<Response> {
        self.quota.acquire().await?;
        let mut key =
            reqwest::header::HeaderValue::from_str(&self.key).map_err(|_| Error::BadKey)?;
        key.set_sensitive(true);
        let response = request.header("x-apikey", key).send().await?;
        match response.status() {
            status if status.is_success() || status == StatusCode::NOT_FOUND => Ok(response),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(Error::BadKey),
            StatusCode::TOO_MANY_REQUESTS => Err(Error::RateLimited),
            StatusCode::PAYLOAD_TOO_LARGE => Err(Error::TooLarge),
            status => Err(Error::VirusTotal(status.as_u16())),
        }
    }

    /// Pregunta por el hash. Nunca envía el archivo.
    pub async fn lookup(&self, sha256: &str) -> Result<Lookup> {
        let url = format!("{}/files/{sha256}", self.base);
        let response = self.send(self.client.get(url)).await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(Lookup::Unknown);
        }
        let found: Envelope<Object<FileAttributes>> = response.json().await?;
        Ok(Lookup::Found(found.data.attributes.last_analysis_stats))
    }

    /// Sube el archivo y espera el resultado.
    ///
    /// Lo hace visible para los analistas de VirusTotal: solo debe llamarse
    /// después de que el usuario lo confirme.
    pub async fn upload(&self, path: &Path) -> Result<FileReport> {
        let size = tokio::fs::metadata(path).await?.len();
        if size > MAX_UPLOAD {
            return Err(Error::TooLarge);
        }
        let url = if size > DIRECT_UPLOAD {
            let url = format!("{}/files/upload_url", self.base);
            let given: Envelope<String> = self.expect(self.client.get(url)).await?.json().await?;
            given.data
        } else {
            format!("{}/files", self.base)
        };
        let part = multipart::Part::file(path)
            .await?
            .file_name(file_name(path));
        let form = multipart::Form::new().part("file", part);
        let response = self.expect(self.client.post(url).multipart(form)).await?;
        let analysis: Envelope<AnalysisId> = response.json().await?;

        let url = format!("{}/analyses/{}", self.base, analysis.data.id);
        for _ in 0..45 {
            tokio::time::sleep(self.poll).await;
            let response = self.expect(self.client.get(&url)).await?;
            let state: Envelope<Object<AnalysisAttributes>> = response.json().await?;
            if state.data.attributes.status == "completed" {
                return Ok(state.data.attributes.stats);
            }
        }
        Err(Error::Timeout)
    }

    /// Como `send`, para peticiones en las que un 404 también es un error.
    async fn expect(&self, request: RequestBuilder) -> Result<Response> {
        let response = self.send(request).await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(Error::VirusTotal(404));
        }
        Ok(response)
    }
}
