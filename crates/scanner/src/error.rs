pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Microsoft Defender no está instalado en este equipo")]
    DefenderMissing,
    #[error("{0}")]
    DefenderUnavailable(String),
    #[error("El análisis tardó demasiado y se detuvo")]
    Timeout,
    #[error("La clave de VirusTotal no es válida")]
    BadKey,
    #[error("Se agotaron las {0} consultas diarias de VirusTotal. Vuelve a probar mañana")]
    DailyQuota(u32),
    #[error("VirusTotal está limitando las consultas. Vuelve a probar en unos minutos")]
    RateLimited,
    #[error("VirusTotal no admite archivos de más de 650 MB")]
    TooLarge,
    #[error("VirusTotal respondió con un error ({0})")]
    VirusTotal(u16),
    #[error("No se pudo contactar con VirusTotal: {0}")]
    Network(String),
    #[error("No se pudo usar el Administrador de credenciales: {0}")]
    Credentials(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        Self::Network(if error.is_timeout() {
            "se agotó el tiempo de espera".into()
        } else {
            error.without_url().to_string()
        })
    }
}

impl From<keyring::Error> for Error {
    fn from(error: keyring::Error) -> Self {
        Self::Credentials(error.to_string())
    }
}
