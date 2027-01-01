use std::path::{Path, PathBuf};

use rafaga_scanner::ScanOptions;
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("No se pudieron guardar los ajustes: {0}")]
    Io(#[from] std::io::Error),
    #[error("No se pudieron guardar los ajustes: {0}")]
    Json(#[from] serde_json::Error),
}

/// Ajustes de la aplicación. La clave de VirusTotal no está aquí: vive en el
/// Administrador de credenciales de Windows.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Prefs {
    pub downloads: rafaga_core::Settings,
    pub scan: ScanOptions,
    /// Al cerrar la ventana, seguir descargando en la bandeja.
    pub run_in_background: bool,
    /// Mostrar la ventana cuando llega una descarga del navegador.
    pub show_on_browser_download: bool,
    /// Buscar versiones nuevas al abrir y cada pocas horas.
    pub check_updates: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            downloads: rafaga_core::Settings::default(),
            scan: ScanOptions::default(),
            run_in_background: true,
            show_on_browser_download: true,
            check_updates: true,
        }
    }
}

impl Prefs {
    pub fn load(path: &Path, default_dir: PathBuf) -> Self {
        let mut prefs: Self = std::fs::read(path)
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default();
        if !prefs.downloads.download_dir.is_absolute() {
            prefs.downloads.download_dir = default_dir;
        }
        prefs
    }

    pub fn save(&self, path: &Path) -> Result<(), Error> {
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        Ok(std::fs::rename(tmp, path)?)
    }
}

/// Dónde guarda la aplicación sus cosas.
pub struct Paths {
    data: PathBuf,
    /// Carpeta del ejecutable.
    program: PathBuf,
}

impl Paths {
    /// `RAFAGA_DATOS` permite usar otra carpeta, por ejemplo en pruebas.
    pub fn resolve(local_data: PathBuf) -> std::io::Result<Self> {
        let data = std::env::var_os("RAFAGA_DATOS")
            .map(PathBuf::from)
            .unwrap_or_else(|| local_data.join("Rafaga"));
        std::fs::create_dir_all(&data)?;
        let exe = std::env::current_exe()?;
        let program = exe.parent().map(Path::to_owned).unwrap_or_default();
        Ok(Self { data, program })
    }

    pub fn settings(&self) -> PathBuf {
        self.data.join("ajustes.json")
    }

    pub fn downloads(&self) -> PathBuf {
        self.data.join("descargas.json")
    }

    pub fn share(&self) -> PathBuf {
        self.data.join("enviar.json")
    }

    pub fn parts(&self) -> PathBuf {
        self.data.join("partes.json")
    }

    pub fn quota(&self) -> PathBuf {
        self.data.join("virustotal.json")
    }

    pub fn webview(&self) -> PathBuf {
        self.data.join("ventana")
    }

    pub fn quarantine(&self) -> PathBuf {
        self.data.join("Cuarentena")
    }

    pub fn rules(&self) -> PathBuf {
        self.program.join("rules")
    }

    pub fn native_host(&self) -> PathBuf {
        self.program.join("rafaga-host.exe")
    }
}
