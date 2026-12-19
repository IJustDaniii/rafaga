//! Alta del puente en los navegadores basados en Chromium (solo para el
//! usuario actual, sin permisos de administrador).

use std::io;
use std::path::{Path, PathBuf};

use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

use crate::{EXTENSION_ID, HOST_NAME};

/// Navegador, su clave de registro y si se da de alta aunque no se detecte.
///
/// Helium, Arc, Thorium y otros derivados leen la clave de Chromium o la de Chrome.
const BROWSERS: [(&str, &str, bool); 6] = [
    ("Chrome", r"Software\Google\Chrome", true),
    ("Edge", r"Software\Microsoft\Edge", true),
    ("Chromium y Helium", r"Software\Chromium", true),
    ("Brave", r"Software\BraveSoftware\Brave-Browser", false),
    ("Vivaldi", r"Software\Vivaldi", false),
    ("Opera", r"Software\Opera Software", false),
];

fn host_key(browser: &str) -> String {
    format!(r"{browser}\NativeMessagingHosts\{HOST_NAME}")
}

fn manifest_path(host: &Path) -> PathBuf {
    host.with_file_name(format!("{HOST_NAME}.json"))
}

pub fn manifest(host: &Path) -> String {
    let value = serde_json::json!({
        "name": HOST_NAME,
        "description": "Envía descargas del navegador a Ráfaga",
        "path": host,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    });
    format!("{value:#}\n")
}

/// Registra `host` y devuelve los navegadores configurados.
pub fn register(host: &Path) -> io::Result<Vec<&'static str>> {
    if !host.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no se encontró rafaga-host.exe",
        ));
    }
    let manifest_path = manifest_path(host);
    std::fs::write(&manifest_path, manifest(host))?;
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let mut done = Vec::new();
    for (name, key, always) in BROWSERS {
        if always || user.open_subkey(key).is_ok() {
            let (entry, _) = user.create_subkey(host_key(key))?;
            entry.set_value("", &manifest_path.as_os_str())?;
            done.push(name);
        }
    }
    Ok(done)
}

/// Si la clave de ese navegador apunta a `manifest`, y no a otra copia de Ráfaga.
fn points_to(user: &RegKey, browser: &str, manifest: &Path) -> bool {
    user.open_subkey(host_key(browser))
        .and_then(|key| key.get_value::<String, _>(""))
        .is_ok_and(|path| Path::new(&path) == manifest)
}

/// Navegadores que apuntan ahora mismo a este `host`.
pub fn registered(host: &Path) -> Vec<&'static str> {
    let expected = manifest_path(host);
    let user = RegKey::predef(HKEY_CURRENT_USER);
    BROWSERS
        .iter()
        .filter(|(_, key, _)| expected.is_file() && points_to(&user, key, &expected))
        .map(|(name, ..)| *name)
        .collect()
}

/// Quita solo lo que apunta a este `host`: puede haber otra copia instalada.
pub fn unregister(host: &Path) -> io::Result<()> {
    let manifest = manifest_path(host);
    let user = RegKey::predef(HKEY_CURRENT_USER);
    for (_, key, _) in BROWSERS {
        if points_to(&user, key, &manifest) {
            ignore_missing(user.delete_subkey(host_key(key)))?;
        }
    }
    ignore_missing(std::fs::remove_file(manifest))
}

fn ignore_missing(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_extension_is_allowed() {
        let text = manifest(Path::new(r"C:\Ráfaga\rafaga-host.exe"));
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let origins = value["allowed_origins"].as_array().unwrap();
        assert_eq!(origins.len(), 1);
        assert_eq!(origins[0], format!("chrome-extension://{EXTENSION_ID}/"));
    }
}
