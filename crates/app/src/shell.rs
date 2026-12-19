//! Abrir archivos y carpetas con el Explorador.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::Path;

use windows::core::{w, PCWSTR};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, SW_SHOWNORMAL};

fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// Igual que un doble clic: pasa por SmartScreen gracias a la marca de Internet.
pub fn open(target: impl AsRef<std::ffi::OsStr>) -> io::Result<()> {
    let target = wide(target);
    // SAFETY: `target` termina en nulo y vive durante la llamada.
    let code = unsafe {
        ShellExecuteW(
            Default::default(),
            w!("open"),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // Por contrato, hasta 32 es un error.
    if code.0 as isize > 32 {
        Ok(())
    } else {
        Err(io::Error::other("Windows no pudo abrirlo"))
    }
}

/// Abre la carpeta con el archivo seleccionado.
pub fn reveal(path: &Path) -> io::Result<()> {
    if !path.exists() {
        return open(path.parent().unwrap_or(path));
    }
    // Las comillas no pueden formar parte de un nombre de archivo en Windows.
    std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn()
        .map(drop)
}

pub fn alert(text: &str) {
    let text = wide(text);
    // SAFETY: cadenas terminadas en nulo que viven durante la llamada.
    unsafe {
        MessageBoxW(
            Default::default(),
            PCWSTR(text.as_ptr()),
            w!("Ráfaga"),
            MB_ICONERROR,
        );
    }
}
