use std::io;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("El enlace no es válido")]
    InvalidUrl,
    #[error("Solo se admiten enlaces http y https")]
    UnsupportedScheme,
    #[error("No se pudo conectar con el servidor: {0}")]
    Network(String),
    #[error("{}", describe_status(*.0))]
    Status(u16),
    #[error("El servidor pide esperar demasiado antes de volver a intentarlo")]
    Throttled,
    #[error("El archivo cambió en el servidor")]
    RemoteChanged,
    #[error("El servidor ignoró la petición por partes")]
    RangeIgnored,
    #[error("El servidor devolvió algo distinto de lo que vio el navegador")]
    Unexpected,
    #[error("Ese enlace abre una página web, no un archivo")]
    WebPage,
    #[error("El enlace de Mega está incompleto: tiene que llevar la clave, lo que va detrás de #")]
    MegaLink,
    #[error("Es una carpeta de Mega con varios archivos: pégala en «Descarga por partes»")]
    MegaFolder,
    #[error("Mega dice que el archivo ya no existe o que lo han retirado")]
    MegaGone,
    #[error("La clave del enlace de Mega no es correcta")]
    MegaKey,
    #[error("Mega respondió con un error ({0}). Vuelve a probar en unos minutos")]
    Mega(i64),
    /// Cuánto falta para poder seguir.
    #[error("Se agotó la cuota gratuita de descarga de Mega")]
    MegaQuota(std::time::Duration),
    #[error("{}", describe_io(.0))]
    Io(#[from] io::Error),
    #[error("El archivo quedó incompleto")]
    Incomplete,
    #[error("No existe esa descarga")]
    NotFound,
    #[error("La descarga se detuvo")]
    Cancelled,
    #[error("No se pudieron guardar los datos: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("Error interno: {0}")]
    Internal(String),
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        // `without_url`: los enlaces pueden llevar tokens y no deben acabar en un log.
        let error = error.without_url();
        if error.is_timeout() {
            return Self::Network("se agotó el tiempo de espera".into());
        }
        let mut cause: &dyn std::error::Error = &error;
        while let Some(next) = cause.source() {
            cause = next;
        }
        Self::Network(cause.to_string())
    }
}

fn describe_status(status: u16) -> String {
    match status {
        401 | 403 => format!(
            "El servidor denegó el acceso ({status}). El enlace puede haber caducado o necesitar sesión"
        ),
        404 | 410 => format!("El archivo ya no está en el servidor ({status})"),
        429 => "El servidor limita las peticiones (429)".into(),
        500..=599 => format!("El servidor falló ({status})"),
        _ => format!("Respuesta inesperada del servidor ({status})"),
    }
}

fn describe_io(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::StorageFull => "No queda espacio en el disco".into(),
        io::ErrorKind::PermissionDenied => "Sin permiso para escribir en la carpeta".into(),
        io::ErrorKind::NotFound => "No se encontró la carpeta o el archivo".into(),
        _ => format!("Error de disco: {error}"),
    }
}
