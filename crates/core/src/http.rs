use std::fmt;
use std::time::{Duration, SystemTime};

use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT_ENCODING, CONTENT_DISPOSITION, CONTENT_RANGE,
    CONTENT_TYPE, ETAG, LAST_MODIFIED, RANGE, RETRY_AFTER,
};
use reqwest::{Client, Response, StatusCode};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::engine::EngineConfig;
use crate::error::{Error, Result};
use crate::filename;

/// Cabeceras que acompañan a la descarga (cookies, referer, user-agent…).
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestHeaders(Vec<(String, String)>);

/// Los nombres se pueden registrar; los valores, jamás.
impl fmt::Debug for RequestHeaders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|(name, _)| name))
            .finish()
    }
}

/// Las controla el motor; aceptarlas de fuera rompería los rangos.
const RESERVED: [&str; 9] = [
    "host",
    "range",
    "if-range",
    "connection",
    "content-length",
    "transfer-encoding",
    "accept-encoding",
    "upgrade",
    "te",
];
const SENSITIVE: [&str; 3] = ["cookie", "authorization", "proxy-authorization"];

impl RequestHeaders {
    pub fn new(pairs: impl IntoIterator<Item = (String, String)>) -> Self {
        Self(
            pairs
                .into_iter()
                .filter(|(name, _)| !RESERVED.contains(&name.to_ascii_lowercase().as_str()))
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Cabeceras para `target`. Si la redirección llevó a otro sitio, las
    /// credenciales del sitio original se quedan fuera.
    fn for_target(&self, origin: &Url, target: &Url) -> HeaderMap {
        let same_site = origin.host_str() == target.host_str()
            && origin.port_or_known_default() == target.port_or_known_default();
        let mut map = HeaderMap::new();
        for (name, value) in &self.0 {
            let lower = name.to_ascii_lowercase();
            if !same_site && SENSITIVE.contains(&lower.as_str()) {
                continue;
            }
            if let (Ok(name), Ok(mut value)) = (
                HeaderName::from_bytes(lower.as_bytes()),
                HeaderValue::from_str(value),
            ) {
                value.set_sensitive(SENSITIVE.contains(&lower.as_str()));
                map.insert(name, value);
            }
        }
        map.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        map
    }
}

#[derive(Debug, Clone)]
pub struct RemoteInfo {
    /// Dirección final tras las redirecciones.
    pub final_url: Url,
    pub size: Option<u64>,
    pub accepts_ranges: bool,
    pub file_name: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub content_type: Option<String>,
}

impl RemoteInfo {
    /// Validador para `If-Range`: un ETag débil no sirve para comparar bytes.
    pub fn validator(&self) -> Option<&str> {
        self.etag
            .as_deref()
            .filter(|tag| !tag.starts_with("W/"))
            .or(self.last_modified.as_deref())
    }
}

/// Lo que el navegador vio antes de cederla, para no guardar una página de
/// error o de inicio de sesión en lugar del archivo.
#[derive(Debug, Clone, Default)]
pub struct Expectation {
    pub size: Option<u64>,
    pub content_type: Option<String>,
}

impl Expectation {
    pub fn accepts(&self, info: &RemoteInfo) -> bool {
        if let (Some(expected), Some(actual)) = (self.size, info.size) {
            if expected != actual {
                return false;
            }
        }
        let is_html = |t: &Option<String>| {
            t.as_deref()
                .is_some_and(|t| t.trim_start().to_ascii_lowercase().starts_with("text/html"))
        };
        is_html(&self.content_type) || !is_html(&info.content_type)
    }
}

pub fn build_client(config: &EngineConfig) -> Result<Client> {
    // Solo HTTP/1.1: en HTTP/2 todas las peticiones viajarían por una única
    // conexión TCP y el límite por conexión del servidor anularía la ventaja.
    Ok(Client::builder()
        .user_agent(concat!("Rafaga/", env!("CARGO_PKG_VERSION")))
        .http1_only()
        .connect_timeout(config.connect_timeout)
        .read_timeout(config.read_timeout)
        .pool_idle_timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()?)
}

pub fn parse_url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw.trim()).map_err(|_| Error::InvalidUrl)?;
    match url.scheme() {
        "http" | "https" if url.host_str().is_some() => Ok(url),
        "http" | "https" => Err(Error::InvalidUrl),
        _ => Err(Error::UnsupportedScheme),
    }
}

/// Averigua tamaño, nombre y soporte de rangos pidiendo un solo byte.
///
/// Se usa `GET` con `Range` y no `HEAD` porque muchos servidores y enlaces
/// firmados rechazan `HEAD`, y porque demuestra que los rangos funcionan.
pub async fn probe(client: &Client, url: &Url, headers: &RequestHeaders) -> Result<RemoteInfo> {
    let (info, response) = open(client, url, headers, 1).await.map_err(|(e, _)| e)?;
    if response.status() == StatusCode::PARTIAL_CONTENT && response.content_length() == Some(1) {
        // Leer ese byte deja la conexión libre para la descarga que vendrá.
        let _ = response.bytes().await;
    }
    Ok(info)
}

/// Pide los primeros `len` bytes: la misma respuesta informa del archivo y
/// empieza a traerlo. Los errores incluyen la espera que pida el servidor.
pub async fn open(
    client: &Client,
    url: &Url,
    headers: &RequestHeaders,
    len: u64,
) -> Result<(RemoteInfo, Response), (Error, Option<Duration>)> {
    let response = client
        .get(url.clone())
        .headers(headers.for_target(url, url))
        .header(RANGE, format!("bytes=0-{}", len.max(1) - 1))
        .send()
        .await
        .map_err(|e| (e.into(), None))?;
    let status = response.status();
    let map = response.headers();
    let content_range = map.get(CONTENT_RANGE).and_then(|v| v.to_str().ok());
    let (size, accepts_ranges) = match status {
        StatusCode::PARTIAL_CONTENT => {
            let range = content_range.and_then(parse_content_range);
            let total = range.filter(|r| r.start == 0).and_then(|r| r.total);
            (total, total.is_some())
        }
        // Un archivo vacío no puede servir el byte 0.
        StatusCode::RANGE_NOT_SATISFIABLE if content_range == Some("bytes */0") => (Some(0), false),
        _ if status.is_success() => (response.content_length(), false),
        _ => return Err((Error::Status(status.as_u16()), retry_after(map))),
    };
    let text = |name| {
        map.get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let content_type = text(CONTENT_TYPE);
    let info = RemoteInfo {
        file_name: filename::from_response(
            map.get(CONTENT_DISPOSITION).map(HeaderValue::as_bytes),
            response.url(),
            url,
            content_type.as_deref(),
        ),
        final_url: response.url().clone(),
        size,
        accepts_ranges,
        etag: text(ETAG),
        last_modified: text(LAST_MODIFIED),
        content_type,
    };
    Ok((info, response))
}

pub fn request(
    client: &Client,
    origin: &Url,
    target: &Url,
    headers: &RequestHeaders,
) -> reqwest::RequestBuilder {
    client
        .get(target.clone())
        .headers(headers.for_target(origin, target))
}

#[derive(Debug, PartialEq, Eq)]
pub struct ContentRange {
    pub start: u64,
    pub total: Option<u64>,
}

pub fn parse_content_range(value: &str) -> Option<ContentRange> {
    let (range, total) = value.trim().strip_prefix("bytes ")?.split_once('/')?;
    Some(ContentRange {
        start: range.split_once('-')?.0.trim().parse().ok()?,
        total: total.trim().parse().ok(),
    })
}

/// `Retry-After` admite segundos o una fecha HTTP.
pub fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let date = httpdate::parse_http_date(value).ok()?;
    Some(date.duration_since(SystemTime::now()).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_stay_on_their_site() {
        let headers = RequestHeaders::new([
            ("Cookie".into(), "s=1".into()),
            ("Referer".into(), "https://a.test/".into()),
            ("Range".into(), "bytes=5-".into()),
        ]);
        let a = Url::parse("https://a.test/f").unwrap();
        let b = Url::parse("https://cdn.test/f").unwrap();
        let same = headers.for_target(&a, &a);
        assert!(same.contains_key("cookie") && !same.contains_key("range"));
        let other = headers.for_target(&a, &b);
        assert!(!other.contains_key("cookie") && other.contains_key("referer"));
        assert!(!format!("{headers:?}").contains("s=1"));
    }

    #[test]
    fn parses_headers() {
        let range = parse_content_range("bytes 0-0/1234").unwrap();
        assert_eq!((range.start, range.total), (0, Some(1234)));
        assert_eq!(parse_content_range("bytes 5-9/*").unwrap().total, None);
        let mut map = HeaderMap::new();
        map.insert(RETRY_AFTER, HeaderValue::from_static("7"));
        assert_eq!(retry_after(&map), Some(Duration::from_secs(7)));
        map.insert(
            RETRY_AFTER,
            HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT"),
        );
        assert_eq!(retry_after(&map), Some(Duration::ZERO));
    }

    #[test]
    fn rejects_other_schemes() {
        assert!(matches!(
            parse_url("file:///c:/x"),
            Err(Error::UnsupportedScheme)
        ));
        assert!(matches!(parse_url("hola"), Err(Error::InvalidUrl)));
        assert!(parse_url(" https://a.test/x ").is_ok());
    }
}
