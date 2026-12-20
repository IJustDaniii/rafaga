//! La clave privada de este PC, en el Administrador de credenciales de Windows.

use keyring::{Entry, Error as KeyringError};

use crate::error::{Error, Result};

const SERVICE: &str = "Rafaga";

fn entry(copy: &str) -> Result<Entry> {
    Entry::new(SERVICE, &format!("envio{copy}")).map_err(|e| Error::Identity(e.to_string()))
}

/// Devuelve la clave guardada o crea y guarda una nueva. `copy` distingue copias
/// de prueba que comparten el mismo usuario de Windows.
pub fn load_or_create(copy: &str) -> Result<[u8; 32]> {
    let entry = entry(copy)?;
    match entry.get_password() {
        Ok(text) => {
            parse(&text).ok_or_else(|| Error::Identity("la clave guardada está dañada".into()))
        }
        Err(KeyringError::NoEntry) => {
            let key = iroh::SecretKey::generate().to_bytes();
            entry
                .set_password(&hex(&key))
                .map_err(|e| Error::Identity(e.to_string()))?;
            Ok(key)
        }
        Err(error) => Err(Error::Identity(error.to_string())),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn parse(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}
