//! Puente entre el navegador y Ráfaga.
//!
//! El navegador lo arranca por cada mensaje: lo valida, se lo pasa a la
//! aplicación por un canal local (arrancándola si hace falta) y devuelve la
//! respuesta. Con `--registrar` o `--quitar` gestiona el alta en el registro.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use rafaga_host::protocol::{self, Reply};
use rafaga_host::{pipe_name, registry, APP_EXE, BACKGROUND_FLAG, EXTENSION_ID};

const START_TIMEOUT: Duration = Duration::from_secs(15);
const ERROR_PIPE_BUSY: i32 = 231;

fn main() -> ExitCode {
    let argument = std::env::args().nth(1).unwrap_or_default();
    let result = match argument.as_str() {
        "--registrar" => own_path()
            .and_then(|host| registry::register(&host))
            .map(|browsers| {
                println!("Conectado con: {}", browsers.join(", "));
            }),
        "--quitar" => own_path().and_then(|host| registry::unregister(&host)),
        origin if origin == format!("chrome-extension://{EXTENSION_ID}/") => serve(),
        _ => {
            eprintln!("Uso: rafaga-host --registrar | --quitar");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn own_path() -> io::Result<std::path::PathBuf> {
    std::env::current_exe()
}

fn serve() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    loop {
        let reply = match protocol::read_message(&mut input) {
            Ok(None) => return Ok(()),
            Ok(Some(raw)) => match protocol::parse(&raw) {
                Ok(request) => forward(&request).unwrap_or_else(Reply::error),
                Err(error) => Reply::error(error),
            },
            // Tras un encuadre roto no se sabe dónde empieza el siguiente mensaje.
            Err(error) => {
                let _ = protocol::write_message(&mut output, &Reply::error(&error));
                return Err(io::Error::other(error));
            }
        };
        protocol::write_message(&mut output, &reply).map_err(io::Error::other)?;
    }
}

fn forward(request: &protocol::Request) -> io::Result<Reply> {
    let mut pipe = connect()?;
    // Se reenvía lo ya validado, no los bytes originales.
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    pipe.write_all(&line)?;
    let mut answer = String::new();
    BufReader::new(pipe).read_line(&mut answer)?;
    Ok(serde_json::from_str(&answer)?)
}

fn connect() -> io::Result<File> {
    let name = pipe_name();
    let begin = Instant::now();
    let mut launched = false;
    loop {
        let error = match OpenOptions::new().read(true).write(true).open(&name) {
            Ok(pipe) => return Ok(pipe),
            Err(error) => error,
        };
        match error.raw_os_error() {
            Some(ERROR_PIPE_BUSY) => {}
            _ if error.kind() == io::ErrorKind::NotFound => {
                if !launched {
                    launch(&own_path()?.with_file_name(APP_EXE))?;
                    launched = true;
                }
            }
            _ => return Err(error),
        }
        if begin.elapsed() > START_TIMEOUT {
            return Err(io::Error::other("Ráfaga no responde"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Arranca la aplicación desligada del navegador, que al terminar cierra los
/// procesos de su mismo grupo y espera a que se suelten sus tuberías.
fn launch(app: &Path) -> io::Result<()> {
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    keep_pipes_private();
    let start = |flags| {
        Command::new(app)
            .arg(BACKGROUND_FLAG)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(flags)
            .spawn()
    };
    start(DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB)
        .or_else(|_| start(DETACHED_PROCESS))
        .map(drop)
        .map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => io::Error::other("no se encontró Rafaga.exe"),
            _ => e,
        })
}

fn keep_pipes_private() {
    use windows::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    use windows::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: solo cambia un indicador de los descriptores estándar propios.
        unsafe {
            if let Ok(handle) = GetStdHandle(id) {
                let _ = SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, Default::default());
            }
        }
    }
}
