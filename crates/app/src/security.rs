//! Cuándo se analiza cada descarga y qué se guarda de ello.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::Mutex;
use rafaga_core::{Download, Status};
use rafaga_parts::{Phase, Set};
use rafaga_scanner::{
    credentials, from_lookup, mark_of_the_web, quarantine, scan, scan_folder, Level, Lookup, Quota,
    Report, VirusTotal,
};
use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use tokio::sync::Semaphore;

use crate::prefs::Paths;
use crate::{window, App};

/// Lo que se añade a cada descarga terminada.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Analysis {
    Scanning,
    /// Enviando el archivo a VirusTotal, a petición del usuario.
    Uploading {
        report: Report,
    },
    Done {
        report: Report,
        quarantined: bool,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Scanner(#[from] rafaga_scanner::Error),
    #[error(transparent)]
    Engine(#[from] rafaga_core::Error),
    #[error(transparent)]
    Parts(#[from] rafaga_parts::Error),
    #[error("Ese archivo todavía se está analizando")]
    Busy,
    #[error("Antes hay que añadir una clave de VirusTotal en Ajustes")]
    NoKey,
    #[error("El archivo ya no está en su carpeta")]
    Missing,
}

pub struct Security {
    quota: Arc<Quota>,
    in_progress: Mutex<HashSet<u64>>,
    /// Lo mismo para los conjuntos de partes, que llevan su propia numeración.
    sets_in_progress: Mutex<HashSet<u64>>,
    /// Varios análisis a la vez solo harían esperar más a todos.
    slots: Semaphore,
}

impl Security {
    pub fn new(paths: &Paths) -> Self {
        Self {
            quota: Arc::new(Quota::free_plan(Some(paths.quota()))),
            in_progress: Mutex::default(),
            sets_in_progress: Mutex::default(),
            slots: Semaphore::new(2),
        }
    }

    fn virustotal(&self) -> Option<Arc<VirusTotal>> {
        let key = credentials::load()
            .inspect_err(|error| tracing::warn!(%error, "no se pudo leer la clave"))
            .ok()
            .flatten()?;
        VirusTotal::new(key, self.quota.clone()).ok().map(Arc::new)
    }
}

pub fn analysis(download: &Download) -> Option<Analysis> {
    serde_json::from_value(download.annotation.clone()?).ok()
}

fn annotate(app: &App, id: u64, analysis: &Analysis) {
    let saved = serde_json::to_value(analysis)
        .map_err(rafaga_core::Error::from)
        .and_then(|value| app.manager.annotate(id, Some(value)));
    if let Err(error) = saved {
        // Lo normal: la quitaron de la lista durante el análisis.
        tracing::debug!(id, %error, "análisis sin destino");
    }
}

/// Analiza toda descarga terminada que aún no tenga veredicto.
pub fn sweep(handle: &AppHandle, app: &Arc<App>) {
    for download in app.manager.list() {
        let pending = !matches!(analysis(&download), Some(Analysis::Done { .. }));
        if download.status == Status::Finished && pending {
            start(handle, app, download);
        }
    }
}

fn start(handle: &AppHandle, app: &Arc<App>, download: Download) {
    let Some(path) = download.path.clone() else {
        return;
    };
    if !app.security.in_progress.lock().insert(download.id) {
        return;
    }
    let (handle, app) = (handle.clone(), app.clone());
    tauri::async_runtime::spawn(async move {
        let id = download.id;
        annotate(&app, id, &Analysis::Scanning);
        let options = app.prefs().scan;
        if options.mark_of_the_web {
            // Solo los enlaces web tienen un origen que anotar; un envío de un amigo, no.
            let origin = url::Url::parse(&download.url)
                .ok()
                .filter(|u| matches!(u.scheme(), "http" | "https"))
                .map(|u| u.origin().ascii_serialization());
            if let Err(error) = mark_of_the_web(&path, origin.as_deref()) {
                tracing::warn!(id, %error, "no se pudo marcar como venido de Internet");
            }
        }
        let slot = app.security.slots.acquire().await;
        let client = app.security.virustotal();
        let sha256 = download.sha256.unwrap_or_default();
        let report = scan(&path, &sha256, &options, client, &app.paths.rules()).await;
        drop(slot);
        tracing::info!(id, level = ?report.level, "análisis terminado");
        let alarming = report.level == Level::Red;
        app.security.in_progress.lock().remove(&id);
        annotate(
            &app,
            id,
            &Analysis::Done {
                report,
                quarantined: false,
            },
        );
        // Puede ser la última parte que faltaba por analizar.
        app.parts.advance();
        if alarming {
            window::show(&handle);
        }
    });
}

/// Analiza lo que se ha juntado y aún no tiene veredicto.
pub fn sweep_sets(handle: &AppHandle, app: &Arc<App>) {
    for set in app.parts.list() {
        let analysis: Option<Analysis> = set
            .annotation
            .clone()
            .and_then(|a| serde_json::from_value(a).ok());
        if set.phase == Phase::Done && !matches!(analysis, Some(Analysis::Done { .. })) {
            start_set(handle, app, set);
        }
    }
}

fn start_set(handle: &AppHandle, app: &Arc<App>, set: Set) {
    let Some(path) = set.path.clone() else {
        return;
    };
    if !app.security.sets_in_progress.lock().insert(set.id) {
        return;
    }
    let (handle, app) = (handle.clone(), app.clone());
    tauri::async_runtime::spawn(async move {
        let annotate = |analysis: &Analysis| {
            let saved = serde_json::to_value(analysis)
                .map_err(|e| rafaga_core::Error::from(e).into())
                .and_then(|value| app.parts.annotate(set.id, Some(value)));
            if let Err(error) = saved {
                // Lo normal: lo quitaron de la lista durante el análisis.
                tracing::debug!(id = set.id, %error, "análisis sin destino");
            }
        };
        annotate(&Analysis::Scanning);
        let slot = app.security.slots.acquire().await;
        let report = scan_folder(&path, &app.prefs().scan, &app.paths.rules()).await;
        drop(slot);
        tracing::info!(id = set.id, level = ?report.level, "conjunto analizado");
        let alarming = report.level == Level::Red;
        app.security.sets_in_progress.lock().remove(&set.id);
        annotate(&Analysis::Done {
            report,
            quarantined: false,
        });
        if alarming {
            window::show(&handle);
        }
    });
}

pub fn rescan_set(handle: &AppHandle, app: &Arc<App>, id: u64) -> Result<(), Error> {
    let set = app.parts.get(id)?;
    if set.path.as_ref().is_none_or(|p| !p.exists()) {
        return Err(Error::Missing);
    }
    if app.security.sets_in_progress.lock().contains(&id) {
        return Err(Error::Busy);
    }
    start_set(handle, app, set);
    Ok(())
}

pub fn rescan(handle: &AppHandle, app: &Arc<App>, id: u64) -> Result<(), Error> {
    let download = app.manager.get(id).ok_or(rafaga_core::Error::NotFound)?;
    if download.path.as_ref().is_none_or(|p| !p.exists()) {
        return Err(Error::Missing);
    }
    if app.security.in_progress.lock().contains(&id) {
        return Err(Error::Busy);
    }
    start(handle, app, download);
    Ok(())
}

/// Sube el archivo a VirusTotal. La interfaz ya pidió confirmación explícita.
pub async fn upload(app: &Arc<App>, id: u64) -> Result<(), Error> {
    let (path, report) = finished(app, id)?;
    let client = app.security.virustotal().ok_or(Error::NoKey)?;
    if !app.security.in_progress.lock().insert(id) {
        return Err(Error::Busy);
    }
    annotate(
        app,
        id,
        &Analysis::Uploading {
            report: report.clone(),
        },
    );
    let result = client.upload(&path).await;
    app.security.in_progress.lock().remove(&id);
    let (report, outcome) = match result {
        Ok(stats) => {
            let sha256 = app
                .manager
                .get(id)
                .and_then(|d| d.sha256)
                .unwrap_or_default();
            (
                report.with(from_lookup(Ok(Lookup::Found(stats)), &sha256)),
                Ok(()),
            )
        }
        Err(error) => (report, Err(error.into())),
    };
    annotate(
        app,
        id,
        &Analysis::Done {
            report,
            quarantined: false,
        },
    );
    outcome
}

pub fn isolate(app: &Arc<App>, id: u64) -> Result<(), Error> {
    let (path, report) = finished(app, id)?;
    let moved = quarantine(&path, &app.paths.quarantine())?;
    app.manager.relocate(id, moved)?;
    annotate(
        app,
        id,
        &Analysis::Done {
            report,
            quarantined: true,
        },
    );
    Ok(())
}

fn finished(app: &App, id: u64) -> Result<(PathBuf, Report), Error> {
    let download = app.manager.get(id).ok_or(rafaga_core::Error::NotFound)?;
    let Some(Analysis::Done { report, .. }) = analysis(&download) else {
        return Err(Error::Busy);
    };
    let path = download.path.filter(|p| p.exists()).ok_or(Error::Missing)?;
    Ok((path, report))
}
