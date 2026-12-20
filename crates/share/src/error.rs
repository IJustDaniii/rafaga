use std::io;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("El código de invitación no es válido")]
    BadInvite,
    #[error("La invitación caducó o ya la usó otra persona")]
    InviteRejected,
    #[error("Esa invitación es tuya: pásasela a tu amigo")]
    OwnInvite,
    #[error("Esa persona ya es contacto tuyo")]
    AlreadyContact,
    #[error("No se pudo conectar: {0}")]
    Connect(String),
    #[error("Esa persona no es un contacto")]
    UnknownContact,
    #[error("No existe ese envío")]
    NotFound,
    #[error("Ese envío ya no admite esa acción")]
    WrongState,
    #[error("Elige un archivo, no una carpeta")]
    NotAFile,
    #[error("Ya hay demasiados envíos en curso")]
    TooMany,
    #[error("Ese archivo ya está pendiente con esa persona")]
    Duplicate,
    #[error("No hay espacio en el disco: hacen falta {needed} bytes y quedan {free}")]
    NoSpace { needed: u64, free: u64 },
    #[error("{}", describe_io(.0))]
    Io(#[from] io::Error),
    #[error("No se pudo guardar la identidad: {0}")]
    Identity(String),
    #[error("Mensaje de red no válido")]
    Protocol,
    #[error("Error interno: {0}")]
    Internal(String),
}

impl From<serde_json::Error> for Error {
    fn from(_: serde_json::Error) -> Self {
        Self::Protocol
    }
}

pub(crate) fn net<E: std::fmt::Display>(error: E) -> Error {
    Error::Connect(error.to_string())
}

fn describe_io(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::StorageFull => "No queda espacio en el disco".into(),
        io::ErrorKind::PermissionDenied => "Sin permiso para leer o escribir el archivo".into(),
        io::ErrorKind::NotFound => "No se encontró el archivo".into(),
        _ => format!("Error de disco: {error}"),
    }
}
