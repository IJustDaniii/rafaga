//! Une la descarga por partes con el resto de la aplicación.

use std::path::Path;
use std::sync::Arc;

use rafaga_core::{Download, Manager};
use rafaga_parts::{Event, Host, Phase, Sets, Verdict};
use rafaga_scanner::Level;
use tauri::{AppHandle, Emitter};
use tokio::sync::broadcast::error::RecvError;

use crate::prefs::Paths;
use crate::security::{self, Analysis};
use crate::App;

struct AppHost;

impl Host for AppHost {
    fn verdict(&self, download: &Download) -> Verdict {
        match security::analysis(download) {
            Some(Analysis::Done {
                report,
                quarantined,
            }) if quarantined || report.level == Level::Red => Verdict::Danger,
            Some(Analysis::Done { .. }) => Verdict::Clear,
            _ => Verdict::Pending,
        }
    }

    fn free_space(&self, dir: &Path) -> u64 {
        rafaga_share::free_space(dir)
    }
}

/// Hay que llamarlo dentro del runtime.
pub fn create(paths: &Paths, manager: &Manager) -> Sets {
    Sets::new(paths.parts(), manager.clone(), Arc::new(AppHost))
}

/// Lleva los cambios a la ventana y analiza lo que se acaba de juntar.
pub async fn relay(handle: AppHandle, app: Arc<App>) {
    let mut events = app.parts.subscribe();
    security::sweep_sets(&handle, &app);
    app.parts.advance();
    loop {
        let sent = match events.recv().await {
            Ok(Event::Changed(set)) => {
                let done = set.phase == Phase::Done && set.annotation.is_none();
                let sent = handle.emit("conjunto", set);
                if done {
                    security::sweep_sets(&handle, &app);
                }
                sent
            }
            Ok(Event::Removed(id)) => handle.emit("conjunto-quitado", id),
            Err(RecvError::Lagged(_)) => {
                security::sweep_sets(&handle, &app);
                handle.emit("recargar", ())
            }
            Err(RecvError::Closed) => return,
        };
        if let Err(error) = sent {
            tracing::debug!(%error, "evento de partes no entregado");
        }
    }
}
