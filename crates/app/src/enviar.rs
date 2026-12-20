//! Une el envío entre amigos con el resto de la aplicación.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rafaga_core::{Category, Manager};
use rafaga_share::{Config, Event, Fault, Host, Network, Received, Share};
use tauri::{AppHandle, Emitter};
use tokio::sync::broadcast::error::RecvError;

use crate::prefs::Paths;
use crate::{window, App};

/// Lo que el envío necesita de Ráfaga: dónde guardar y a quién entregar lo recibido.
struct AppHost {
    manager: Manager,
}

impl Host for AppHost {
    fn download_dir(&self, file_name: &str) -> PathBuf {
        let settings = self.manager.settings();
        Category::of(file_name)
            .and_then(|c| settings.folders_by_type.get(&c).cloned())
            .unwrap_or(settings.download_dir)
    }

    fn free_space(&self, dir: &Path) -> u64 {
        rafaga_share::free_space(dir)
    }

    /// Entra en la lista de descargas y se analiza igual que cualquiera:
    /// venir de un amigo no da el visto bueno.
    fn received(&self, file: Received) {
        self.manager
            .adopt(file.path, file.size, file.sha256, &file.from);
    }
}

pub fn create(paths: &Paths, manager: &Manager) -> Arc<Share> {
    let local = std::env::var_os("RAFAGA_ENVIO_LOCAL").is_some();
    let config = Config {
        data_file: paths.share(),
        copy: std::env::var("RAFAGA_CANAL").unwrap_or_default(),
        secret: None,
        network: if local {
            Network::Local
        } else {
            Network::Internet
        },
        fault: Fault::None,
    };
    let host = Arc::new(AppHost {
        manager: manager.clone(),
    });
    Arc::new(Share::new(config, host, manager.limiter()))
}

/// Lleva los eventos del envío a la ventana. Una oferta nueva la abre para que se vea.
pub async fn relay(handle: AppHandle, app: Arc<App>) {
    let mut events = app.share.subscribe();
    if let Err(error) = app.share.autostart().await {
        tracing::warn!(%error, "no se pudo iniciar el envío entre amigos");
    }
    loop {
        let sent = match events.recv().await {
            Ok(Event::Transfer(transfer)) => handle.emit("envio", transfer),
            Ok(Event::Incoming(transfer)) => {
                window::show(&handle);
                handle.emit("envio", transfer)
            }
            Ok(Event::Removed(id)) => handle.emit("envio-quitado", id),
            Ok(Event::Contacts) => handle.emit("envio-contactos", ()),
            Err(RecvError::Lagged(_)) => handle.emit("envio-contactos", ()),
            Err(RecvError::Closed) => return,
        };
        if let Err(error) = sent {
            tracing::debug!(%error, "evento de envío no entregado");
        }
    }
}
