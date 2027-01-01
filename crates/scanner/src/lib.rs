//! Análisis de seguridad de un archivo ya descargado.
//!
//! Cada comprobación devuelve un [`Check`]; [`Report::from_checks`] los combina
//! en un veredicto. Nada de este crate ejecuta, borra ni sube un archivo por
//! su cuenta.

mod archive;
pub mod credentials;
pub mod defender;
mod error;
mod filetype;
mod folder;
mod motw;
mod quarantine;
mod report;
mod signature;
mod virustotal;
mod yara;

use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub use error::{Error, Result};
pub use folder::scan_folder;
pub use motw::mark_of_the_web;
pub use quarantine::quarantine;
pub use report::{from_lookup, Check, CheckId, Level, Outcome, Report};
pub use virustotal::{FileReport, Lookup, Quota, VirusTotal};

/// Código con el que Windows bloquea la lectura de un archivo infectado.
const ERROR_VIRUS_INFECTED: i32 = 225;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ScanOptions {
    pub defender: bool,
    pub virustotal: bool,
    pub file_type: bool,
    pub archives: bool,
    pub signature: bool,
    pub yara: bool,
    pub mark_of_the_web: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            defender: true,
            virustotal: true,
            file_type: true,
            archives: true,
            signature: true,
            yara: true,
            mark_of_the_web: true,
        }
    }
}

/// Ejecuta las comprobaciones activadas y las combina.
///
/// `virustotal` es `None` si no hay clave configurada.
pub async fn scan(
    path: &Path,
    sha256: &str,
    options: &ScanOptions,
    virustotal: Option<Arc<VirusTotal>>,
    rules: &Path,
) -> Report {
    let defender = async {
        if options.defender {
            let size = std::fs::metadata(path).map_or(0, |m| m.len());
            Some(defender::scan(path, size).await)
        } else {
            None
        }
    };
    let online = async {
        if !options.virustotal {
            return None;
        }
        Some(match virustotal {
            Some(client) => from_lookup(client.lookup(sha256).await, sha256),
            None => Check::skipped(
                CheckId::VirusTotal,
                "Sin clave: añádela en Ajustes para consultar unos 70 antivirus",
            ),
        })
    };
    let local = {
        let (path, rules, options) = (path.to_owned(), rules.to_owned(), options.clone());
        tokio::task::spawn_blocking(move || local_checks(&path, &rules, &options))
    };
    let (defender, online, local) = tokio::join!(defender, online, local);
    let local = local.unwrap_or_else(|error| {
        tracing::error!(%error, "el análisis local se interrumpió");
        vec![Check::warning(
            CheckId::FileType,
            "El análisis local se interrumpió por un error",
        )]
    });
    Report::from_checks(defender.into_iter().chain(online).chain(local).collect())
}

fn local_checks(path: &Path, rules: &Path, options: &ScanOptions) -> Vec<Check> {
    use std::io::Read;
    // Si el antivirus ya bloquea la lectura, el resto no podría abrirlo.
    let readable = std::fs::File::open(path).and_then(|mut f| f.read(&mut [0; 16]));
    if let Err(error) = readable {
        let id = CheckId::FileType;
        return vec![if error.raw_os_error() == Some(ERROR_VIRUS_INFECTED) {
            Check::danger(id, "Windows bloquea este archivo por contener malware")
        } else {
            Check::warning(id, format!("No se pudo leer el archivo: {error}"))
        }];
    }
    let mut checks = Vec::new();
    if options.file_type {
        checks.push(filetype::check(path));
    }
    if options.archives {
        checks.extend(archive::check(path));
    }
    if options.signature {
        checks.extend(signature::check(path));
    }
    if options.yara {
        checks.push(yara::Ruleset::load(rules).check(path));
    }
    checks
}

/// Extensión en minúsculas y sin punto.
fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, e)| e.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}
