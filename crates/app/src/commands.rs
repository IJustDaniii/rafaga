//! Órdenes que puede dar la interfaz.

use std::path::PathBuf;
use std::sync::Arc;

use rafaga_core::{AddRequest, Download, Found, Status};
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
    #[error(transparent)]
    Parts(#[from] rafaga_parts::Error),
    #[error(transparent)]
    Share(#[from] rafaga_share::Error),
    #[error(transparent)]
    Update(#[from] crate::update::Error),
    #[error(transparent)]
    Extension(#[from] crate::extension::Error),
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
        connect_browsers,
        version,
        update_status,
        check_update,
        open_update,
        extension_status,
        extension_update,
        has_github_token,
        set_github_token,
        share_state,
        share_set_name,
        share_invite,
        share_join,
        share_remove,
        share_send,
        share_answer,
        share_cancel,
        share_clear,
        parts_state,
        parts_inspect,
        parts_local,
        parts_title,
        parts_create,
        parts_add,
        parts_set_password,
        parts_pause,
        parts_resume,
        parts_retry,
        parts_redownload,
        parts_remove,
        parts_delete,
        parts_rescan,
        parts_open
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

#[tauri::command]
fn version() -> &'static str {
    crate::update::CURRENT
}

/// Lo último que se sabe de las versiones, sin consultar la red.
#[tauri::command]
fn update_status(app: AppState) -> Option<crate::update::UpdateInfo> {
    app.update.lock().clone()
}

#[tauri::command]
async fn check_update(handle: AppHandle, app: AppState<'_>) -> Reply<crate::update::UpdateInfo> {
    Ok(crate::update::refresh(&handle, app.inner()).await?)
}

/// Abre la página de la versión nueva; la dirección sale de la última búsqueda.
#[tauri::command]
fn open_update(app: AppState) -> Reply {
    let url = app.update.lock().as_ref().map(|u| u.url.clone());
    Ok(shell::open(url.ok_or(Error::Missing)?)?)
}

/// Dónde tienen los navegadores la extensión y si está al día.
#[tauri::command]
async fn extension_status() -> Reply<crate::extension::Status> {
    Ok(crate::extension::status().await?)
}

/// Pone al día la extensión en las carpetas que anotan los navegadores.
#[tauri::command]
async fn extension_update() -> Reply<crate::extension::Status> {
    Ok(crate::extension::update().await?)
}

#[tauri::command]
fn has_github_token() -> Reply<bool> {
    Ok(crate::update::token()?.is_some())
}

#[tauri::command]
fn set_github_token(token: String) -> Reply {
    Ok(crate::update::store_token(&token)?)
}

#[tauri::command]
fn share_state(app: AppState) -> rafaga_share::Snapshot {
    app.share.snapshot()
}

#[tauri::command]
fn share_set_name(app: AppState, name: String) {
    app.share.set_name(&name);
}

#[tauri::command]
async fn share_invite(app: AppState<'_>) -> Reply<String> {
    Ok(app.share.create_invite().await?)
}

#[tauri::command]
async fn share_join(app: AppState<'_>, code: String) -> Reply<rafaga_share::ContactView> {
    Ok(app.share.join(&code).await?)
}

#[tauri::command]
async fn share_remove(app: AppState<'_>, id: String) -> Reply {
    Ok(app.share.remove_contact(&id).await?)
}

#[tauri::command]
async fn share_send(app: AppState<'_>, peer: String, path: PathBuf) -> Reply<String> {
    if !path.is_absolute() {
        return Err(Error::BadFolder);
    }
    Ok(app.share.send(&peer, path).await?)
}

#[tauri::command]
async fn share_answer(app: AppState<'_>, id: String, accept: bool) -> Reply {
    Ok(app.share.answer(&id, accept).await?)
}

#[tauri::command]
async fn share_cancel(app: AppState<'_>, id: String) -> Reply {
    Ok(app.share.cancel(&id).await?)
}

#[tauri::command]
async fn share_clear(app: AppState<'_>) -> Reply {
    Ok(app.share.clear_finished().await?)
}

#[tauri::command]
fn parts_state(app: AppState) -> Vec<rafaga_parts::Set> {
    app.parts.list()
}

/// Qué archivos hay detrás de un enlace: uno, o varios si es una carpeta de Mega.
#[tauri::command]
async fn parts_inspect(app: AppState<'_>, url: String) -> Reply<Vec<Found>> {
    Ok(app.manager.inspect(&url).await?)
}

/// Los archivos elegidos y las demás partes que haya en su carpeta.
#[tauri::command(async)]
fn parts_local(paths: Vec<PathBuf>) -> Reply<Vec<rafaga_parts::LocalFile>> {
    Ok(rafaga_parts::find_local(&paths)?)
}

/// Nombre propuesto para el conjunto. Falla si se ve que falta una parte.
#[tauri::command]
fn parts_title(names: Vec<String>) -> Reply<String> {
    rafaga_parts::plan(&names)?;
    Ok(rafaga_parts::title(&names))
}

#[tauri::command]
async fn parts_create(
    app: AppState<'_>,
    links: Vec<Found>,
    files: Vec<PathBuf>,
    name: String,
    dir: Option<PathBuf>,
    password: Option<String>,
) -> Reply<rafaga_parts::Set> {
    if dir.as_ref().is_some_and(|d| !d.is_absolute()) {
        return Err(Error::BadFolder);
    }
    Ok(app.parts.create(rafaga_parts::NewSet {
        links,
        files,
        name,
        dir,
        password,
    })?)
}

#[tauri::command]
fn parts_add(app: AppState, id: u64, links: Vec<Found>, files: Vec<PathBuf>) -> Reply {
    Ok(app.parts.add_parts(id, links, &files)?)
}

#[tauri::command]
fn parts_set_password(app: AppState, id: u64, password: String) -> Reply {
    Ok(app.parts.set_password(id, &password)?)
}

#[tauri::command]
fn parts_pause(app: AppState, id: u64) -> Reply {
    Ok(app.parts.pause(id)?)
}

#[tauri::command]
fn parts_resume(app: AppState, id: u64) -> Reply {
    Ok(app.parts.resume(id)?)
}

#[tauri::command]
fn parts_retry(app: AppState, id: u64) -> Reply {
    Ok(app.parts.retry(id)?)
}

/// Borra una parte que llegó mal y la descarga otra vez. La interfaz ya pidió
/// confirmación.
#[tauri::command(async)]
fn parts_redownload(app: AppState, id: u64, part: u64) -> Reply {
    Ok(app.parts.redownload(id, part)?)
}

#[tauri::command]
fn parts_remove(app: AppState, id: u64) -> Reply {
    Ok(app.parts.remove(id)?)
}

/// Borra las partes de un conjunto ya juntado. La interfaz ya pidió confirmación.
#[tauri::command(async)]
fn parts_delete(app: AppState, id: u64) -> Reply {
    Ok(app.parts.delete_parts(id)?)
}

#[tauri::command]
fn parts_rescan(handle: AppHandle, app: AppState, id: u64) -> Reply {
    Ok(security::rescan_set(&handle, app.inner(), id)?)
}

/// Abre la carpeta con lo juntado o, si aún no está, la de las partes.
#[tauri::command]
fn parts_open(app: AppState, id: u64) -> Reply {
    let set = app.parts.get(id)?;
    // Sin nada descargado no hay carpeta de partes: vale la de las del usuario.
    let own = set.parts.iter().find_map(|p| p.path.as_deref()?.parent());
    let path = match (&set.path, own) {
        (Some(path), _) => path.as_path(),
        (None, Some(own)) if !set.parts_dir.exists() => own,
        _ => &set.parts_dir,
    };
    if !path.exists() {
        return Err(Error::Missing);
    }
    if path.is_dir() {
        shell::open(path)?;
    } else {
        shell::reveal(path)?;
    }
    Ok(())
}
