//! Clave de VirusTotal en el Administrador de credenciales de Windows.

use keyring::{Entry, Error as KeyringError};

use crate::error::Result;

const SERVICE: &str = "Rafaga";
const USER: &str = "virustotal";

pub fn load() -> Result<Option<String>> {
    match Entry::new(SERVICE, USER)?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(KeyringError::NoEntry) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Guarda la clave; una cadena vacía la borra.
pub fn store(key: &str) -> Result<()> {
    let entry = Entry::new(SERVICE, USER)?;
    if key.trim().is_empty() {
        return match entry.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(error) => Err(error.into()),
        };
    }
    Ok(entry.set_password(key.trim())?)
}
