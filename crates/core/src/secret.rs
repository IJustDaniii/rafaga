//! Cifrado con la cuenta de Windows (DPAPI) para las cabeceras que hay que
//! conservar entre sesiones: las cookies nunca tocan el disco en claro.

use base64::{engine::general_purpose::STANDARD, Engine};

use crate::error::{Error, Result};

#[cfg(windows)]
#[allow(unsafe_code)]
fn crypt(data: &[u8], protect: bool) -> Result<Vec<u8>> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let size = u32::try_from(data.len()).map_err(|e| Error::Internal(e.to_string()))?;
    let input = CRYPT_INTEGER_BLOB {
        cbData: size,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: `input` apunta a `data`, que vive durante toda la llamada, y
    // `output` lo reserva Windows; se copia y se libera con `LocalFree`.
    unsafe {
        let flags = CRYPTPROTECT_UI_FORBIDDEN;
        if protect {
            CryptProtectData(&input, None, None, None, None, flags, &mut output)
        } else {
            CryptUnprotectData(&input, None, None, None, None, flags, &mut output)
        }
        .map_err(|e| Error::Internal(e.message()))?;
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(bytes)
    }
}

pub fn seal(plain: &[u8]) -> Result<String> {
    Ok(STANDARD.encode(crypt(plain, true)?))
}

pub fn open(sealed: &str) -> Result<Vec<u8>> {
    let bytes = STANDARD
        .decode(sealed)
        .map_err(|e| Error::Internal(e.to_string()))?;
    crypt(&bytes, false)
}

#[cfg(test)]
mod tests {
    #[test]
    fn roundtrip_is_not_plaintext() {
        let sealed = super::seal(b"session=secreto").unwrap();
        assert!(!sealed.contains("secreto"));
        assert_eq!(super::open(&sealed).unwrap(), b"session=secreto");
    }
}
