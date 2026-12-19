use std::sync::Arc;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::App;

/// Enseña la ventana. Si se había cerrado, la crea de nuevo: en la bandeja no
/// queda ningún motor web gastando memoria.
pub fn show(handle: &AppHandle) {
    if let Some(window) = handle.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    // Crear la ventana dentro de un evento del hilo principal lo bloquearía.
    let handle = handle.clone();
    std::thread::spawn(move || {
        let data = handle.state::<Arc<App>>().paths.webview();
        let built = WebviewWindowBuilder::new(&handle, "main", WebviewUrl::default())
            .title("Ráfaga")
            .inner_size(820.0, 600.0)
            .min_inner_size(480.0, 400.0)
            .data_directory(data)
            .disable_drag_drop_handler()
            .center()
            .build();
        match built {
            Ok(window) => {
                let _ = window.set_focus();
            }
            Err(error) => tracing::error!(%error, "no se pudo abrir la ventana"),
        }
    });
}

pub fn tray(handle: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(handle, "abrir", "Abrir Ráfaga", true, None::<&str>)?;
    let quit = MenuItem::with_id(handle, "salir", "Salir", true, None::<&str>)?;
    let menu = Menu::with_items(handle, &[&open, &quit])?;
    let mut tray = TrayIconBuilder::with_id("principal")
        .tooltip("Ráfaga")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|handle, event| match event.id().as_ref() {
            "abrir" => show(handle),
            "salir" => handle.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show(tray.app_handle());
            }
        });
    if let Some(icon) = handle.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(handle)?;
    Ok(())
}
