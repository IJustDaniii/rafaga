use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use tokio::process::Command;

use crate::error::{Error, Result};
use crate::report::{Check, CheckId};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Lo que se añade por cada GB: un juego entero necesita más tiempo.
const TIMEOUT_PER_GB: Duration = Duration::from_secs(60);

/// Busca la versión más reciente de `MpCmdRun.exe`.
pub fn locate() -> Option<PathBuf> {
    let from_env = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let newest = from_env("ProgramData")
        .map(|d| d.join(r"Microsoft\Windows Defender\Platform"))
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .into_iter()
        .flatten()
        .flatten()
        // Junto a las versiones hay otras carpetas («Temp», «CurrentVersion»).
        .filter_map(|e| Some((version(&e.file_name().to_string_lossy())?, e.path())))
        .map(|(version, dir)| (version, dir.join("MpCmdRun.exe")))
        .filter(|(_, exe)| exe.is_file())
        .max()
        .map(|(_, exe)| exe);
    newest.or_else(|| {
        from_env("ProgramFiles")
            .map(|d| d.join(r"Windows Defender\MpCmdRun.exe"))
            .filter(|exe| exe.is_file())
    })
}

/// «4.18.26110.10-0» → `[4, 18, 26110, 10, 0]`
fn version(name: &str) -> Option<Vec<u32>> {
    name.split(['.', '-']).map(|n| n.parse().ok()).collect()
}

/// Analiza un archivo o una carpeta que ocupa `size` bytes.
pub async fn scan(path: &Path, size: u64) -> Check {
    let id = CheckId::Defender;
    let gigabytes = u32::try_from(size >> 30).unwrap_or(u32::MAX);
    match run(path, TIMEOUT + TIMEOUT_PER_GB.saturating_mul(gigabytes)).await {
        Ok(None) => Check::ok(id, "Microsoft Defender no encontró amenazas"),
        Ok(Some(threat)) => Check::danger(id, format!("Microsoft Defender detectó {threat}")),
        Err(error) => Check::skipped(id, error.to_string()),
    }
}

/// Devuelve el nombre de la amenaza, si la hay.
async fn run(path: &Path, timeout: Duration) -> Result<Option<String>> {
    let exe = locate().ok_or(Error::DefenderMissing)?;
    // Argumentos sueltos, sin shell: un nombre de archivo raro no inyecta nada.
    let child = Command::new(exe)
        .args(["-Scan", "-ScanType", "3", "-File"])
        .arg(path)
        .arg("-DisableRemediation")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(timeout, child)
        .await
        .map_err(|_| Error::Timeout)??;
    interpret(&output, other_antivirus_active)
}

fn interpret(output: &Output, other_antivirus: impl Fn() -> bool) -> Result<Option<String>> {
    let text = String::from_utf8_lossy(&output.stdout);
    let threats: Vec<&str> = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("Threat ")?.split_once(':'))
        .map(|(_, name)| name.trim())
        .collect();
    if !threats.is_empty() {
        return Ok(Some(threats.join(", ")));
    }
    // El código 2 significa «amenaza», pero también «error»: si trae un
    // `hr = 0x…` no se llegó a analizar nada.
    let failure = text
        .split("hr = ")
        .nth(1)
        .and_then(|t| t.split(['.', ' ', '\r', '\n']).next())
        .map(str::to_ascii_lowercase);
    match (output.status.code(), failure.as_deref()) {
        (Some(0), _) => Ok(None),
        (Some(2), None) => Ok(Some("una amenaza".into())),
        (code, failure) => Err(Error::DefenderUnavailable(match failure {
            _ if other_antivirus() => {
                "Defender está desactivado porque hay otro antivirus activo".into()
            }
            Some("0x800106ba") => "Microsoft Defender está desactivado en este equipo".into(),
            Some(hr) => format!("Microsoft Defender no pudo analizarlo ({hr})"),
            None => format!("Microsoft Defender no pudo analizarlo (código {code:?})"),
        })),
    }
}

/// ¿Windows ve un antivirus al día aunque el servicio de Defender esté parado?
fn other_antivirus_active() -> bool {
    use windows::core::{s, w, HRESULT};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows::Win32::System::SecurityCenter::{
        WSC_SECURITY_PROVIDER_ANTIVIRUS, WSC_SECURITY_PROVIDER_HEALTH,
        WSC_SECURITY_PROVIDER_HEALTH_GOOD,
    };
    type GetHealth = unsafe extern "system" fn(u32, *mut WSC_SECURITY_PROVIDER_HEALTH) -> HRESULT;
    let mut health = WSC_SECURITY_PROVIDER_HEALTH::default();
    // Se busca al usarla: Windows Server no la trae y, enlazada, Ráfaga no arrancaría.
    // SAFETY: la firma es la que documenta Windows y solo escribe en `health`, que
    // vive durante la llamada. La biblioteca no se descarga.
    let asked = unsafe {
        LoadLibraryExW(w!("wscapi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .ok()
            .and_then(|library| GetProcAddress(library, s!("WscGetSecurityProviderHealth")))
            .map(|found| {
                let get_health: GetHealth = std::mem::transmute(found);
                get_health(WSC_SECURITY_PROVIDER_ANTIVIRUS.0 as u32, &mut health)
            })
    };
    let service_running = || {
        std::process::Command::new("sc.exe")
            .args(["query", "WinDefend"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("RUNNING"))
    };
    asked.is_some_and(HRESULT::is_ok)
        && health == WSC_SECURITY_PROVIDER_HEALTH_GOOD
        && !service_running()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::ExitStatusExt;
    use std::process::ExitStatus;

    fn output(code: u32, text: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(code),
            stdout: text.as_bytes().to_vec(),
            stderr: Vec::new(),
        }
    }

    #[test]
    fn interprets_real_outputs() {
        let clean = output(0, "Scan finished.\r\nScanning C:\\a found no threats.\r\n");
        assert_eq!(interpret(&clean, || false).unwrap(), None);
        let threat = output(
            2,
            "Scanning C:\\a found 1 threats.\r\n\r\n<====LIST OF DETECTED THREATS====>\r\n\
             ---- Threat information ----\r\n\
             Threat                  : Virus:DOS/EICAR_Test_File\r\nResources    : 1 total\r\n",
        );
        let name = interpret(&threat, || false).unwrap().unwrap();
        assert_eq!(name, "Virus:DOS/EICAR_Test_File");
        // Mismo código 2, pero es un fallo y no una amenaza.
        let failed = output(
            2,
            "CmdTool: Failed with hr = 0x80070002. Check C:\\MpCmdRun.log",
        );
        let message = interpret(&failed, || false).unwrap_err().to_string();
        assert!(message.contains("0x80070002"), "{message}");
        let off = output(2, "CmdTool: Failed with hr = 0x800106BA. Check");
        let message = |other| interpret(&off, || other).unwrap_err().to_string();
        assert!(message(false).contains("desactivado en este equipo"));
        assert!(message(true).contains("otro antivirus"));
    }

    #[test]
    fn newest_version_wins() {
        assert!(version("4.18.26110.10-0") > version("4.18.9999.4-0"));
        assert_eq!(version("Temp"), None);
    }
}
