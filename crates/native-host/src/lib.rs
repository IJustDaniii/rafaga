//! Contrato entre la extensión, el puente y la aplicación.

pub mod protocol;
pub mod registry;

/// Identidad de la extensión; la fija el campo `key` de su manifiesto.
pub const EXTENSION_ID: &str = "lbeigjnbgpnknippmfdijjaffonmppkb";
pub const HOST_NAME: &str = "com.rafaga.descargas";
pub const APP_EXE: &str = "Rafaga.exe";
/// Arranca la aplicación sin mostrar la ventana.
pub const BACKGROUND_FLAG: &str = "--segundo-plano";

/// Canal local de la sesión del usuario actual.
pub fn pipe_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let suffix = std::env::var("RAFAGA_CANAL").unwrap_or_default();
    format!(r"\\.\pipe\rafaga-{user}{suffix}")
}
