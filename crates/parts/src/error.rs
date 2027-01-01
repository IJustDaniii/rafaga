#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("No hay ninguna parte")]
    Empty,
    #[error("El enlace de «{0}» está dos veces")]
    SameLink(String),
    #[error("«{0}» ya está puesto")]
    SameFile(String),
    #[error("{} de «{name}»", describe_missing(.numbers))]
    MissingParts { name: String, numbers: Vec<u32> },
    #[error("La parte {number} de «{name}» está dos veces")]
    RepeatedPart { name: String, number: u32 },
    #[error("No se encuentra el archivo «{0}»")]
    NoFile(String),
    #[error("Falta una parte: «{0}»")]
    MissingVolume(String),
    #[error("El contenido está protegido: hace falta la contraseña")]
    NeedsPassword,
    #[error("La contraseña no es correcta")]
    WrongPassword,
    #[error("«{0}» está dañado o le falta una parte")]
    Damaged(String),
    #[error("No se ha extraído nada: «{0}» intenta escribir fuera de su carpeta")]
    Unsafe(String),
    #[error("No hay sitio en el disco: hacen falta {} y quedan {}", size(*.need), size(*.free))]
    NoSpace { need: u64, free: u64 },
    #[error("Las partes .z01 tienes que abrirlas tú con 7-Zip o WinRAR: abre el archivo .zip")]
    SpannedZip,
    #[error("Ráfaga no sabe abrir este comprimido ({0}). Prueba con 7-Zip o WinRAR")]
    Unsupported(String),
    #[error("Esos archivos no son partes de nada: no hay qué juntar")]
    NothingToJoin,
    #[error("Cancelado")]
    Cancelled,
    #[error("Ese conjunto ya no está en la lista")]
    NotFound,
    #[error("Espera a que termine de juntar las partes")]
    Busy,
    #[error(transparent)]
    Engine(#[from] rafaga_core::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Engine(error.into())
    }
}

fn describe_missing(numbers: &[u32]) -> String {
    match numbers {
        [one] => format!("Falta la parte {one}"),
        [first, .., last] if numbers.len() > 6 => {
            format!(
                "Faltan {} partes (de la {first} a la {last})",
                numbers.len()
            )
        }
        [start @ .., last] => {
            let start: Vec<String> = start.iter().map(u32::to_string).collect();
            format!("Faltan las partes {} y {last}", start.join(", "))
        }
        [] => "Falta una parte".into(),
    }
}

/// Un tamaño como lo muestra Windows: 1 GB son 1024 MB.
fn size(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    let text = if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{:.0} MB", mb.ceil())
    };
    text.replace('.', ",")
}
