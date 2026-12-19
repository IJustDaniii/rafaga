//! Firma digital Authenticode mediante `WinVerifyTrust`.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Security::Cryptography::{CertGetNameStringW, CERT_NAME_SIMPLE_DISPLAY_TYPE};
use windows::Win32::Security::WinTrust::*;

use crate::report::{Check, CheckId};
use crate::{extension, file_name};

/// Tipos que se pueden firmar.
const SIGNABLE: &[&str] = &[
    "exe",
    "dll",
    "sys",
    "ocx",
    "scr",
    "cpl",
    "msi",
    "msp",
    "msix",
    "appx",
    "msixbundle",
    "appxbundle",
    "cab",
    "ps1",
    "psm1",
    "vbs",
    "js",
    "wsf",
];
/// Tipos que Windows ejecuta y que no admiten firma.
const UNSIGNABLE: &[&str] = &[
    "bat", "cmd", "hta", "lnk", "reg", "pif", "vbe", "jse", "com",
];

const TRUST_E_PROVIDER_UNKNOWN: u32 = 0x800B_0001;
const TRUST_E_SUBJECT_FORM_UNKNOWN: u32 = 0x800B_0003;
const TRUST_E_NOSIGNATURE: u32 = 0x800B_0100;
const TRUST_E_BAD_DIGEST: u32 = 0x8009_6010;

#[derive(Debug, PartialEq, Eq)]
enum Signature {
    Valid(Option<String>),
    /// Firmado, pero el archivo cambió después de firmarse.
    Tampered,
    Untrusted(u32),
    Missing,
}

/// `None` si el archivo no es de los que se ejecutan.
pub fn check(path: &Path) -> Option<Check> {
    let id = CheckId::Signature;
    let ext = extension(&file_name(path));
    if UNSIGNABLE.contains(&ext.as_str()) {
        return Some(Check::warning(
            id,
            format!("Un .{ext} ejecuta órdenes al abrirlo y no puede llevar firma"),
        ));
    }
    if !SIGNABLE.contains(&ext.as_str()) {
        return None;
    }
    Some(match verify(path) {
        Signature::Valid(Some(who)) => Check::ok(id, format!("Firma válida de {who}")),
        Signature::Valid(None) => Check::ok(id, "Firma válida"),
        Signature::Tampered => Check::danger(
            id,
            "La firma no coincide: el archivo se modificó después de firmarse",
        ),
        Signature::Untrusted(code) => Check::warning(
            id,
            format!("Está firmado, pero Windows no confía en la firma (0x{code:08X})"),
        ),
        Signature::Missing => Check::warning(id, "Sin firma digital: no se sabe quién lo hizo"),
    })
}

fn verify(path: &Path) -> Signature {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        // Sin consultar revocaciones: el análisis no debe depender de la red.
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    let mut action: GUID = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let window = HWND::default();
    // SAFETY: `wide`, `file` y `data` viven hasta la segunda llamada, que
    // libera el estado que reservó la primera.
    unsafe {
        let code = WinVerifyTrust(window, &mut action, (&raw mut data).cast()) as u32;
        let result = match code {
            0 => Signature::Valid(signer(&data)),
            TRUST_E_NOSIGNATURE | TRUST_E_SUBJECT_FORM_UNKNOWN | TRUST_E_PROVIDER_UNKNOWN => {
                Signature::Missing
            }
            TRUST_E_BAD_DIGEST => Signature::Tampered,
            code => Signature::Untrusted(code),
        };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(window, &mut action, (&raw mut data).cast());
        result
    }
}

/// Nombre de quien firma, según su certificado.
///
/// # Safety
/// `data` debe venir de un `WinVerifyTrust` con `WTD_STATEACTION_VERIFY` aún sin cerrar.
unsafe fn signer(data: &WINTRUST_DATA) -> Option<String> {
    let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
    if provider.is_null() {
        return None;
    }
    let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
    if signer.is_null() {
        return None;
    }
    let cert = WTHelperGetProvCertFromChain(signer, 0);
    if cert.is_null() || (*cert).pCert.is_null() {
        return None;
    }
    let mut name = [0u16; 256];
    let kind = CERT_NAME_SIMPLE_DISPLAY_TYPE;
    let len = CertGetNameStringW((*cert).pCert, kind as _, 0, None, Some(&mut name));
    let name = String::from_utf16_lossy(&name[..(len as usize).saturating_sub(1)]);
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::Outcome;

    #[test]
    fn valid_tampered_and_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("programa.exe");
        // MpCmdRun lleva la firma incrustada y está en cualquier Windows 10/11.
        std::fs::copy(crate::defender::locate().unwrap(), &path).unwrap();
        let check_now = || check(&path).unwrap();
        assert_eq!(check_now().outcome, Outcome::Ok);
        assert!(
            check_now().detail.contains("Microsoft"),
            "{}",
            check_now().detail
        );

        let mut data = std::fs::read(&path).unwrap();
        let middle = data.len() / 3;
        data[middle] ^= 0xFF;
        std::fs::write(&path, &data).unwrap();
        assert_eq!(check_now().outcome, Outcome::Danger);

        // Los binarios de prueba de Cargo no van firmados.
        std::fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
        assert_eq!(check_now().outcome, Outcome::Warning);
    }

    #[test]
    fn only_applies_to_runnable_files() {
        assert!(check(Path::new("foto.png")).is_none());
        assert_eq!(check(Path::new("a.bat")).unwrap().outcome, Outcome::Warning);
    }
}
