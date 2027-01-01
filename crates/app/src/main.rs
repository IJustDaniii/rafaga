#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod enviar;
mod extension;
mod partes;
mod pipe;
mod prefs;
mod security;
mod shell;
mod update;
mod window;

use std::path::PathBuf;
use std::sync::Arc;

use rafaga_core::{EngineConfig, Event, Manager};
use tauri::{Emitter, Manager as _, RunEvent};
use tokio::sync::broadcast::error::RecvError;

use crate::prefs::{Paths, Prefs};
use crate::security::Security;

/// Estado compartido por las órdenes de la interfaz, el canal del navegador y la bandeja.
pub struct App {
    pub manager: Manager,
    pub security: Security,
    pub paths: Paths,
    pub share: Arc<rafaga_share::Share>,
    pub parts: rafaga_parts::Sets,
    /// Resultado de la última búsqueda de versiones.
    pub update: parking_lot::Mutex<Option<update::UpdateInfo>>,
    prefs: parking_lot::Mutex<Prefs>,
}

impl App {
    pub fn prefs(&self) -> Prefs {
        self.prefs.lock().clone()
    }

    pub fn set_prefs(&self, mut prefs: Prefs) -> Result<(), prefs::Error> {
        self.manager.set_settings(prefs.downloads);
        // El motor ajusta los valores fuera de rango; se guarda lo que usa de verdad.
        prefs.downloads = self.manager.settings();
        prefs.save(&self.paths.settings())?;
        *self.prefs.lock() = prefs;
        Ok(())
    }
}

fn main() {
    let filter = tracing_subscriber::EnvFilter::try_from_env("RAFAGA_LOG")
        .unwrap_or_else(|_| "warn,rafaga=info,rafaga_core=info,rafaga_scanner=info".into());
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let background = std::env::args().any(|a| a == rafaga_host::BACKGROUND_FLAG);
    let built = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if !args.iter().any(|a| a == rafaga_host::BACKGROUND_FLAG) {
                window::show(app);
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(commands::handler())
        .setup(move |handle| {
            setup(handle.handle())?;
            if !background {
                window::show(handle.handle());
            }
            Ok(())
        })
        .build(tauri::generate_context!());
    let app = match built {
        Ok(app) => app,
        Err(error) => {
            tracing::error!(%error, "no se pudo iniciar");
            shell::alert(&format!("Ráfaga no se pudo iniciar.\n\n{error}"));
            return;
        }
    };
    app.run(|handle, event| {
        if let RunEvent::ExitRequested {
            code: None, api, ..
        } = &event
        {
            // Se cerró la ventana: sus recursos se liberan y el motor sigue
            // en la bandeja, si así está configurado.
            if handle.state::<Arc<App>>().prefs().run_in_background {
                api.prevent_exit();
                return;
            }
        }
        if let RunEvent::Exit = event {
            let app = handle.state::<Arc<App>>().inner().clone();
            tauri::async_runtime::block_on(async move {
                app.share.shutdown().await;
                app.parts.shutdown().await;
                app.manager.shutdown().await;
            });
        }
    });
}

fn setup(handle: &tauri::AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let paths = Paths::resolve(handle.path().local_data_dir()?)?;
    let default_dir = handle
        .path()
        .download_dir()
        .unwrap_or_else(|_| PathBuf::from("."));
    let prefs = Prefs::load(&paths.settings(), default_dir);
    let runtime = tauri::async_runtime::handle();
    let (manager, parts) = {
        // El motor lanza tareas de tokio al crearse.
        let _guard = runtime.inner().enter();
        let manager = Manager::new(
            prefs.downloads.clone(),
            EngineConfig::default(),
            Some(paths.downloads()),
        )?;
        let parts = partes::create(&paths, &manager);
        (manager, parts)
    };
    let events = manager.subscribe();
    let share = enviar::create(&paths, &manager);
    let app = Arc::new(App {
        manager,
        security: Security::new(&paths),
        share,
        parts,
        update: parking_lot::Mutex::new(None),
        paths,
        prefs: parking_lot::Mutex::new(prefs),
    });
    handle.manage(app.clone());
    window::tray(handle)?;
    tauri::async_runtime::spawn(relay(handle.clone(), app.clone(), events));
    tauri::async_runtime::spawn(enviar::relay(handle.clone(), app.clone()));
    tauri::async_runtime::spawn(partes::relay(handle.clone(), app.clone()));
    tauri::async_runtime::spawn(update::watch(handle.clone(), app.clone()));
    tauri::async_runtime::spawn(pipe::listen(handle.clone(), app));
    Ok(())
}

/// Lleva los eventos del motor a la ventana y analiza lo que termina.
async fn relay(
    handle: tauri::AppHandle,
    app: Arc<App>,
    mut events: tokio::sync::broadcast::Receiver<Event>,
) {
    security::sweep(&handle, &app);
    loop {
        let sent = match events.recv().await {
            Ok(Event::Changed(download)) => handle.emit("descarga", download),
            Ok(Event::Finished(download)) => {
                let sent = handle.emit("descarga", download);
                security::sweep(&handle, &app);
                sent
            }
            Ok(Event::Removed(id)) => {
                app.parts.advance();
                handle.emit("quitada", id)
            }
            Err(RecvError::Lagged(_)) => {
                // Se perdieron eventos: la ventana vuelve a pedir la lista entera.
                security::sweep(&handle, &app);
                handle.emit("recargar", ())
            }
            Err(RecvError::Closed) => return,
        };
        if let Err(error) = sent {
            tracing::debug!(%error, "evento no entregado");
        }
    }
}
