use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::http::RemoteInfo;

const VERSION: u32 = 1;

/// Contenido del archivo `.part.json` que acompaña a una descarga a medias.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartState {
    pub version: u32,
    pub total: u64,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// Intervalos `[inicio, fin)` ya escritos.
    pub done: Vec<(u64, u64)>,
    /// Hasta dónde llega el SHA-256 y su estado interno, para no releer al reanudar.
    pub hashed: u64,
    pub hash_state: String,
    /// Lo mismo para el código de integridad de Mega; vacío en lo demás.
    #[serde(default)]
    pub mac_state: String,
}

impl PartState {
    pub fn new(info: &RemoteInfo, total: u64) -> Self {
        Self {
            version: VERSION,
            total,
            etag: info.etag.clone(),
            last_modified: info.last_modified.clone(),
            done: Vec::new(),
            hashed: 0,
            hash_state: String::new(),
            mac_state: String::new(),
        }
    }

    pub fn load(target: &Path) -> Option<Self> {
        let state: Self = serde_json::from_slice(&fs::read(state_path(target)).ok()?).ok()?;
        let part = fs::metadata(part_path(target)).ok()?;
        (state.version == VERSION && part.len() == state.total).then_some(state)
    }

    /// Solo se reanuda si el servidor confirma que es el mismo archivo. Sin
    /// `ETag` ni `Last-Modified` no hay forma de saberlo, así que no se arriesga.
    pub fn matches(&self, info: &RemoteInfo) -> bool {
        if !info.accepts_ranges || info.size != Some(self.total) {
            return false;
        }
        match (&self.etag, &info.etag) {
            (Some(a), Some(b)) => a == b,
            _ => matches!((&self.last_modified, &info.last_modified), (Some(a), Some(b)) if a == b),
        }
    }

    pub fn save(&self, target: &Path) -> Result<()> {
        write_atomic(&state_path(target), &serde_json::to_vec(self)?)
    }
}

pub fn part_path(target: &Path) -> PathBuf {
    with_suffix(target, ".part")
}

pub fn state_path(target: &Path) -> PathBuf {
    with_suffix(target, ".part.json")
}

fn with_suffix(target: &Path, suffix: &str) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Devuelve `false` si queda algo sin borrar.
pub fn remove_partial(target: &Path) -> bool {
    let state = state_path(target);
    let unsaved = with_suffix(&state, ".tmp");
    let mut clean = true;
    for path in [part_path(target), state, unsaved] {
        if let Err(error) = fs::remove_file(&path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, "no se pudo borrar un archivo parcial");
                clean = false;
            }
        }
    }
    clean
}

/// Escribe en un temporal y renombra: un corte a mitad nunca deja un JSON roto.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = with_suffix(path, ".tmp");
    let mut file = fs::File::create(&tmp)?;
    file.write_all(bytes)?;
    file.sync_data()?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}
