//! Busca versiones nuevas en las *releases* de GitHub, con el repositorio público o privado.
//!
//! Sin credenciales solo se ve un repositorio público. Si es privado, GitHub responde
//! como si no existiera, y hace falta un token de solo lectura que el usuario guarda
//! en el Administrador de credenciales. Nunca se incluye uno en el programa.

use std::sync::Arc;
use std::time::Duration;

use keyring::{Entry, Error as KeyringError};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::App;

const REPO: &str = "IJustDaniii/rafaga";
const PAGE_PREFIX: &str = "https://github.com/IJustDaniii/rafaga/";
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("No se pudo conectar con GitHub: {0}")]
    Network(String),
    #[error(
        "GitHub no muestra ninguna versión: o aún no hay publicadas, o el repositorio es privado y hace falta un token de solo lectura (Ajustes)"
    )]
    Hidden,
    #[error("El token de GitHub no vale o ha caducado")]
    BadToken,
    #[error("GitHub limita las consultas; prueba más tarde")]
    RateLimited,
    #[error("GitHub respondió algo inesperado")]
    Unexpected,
    #[error("No se pudo usar el Administrador de credenciales: {0}")]
    Keyring(String),
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current: String,
    pub latest: String,
    pub newer: bool,
    /// Página de la versión, para abrirla en el navegador.
    pub url: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
}

fn entry() -> Result<Entry, Error> {
    let copy = std::env::var("RAFAGA_CANAL").unwrap_or_default();
    Entry::new("Rafaga", &format!("github{copy}")).map_err(|e| Error::Keyring(e.to_string()))
}

pub fn token() -> Result<Option<String>, Error> {
    // Para pruebas y automatización: tiene prioridad y no se guarda en ninguna parte.
    if let Some(token) = std::env::var("RAFAGA_GITHUB_TOKEN")
        .ok()
        .filter(|t| !t.trim().is_empty())
    {
        return Ok(Some(token));
    }
    match entry()?.get_password() {
        Ok(token) => Ok(Some(token)),
        Err(KeyringError::NoEntry) => Ok(None),
        Err(error) => Err(Error::Keyring(error.to_string())),
    }
}

/// Guarda el token; una cadena vacía lo borra.
pub fn store_token(token: &str) -> Result<(), Error> {
    let entry = entry()?;
    let result = if token.trim().is_empty() {
        match entry.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(error) => Err(error),
        }
    } else {
        entry.set_password(token.trim())
    };
    result.map_err(|e| Error::Keyring(e.to_string()))
}

pub async fn check() -> Result<UpdateInfo, Error> {
    let client = reqwest::Client::builder()
        .user_agent("Rafaga-actualizaciones")
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| Error::Network(e.to_string()))?;
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let fetch = |token: Option<String>| {
        let mut request = client
            .get(&url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        request.send()
    };
    let mut response = fetch(None).await.map_err(network)?;
    // Un repositorio privado se ve como inexistente (404) para quien no tiene permiso.
    if matches!(response.status().as_u16(), 401 | 403 | 404) {
        if let Some(token) = token()? {
            response = fetch(Some(token)).await.map_err(network)?;
            if response.status().as_u16() == 401 {
                return Err(Error::BadToken);
            }
        }
    }
    match response.status().as_u16() {
        200 => {}
        403 | 429 if rate_limited(&response) => return Err(Error::RateLimited),
        404 => return Err(Error::Hidden),
        401 | 403 => return Err(Error::Hidden),
        _ => return Err(Error::Unexpected),
    }
    let release: Release = response.json().await.map_err(|_| Error::Unexpected)?;
    info(&release.tag_name, &release.html_url)
}

fn rate_limited(response: &reqwest::Response) -> bool {
    response
        .headers()
        .get("x-ratelimit-remaining")
        .and_then(|v| v.to_str().ok())
        == Some("0")
}

fn network(error: reqwest::Error) -> Error {
    Error::Network(error.without_url().to_string())
}

fn info(tag: &str, page: &str) -> Result<UpdateInfo, Error> {
    let latest = version_of(tag).ok_or(Error::Unexpected)?;
    let current = version_of(CURRENT).ok_or(Error::Unexpected)?;
    // La dirección sale de GitHub: solo se abre si es una página de este repositorio.
    let url = if page.starts_with(PAGE_PREFIX) {
        page.to_owned()
    } else {
        format!("{PAGE_PREFIX}releases/latest")
    };
    Ok(UpdateInfo {
        current: CURRENT.to_owned(),
        latest: tag.trim_start_matches(['v', 'V']).to_owned(),
        newer: latest > current,
        url,
    })
}

/// `v1.2.10-beta` → (1, 2, 10). Lo que sigue al número se ignora.
pub(crate) fn version_of(text: &str) -> Option<(u64, u64, u64)> {
    let text = text.trim().trim_start_matches(['v', 'V']);
    let core = text.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((
        parts.next()??,
        parts.next().flatten().unwrap_or(0),
        parts.next().flatten().unwrap_or(0),
    ))
}

/// Busca y guarda el resultado, avisando a la ventana.
pub async fn refresh(handle: &AppHandle, app: &App) -> Result<UpdateInfo, Error> {
    let found = check().await?;
    *app.update.lock() = Some(found.clone());
    let _ = handle.emit("actualizacion", found.clone());
    Ok(found)
}

/// Al abrir y cada pocas horas, mientras Ráfaga siga abierta y el usuario lo permita.
pub async fn watch(handle: AppHandle, app: Arc<App>) {
    tokio::time::sleep(Duration::from_secs(10)).await;
    loop {
        if app.prefs().check_updates {
            if let Err(error) = refresh(&handle, &app).await {
                tracing::debug!(%error, "búsqueda de versiones sin resultado");
            }
        }
        tokio::time::sleep(Duration::from_secs(6 * 60 * 60)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number_not_by_text() {
        assert!(version_of("v1.10.0") > version_of("1.9.9"));
        assert!(version_of("1.2.0") > version_of("1.1.0"));
        assert_eq!(version_of("v1.2.0-beta.1"), Some((1, 2, 0)));
        assert_eq!(version_of("2"), Some((2, 0, 0)));
        assert_eq!(version_of("basura"), None);
    }

    #[test]
    fn foreign_links_are_replaced() {
        let current = version_of(CURRENT).unwrap();
        let tag = format!("v{}.{}.{}", current.0, current.1, current.2 + 1);
        let found = info(&tag, "https://evil.example/x").unwrap();
        assert!(found.newer);
        assert_eq!(found.url, format!("{PAGE_PREFIX}releases/latest"));
        let same = info(
            &format!("v{CURRENT}"),
            &format!("{PAGE_PREFIX}releases/tag/x"),
        )
        .unwrap();
        assert!(!same.newer);
    }
}
