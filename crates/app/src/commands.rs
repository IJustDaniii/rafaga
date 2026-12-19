//! Órdenes que puede dar la interfaz.

use std::path::PathBuf;
use std::sync::Arc;

use rafaga_core::{AddRequest, Download, Status};
use rafaga_host::registry;
use rafaga_scanner::{credentials, CheckId, Level};
use serde::{Serialize, Serializer};
use tauri::ipc::Invoke;
use tauri::{AppHandle, State};

use crate::prefs::Prefs;
use crate::security::{self, Analysis};
use crate::{shell, App};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Engine(#[from] rafaga_core::Error),
    #[error(transparent)]
    Security(#[from] security::Error),
    #[error(transparent)]
    Scanner(#[from] rafaga_scanner::Error),
    #[error(transparent)]
    Prefs(#[from] crate::prefs::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("El archivo ya no está en su carpeta")]
    Missing,
    #[error("Espera a que termine el análisis")]
    StillScanning,
    #[error("Bloqueado: el análisis encontró una amenaza")]
    Blocked,
    #[error("La carpeta elegida no es válida")]
    BadFolder,
}

impl Serialize for Error {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

type Reply<T = ()> = Result<T, Error>;
type AppState<'a> = State<'a, Arc<App>>;

pub fn handler() -> impl Fn(Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        list,
        add,
        pause,
        resume,
        remove,
        clear_finished,
        open_file,
        open_folder,
        open_report,
        open_rules,
        rescan,
        upload,
        isolate,
        prefs,
        set_prefs,
        has_key,
        set_key,
        browsers,
        connect_browsers
    ]
}

#[tauri::command]
fn list(app: AppState) -> Vec<Download> {
    app.manager.list()
}

#[tauri::command]
fn add(app: AppState, url: String, dir: Option<PathBuf>) -> Reply<Download> {
    if dir.as_ref().is_some_and(|d| !d.is_absolute()) {
        return Err(Error::BadFolder);
    }
    Ok(app.manager.add(AddRequest {
        url,
        dir,
        ..Default::default()
    })?)
}

#[tauri::command]
fn pause(app: AppState, id: u64) -> Reply {
    Ok(app.manager.pause(id)?)
}

#[tauri::command]
fn resume(app: AppState, id: u64) -> Reply {
    Ok(app.manager.resume(id)?)
}

#[tauri::command]
fn remove(app: AppState, id: u64) -> Reply {
    Ok(app.manager.remove(id)?)
}

#[tauri::command]
fn clear_finished(app: AppState) {
    app.manager.clear_finished();
}

/// Abre el archivo como lo haría un doble clic, salvo que el análisis siga en
/// marcha o haya encontrado algo.
#[tauri::command]
fn open_file(app: AppState, id: u64) -> Reply {
    let download = app.manager.get(id).ok_or(rafaga_core::Error::NotFound)?;
    if download.status != Status::Finished {
        return Err(Error::Missing);
    }
    match security::analysis(&download) {
        Some(Analysis::Done {
            report,
            quarantined,
        }) => {
            if quarantined || report.level == Level::Red {
                return Err(Error::Blocked);
            }
        }
        _ => return Err(Error::StillScanning),
    }
    let path = download.path.filter(|p| p.exists()).ok_or(Error::Missing)?;
    Ok(shell::open(path)?)
}

#[tauri::command]
fn open_folder(app: AppState, id: u64) -> Reply {
    let download = app.manager.get(id).ok_or(rafaga_core::Error::NotFound)?;
    Ok(shell::reveal(&download.path.ok_or(Error::Missing)?)?)
}

/// Abre el informe de VirusTotal. La dirección sale del informe guardado, no
/// de la interfaz.
#[tauri::command]
fn open_report(app: AppState, id: u64) -> Reply {
    let download = app.manager.get(id).ok_or(rafaga_core::Error::NotFound)?;
    let Some(Analysis::Done { report, .. }) = security::analysis(&download) else {
        return Err(Error::StillScanning);
    };
    let checks = report.checks.into_iter();
    let link = checks
        .filter(|c| c.id == CheckId::VirusTotal)
        .find_map(|c| c.link);
    Ok(shell::open(link.ok_or(Error::Missing)?)?)
}

#[tauri::command]
fn open_rules(app: AppState) -> Reply {
    let rules = app.paths.rules();
    std::fs::create_dir_all(&rules)?;
    Ok(shell::open(rules)?)
}

#[tauri::command]
fn rescan(handle: AppHandle, app: AppState, id: u64) -> Reply {
    Ok(security::rescan(&handle, app.inner(), id)?)
}

#[tauri::command]
async fn upload(app: AppState<'_>, id: u64) -> Reply {
    Ok(security::upload(app.inner(), id).await?)
}

#[tauri::command(async)]
fn isolate(app: AppState, id: u64) -> Reply {
    Ok(security::isolate(app.inner(), id)?)
}

#[tauri::command]
fn prefs(app: AppState) -> Prefs {
    app.prefs()
}

#[tauri::command]
fn set_prefs(app: AppState, prefs: Prefs) -> Reply<Prefs> {
    let folders = std::iter::once(&prefs.downloads.download_dir)
        .chain(prefs.downloads.folders_by_type.values());
    if folders.into_iter().any(|d| !d.is_absolute()) {
        return Err(Error::BadFolder);
    }
    app.set_prefs(prefs)?;
    Ok(app.prefs())
}

#[tauri::command]
fn has_key() -> Reply<bool> {
    Ok(credentials::load()?.is_some())
}

#[tauri::command]
fn set_key(key: String) -> Reply {
    Ok(credentials::store(&key)?)
}

#[tauri::command]
fn browsers(app: AppState) -> Vec<&'static str> {
    registry::registered(&app.paths.native_host())
}

#[tauri::command]
fn connect_browsers(app: AppState) -> Reply<Vec<&'static str>> {
    Ok(registry::register(&app.paths.native_host())?)
}
