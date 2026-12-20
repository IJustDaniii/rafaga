//! Localiza la extensión que el navegador tiene cargada y la mantiene al día.
//!
//! Los navegadores basados en Chromium anotan en sus preferencias la carpeta de cada
//! extensión «sin empaquetar». Ráfaga lee esas anotaciones, compara la versión de esa
//! carpeta con la que lleva dentro y, si es más antigua, la sustituye a petición del
//! usuario. El navegador recarga la extensión nueva él solo (lo hace `background.js`).

use std::fs;
use std::path::{Path, PathBuf};

use rafaga_host::EXTENSION_ID;
use serde::Serialize;

use crate::update::version_of;

/// Archivos de la extensión que lleva la propia aplicación. El manifiesto va el último:
/// el navegador solo ve una versión nueva cuando ya están todos los demás.
const FILES: &[(&str, &[u8])] = &[
    (
        "background.js",
        include_bytes!("../../../extension/background.js"),
    ),
    (
        "settings.js",
        include_bytes!("../../../extension/settings.js"),
    ),
    (
        "popup.html",
        include_bytes!("../../../extension/popup.html"),
    ),
    ("popup.css", include_bytes!("../../../extension/popup.css")),
    ("popup.js", include_bytes!("../../../extension/popup.js")),
    (
        "icons/16.png",
        include_bytes!("../../../extension/icons/16.png"),
    ),
    (
        "icons/32.png",
        include_bytes!("../../../extension/icons/32.png"),
    ),
    (
        "icons/48.png",
        include_bytes!("../../../extension/icons/48.png"),
    ),
    (
        "icons/128.png",
        include_bytes!("../../../extension/icons/128.png"),
    ),
    (
        "manifest.json",
        include_bytes!("../../../extension/manifest.json"),
    ),
];

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("No se pudo escribir la extensión en {path}: {reason}")]
    Write { path: String, reason: String },
    #[error("No se pudo buscar la extensión: {0}")]
    Task(String),
}

/// Una carpeta donde algún navegador tiene la extensión cargada.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    pub path: PathBuf,
    pub browsers: Vec<String>,
    /// Versión de su `manifest.json`; `None` si no se pudo leer.
    pub version: Option<String>,
    pub outdated: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// Versión de la extensión que lleva esta aplicación.
    pub bundled: String,
    pub folders: Vec<Folder>,
}

/// Versión de la extensión incluida en la aplicación.
pub fn bundled_version() -> String {
    FILES
        .iter()
        .find(|(name, _)| *name == "manifest.json")
        .and_then(|(_, bytes)| manifest_version(bytes))
        .unwrap_or_default()
}

fn manifest_version(bytes: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    Some(value.get("version")?.as_str()?.to_owned())
}

/// Dónde guardan los navegadores sus perfiles: (navegador, carpeta de datos).
fn browser_roots() -> Vec<(String, PathBuf)> {
    let mut roots = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        // `Google\Chrome\User Data`, `imput\Helium\User Data`… o `Empresa\User Data`.
        for first in subdirs(&local) {
            let name = file_name(&first);
            if first.join("User Data").is_dir() {
                roots.push((name.clone(), first.join("User Data")));
            }
            for second in subdirs(&first) {
                if second.join("User Data").is_dir() {
                    roots.push((file_name(&second), second.join("User Data")));
                }
            }
        }
    }
    if let Some(roaming) = std::env::var_os("APPDATA").map(PathBuf::from) {
        // Opera guarda el perfil directamente en `Opera Software\Opera Stable`.
        for profile in subdirs(&roaming.join("Opera Software")) {
            roots.push((file_name(&profile), profile));
        }
    }
    roots
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect()
        })
        .unwrap_or_default()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Carpeta anotada para la extensión en las preferencias de un perfil.
fn registered_folder(profile: &Path) -> Option<PathBuf> {
    // Chrome la anota en `Secure Preferences`; algunos derivados, en `Preferences`.
    ["Secure Preferences", "Preferences"]
        .iter()
        .find_map(|name| {
            let text = fs::read_to_string(profile.join(name)).ok()?;
            let value: serde_json::Value = serde_json::from_str(&text).ok()?;
            let path = value
                .pointer("/extensions/settings")?
                .get(EXTENSION_ID)?
                .get("path")?
                .as_str()?;
            let path = PathBuf::from(path);
            // Las rutas relativas son de extensiones de la tienda, que no se tocan.
            (path.is_absolute() && path.join("manifest.json").is_file()).then_some(path)
        })
}

/// Busca la extensión en los perfiles de `roots`.
fn scan(roots: &[(String, PathBuf)]) -> Vec<Folder> {
    let bundled = version_of(&bundled_version());
    let mut folders: Vec<Folder> = Vec::new();
    for (browser, root) in roots {
        let mut profiles = subdirs(root);
        profiles.push(root.clone());
        for profile in profiles {
            let Some(path) = registered_folder(&profile) else {
                continue;
            };
            if let Some(known) = folders.iter_mut().find(|f| same_folder(&f.path, &path)) {
                if !known.browsers.contains(browser) {
                    known.browsers.push(browser.clone());
                }
                continue;
            }
            let version = fs::read(path.join("manifest.json"))
                .ok()
                .and_then(|bytes| manifest_version(&bytes));
            let outdated = match (version.as_deref().and_then(version_of), bundled) {
                (Some(installed), Some(bundled)) => installed < bundled,
                _ => true,
            };
            folders.push(Folder {
                path,
                browsers: vec![browser.clone()],
                version,
                outdated,
            });
        }
    }
    folders
}

fn same_folder(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

fn status_of(roots: &[(String, PathBuf)]) -> Status {
    Status {
        bundled: bundled_version(),
        folders: scan(roots),
    }
}

/// Copia los archivos de la extensión en `dir`, cada uno de golpe y con el manifiesto al final.
fn write_files(dir: &Path) -> Result<(), Error> {
    let fail = |path: &Path, error: std::io::Error| Error::Write {
        path: path.display().to_string(),
        reason: error.to_string(),
    };
    for (name, bytes) in FILES {
        let target = dir.join(name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| fail(parent, e))?;
        }
        // Se escribe aparte y se renombra: el navegador nunca ve un archivo a medias.
        let temp = target.with_extension("nuevo");
        fs::write(&temp, bytes).map_err(|e| fail(&temp, e))?;
        fs::rename(&temp, &target).map_err(|e| fail(&target, e))?;
    }
    Ok(())
}

fn update_in(roots: &[(String, PathBuf)]) -> Result<Status, Error> {
    // La carpeta sale siempre de lo que anotan los navegadores, nunca de la interfaz.
    for folder in scan(roots).iter().filter(|f| f.outdated) {
        write_files(&folder.path)?;
    }
    Ok(status_of(roots))
}

pub async fn status() -> Result<Status, Error> {
    tauri::async_runtime::spawn_blocking(|| status_of(&browser_roots()))
        .await
        .map_err(|e| Error::Task(e.to_string()))
}

/// Pone al día todas las carpetas desactualizadas y devuelve el estado nuevo.
pub async fn update() -> Result<Status, Error> {
    tauri::async_runtime::spawn_blocking(|| update_in(&browser_roots()))
        .await
        .map_err(|e| Error::Task(e.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un navegador de mentira con un perfil que apunta a `folder`.
    fn fake_browser(root: &Path, profile: &str, folder: &Path) -> (String, PathBuf) {
        let dir = root.join("User Data");
        fs::create_dir_all(dir.join(profile)).unwrap();
        let prefs = serde_json::json!({
            "extensions": { "settings": { EXTENSION_ID: { "path": folder, "location": 4 } } }
        });
        fs::write(
            dir.join(profile).join("Secure Preferences"),
            prefs.to_string(),
        )
        .unwrap();
        ("Prueba".into(), dir)
    }

    fn old_extension(folder: &Path, version: &str) {
        fs::create_dir_all(folder).unwrap();
        fs::write(
            folder.join("manifest.json"),
            format!(r#"{{"version":"{version}"}}"#),
        )
        .unwrap();
        fs::write(folder.join("background.js"), "viejo").unwrap();
    }

    #[test]
    fn every_file_of_the_extension_is_bundled() {
        let real = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extension");
        let mut on_disk = Vec::new();
        for entry in walk(&real) {
            let relative = entry.strip_prefix(&real).unwrap();
            on_disk.push(relative.to_string_lossy().replace('\\', "/"));
        }
        on_disk.sort();
        let mut bundled: Vec<String> = FILES.iter().map(|(n, _)| (*n).to_owned()).collect();
        bundled.sort();
        assert_eq!(on_disk, bundled);
        assert!(version_of(&bundled_version()).is_some());
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                files.extend(walk(&path));
            } else {
                files.push(path);
            }
        }
        files
    }

    #[test]
    fn finds_the_folder_and_flags_the_old_version() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("ext");
        old_extension(&folder, "1.0.0");
        let browser = fake_browser(&temp.path().join("nav"), "Default", &folder);
        let found = scan(&[browser]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].version.as_deref(), Some("1.0.0"));
        assert!(found[0].outdated);
    }

    #[test]
    fn two_browsers_sharing_a_folder_are_one_entry() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("ext");
        old_extension(&folder, "1.0.0");
        let a = fake_browser(&temp.path().join("a"), "Default", &folder);
        let mut b = fake_browser(&temp.path().join("b"), "Profile 1", &folder);
        b.0 = "Otro".into();
        let found = scan(&[a, b]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].browsers, ["Prueba", "Otro"]);
    }

    #[test]
    fn update_replaces_every_file_and_clears_the_warning() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("ext");
        old_extension(&folder, "1.0.0");
        let roots = [fake_browser(&temp.path().join("nav"), "Default", &folder)];
        let after = update_in(&roots).unwrap();
        assert!(!after.folders[0].outdated);
        assert_eq!(
            after.folders[0].version.as_deref(),
            Some(after.bundled.as_str())
        );
        for (name, bytes) in FILES {
            assert_eq!(&fs::read(folder.join(name)).unwrap(), bytes, "{name}");
        }
        // Sin restos de los archivos temporales.
        assert!(walk(&folder)
            .iter()
            .all(|p| p.extension().is_none_or(|e| e != "nuevo")));
    }

    #[test]
    fn an_up_to_date_or_newer_extension_is_left_alone() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("ext");
        old_extension(&folder, "99.0.0");
        let roots = [fake_browser(&temp.path().join("nav"), "Default", &folder)];
        let after = update_in(&roots).unwrap();
        assert!(!after.folders[0].outdated);
        assert_eq!(
            fs::read_to_string(folder.join("background.js")).unwrap(),
            "viejo"
        );
    }

    #[test]
    fn relative_or_missing_paths_are_ignored() {
        let temp = tempfile::tempdir().unwrap();
        let browser = fake_browser(&temp.path().join("nav"), "Default", Path::new("relativa"));
        assert!(scan(std::slice::from_ref(&browser)).is_empty());
        let browser = fake_browser(
            &temp.path().join("nav2"),
            "Default",
            &temp.path().join("nada"),
        );
        assert!(scan(&[browser]).is_empty());
    }
}
