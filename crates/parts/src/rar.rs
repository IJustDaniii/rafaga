//! Extracción de RAR con la biblioteca oficial, pero escribiendo nosotros los
//! archivos: ella solo descomprime y comprueba las sumas. Así manda Ráfaga en
//! los nombres, en lo que se crea y en el orden de las partes.
#![allow(unsafe_code)]

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_uint, OsStr};
use std::fs::{self, File};
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;

use unrar_sys as sys;
use unrar_sys::{LPARAM, UINT};

use crate::error::{Error, Result};
use crate::output::{Output, Progress};

const NAME_LEN: usize = 8 * 1024;
const ERAR_LARGE_DICT: c_int = 25;
const STOP: c_int = -1;
const GO_ON: c_int = 1;

/// La cabecera de cada archivo. La de `unrar_sys` no sirve: la biblioteca usa
/// campos sin alinear y allí todo lo que sigue al comentario queda desplazado.
#[repr(C, packed)]
struct Header {
    _archive_name: [c_char; 1024],
    _archive_name_w: [u16; 1024],
    _file_name: [c_char; 1024],
    _file_name_w: [u16; 1024],
    flags: c_uint,
    _packed: [c_uint; 2],
    size_low: c_uint,
    size_high: c_uint,
    _details: [c_uint; 6],
    _comment: *mut c_char,
    _comment_info: [c_uint; 3],
    _dictionary: c_uint,
    _hash_type: c_uint,
    _hash: [c_char; 32],
    redirect: c_uint,
    redirect_name: *mut u16,
    redirect_name_len: c_uint,
    _to_folder: c_uint,
    _times: [c_uint; 6],
    _archive_name_ex: *mut u16,
    _archive_name_ex_len: c_uint,
    file_name: *mut u16,
    file_name_len: c_uint,
    _reserved: [c_uint; 982],
}

/// Lo que dice el índice antes de extraer nada.
#[derive(Debug, Default)]
pub struct Index {
    pub size: u64,
    pub encrypted: bool,
}

struct Entry {
    name: String,
    size: Option<u64>,
    folder: bool,
    encrypted: bool,
    redirect: c_uint,
    target: String,
}

/// Lo que comparten la biblioteca y quien la llama.
struct Context<'a> {
    volumes: &'a [PathBuf],
    /// Volumen abierto ahora mismo.
    current: usize,
    /// Último volumen que se pidió por su nombre, para no insistir si no se abre.
    asked: Option<usize>,
    password: Option<Vec<u16>>,
    progress: &'a Progress,
    /// Archivo que se está escribiendo y cuánto le falta.
    file: Option<(File, u64)>,
    error: Option<Error>,
}

struct Archive<'a> {
    handle: *const sys::Handle,
    context: Box<Context<'a>>,
    flags: c_uint,
    name: Vec<u16>,
    target: Vec<u16>,
}

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// El texto hasta el primer cero.
fn narrow(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&c| c == 0);
    String::from_utf16_lossy(&buffer[..end.unwrap_or(buffer.len())])
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Copia `text` (sin cero final) en un búfer de la biblioteca.
///
/// # Safety
/// `buffer` tiene que apuntar a `len` caracteres escribibles.
unsafe fn fill(buffer: LPARAM, len: usize, text: &[u16]) -> bool {
    let buffer = buffer as *mut u16;
    if buffer.is_null() || text.len() >= len {
        return false;
    }
    ptr::copy_nonoverlapping(text.as_ptr(), buffer, text.len());
    buffer.add(text.len()).write(0);
    true
}

extern "C" fn callback(message: UINT, user: LPARAM, p1: LPARAM, p2: LPARAM) -> c_int {
    // SAFETY: `user` es el `Context` de un `Archive` vivo, que la biblioteca
    // solo usa dentro de llamadas que lo tienen prestado en exclusiva.
    let Some(context) = (unsafe { (user as *mut Context).as_mut() }) else {
        return STOP;
    };
    match message {
        sys::UCM_PROCESSDATA => {
            let len = usize::try_from(p2).unwrap_or(0);
            if p1 == 0 || len == 0 {
                return GO_ON;
            }
            // SAFETY: la biblioteca garantiza `p2` bytes legibles en `p1`.
            let data = unsafe { std::slice::from_raw_parts(p1 as *const u8, len) };
            context.write(data)
        }
        sys::UCM_CHANGEVOLUMEW if p2 == sys::RAR_VOL_ASK => {
            let next = context.current + 1;
            let Some(path) = context.volumes.get(next) else {
                return STOP;
            };
            if context.asked == Some(next) {
                return STOP;
            }
            context.asked = Some(next);
            let path: Vec<u16> = path.as_os_str().encode_wide().collect();
            // SAFETY: el búfer es de MAXPATHSIZE (65536) caracteres.
            match unsafe { fill(p1, 32 * 1024, &path) } {
                true => GO_ON,
                false => STOP,
            }
        }
        sys::UCM_CHANGEVOLUMEW => {
            // Avisa de cuál abrió: puede haber encontrado sola el siguiente.
            // SAFETY: `p1` es una cadena terminada en cero.
            let opened = unsafe {
                let start = p1 as *const u16;
                let len = (0..32 * 1024)
                    .take_while(|&i| start.add(i).read() != 0)
                    .count();
                String::from_utf16_lossy(std::slice::from_raw_parts(start, len))
            };
            let opened = file_name(Path::new(&opened));
            let known = context
                .volumes
                .iter()
                .position(|v| file_name(v).eq_ignore_ascii_case(&opened));
            match known {
                Some(index) => {
                    context.current = index;
                    GO_ON
                }
                // Un archivo que no es de este conjunto: no se toca.
                None => STOP,
            }
        }
        sys::UCM_NEEDPASSWORDW => {
            let len = usize::try_from(p2).unwrap_or(0);
            match &context.password {
                // SAFETY: la biblioteca da un búfer de `p2` caracteres.
                Some(password) if unsafe { fill(p1, len, password) } => GO_ON,
                _ => STOP,
            }
        }
        // Las versiones sin Unicode de lo anterior, que ya se contestó.
        sys::UCM_CHANGEVOLUME if p2 == sys::RAR_VOL_NOTIFY => GO_ON,
        sys::UCM_CHANGEVOLUME | sys::UCM_NEEDPASSWORD => STOP,
        // Permiso para usar mucha más memoria de la normal: se niega.
        _ => 0,
    }
}

impl Context<'_> {
    fn write(&mut self, data: &[u8]) -> c_int {
        if let Err(error) = self.progress.check() {
            self.error = Some(error);
            return STOP;
        }
        // También pasan por aquí comentarios y otros añadidos: no son del archivo.
        let Some((file, left)) = &mut self.file else {
            return GO_ON;
        };
        let wanted = usize::try_from(*left).unwrap_or(usize::MAX).min(data.len());
        if let Err(error) = file.write_all(&data[..wanted]) {
            self.error = Some(error.into());
            return STOP;
        }
        *left -= wanted as u64;
        self.progress.advance(wanted as u64);
        GO_ON
    }
}

impl<'a> Archive<'a> {
    fn open(
        volumes: &'a [PathBuf],
        password: Option<&str>,
        mode: c_uint,
        progress: &'a Progress,
    ) -> Result<Self> {
        let first = volumes.first().ok_or(Error::Empty)?;
        let password = password.filter(|p| !p.is_empty());
        let mut context = Box::new(Context {
            volumes,
            current: 0,
            asked: None,
            password: password.map(|p| p.encode_utf16().collect()),
            progress,
            file: None,
            error: None,
        });
        let path = wide(first);
        let mut data = sys::OpenArchiveDataEx::new(path.as_ptr(), mode);
        data.callback = Some(callback);
        data.user_data = ptr::from_mut(context.as_mut()) as LPARAM;
        let data = ptr::from_mut(&mut data);
        // SAFETY: `data`, la ruta y el contexto viven durante la llamada; el
        // contexto, en un `Box`, no se mueve mientras viva el `Archive`.
        let (handle, code, flags) = unsafe {
            let handle = sys::RAROpenArchiveEx(data);
            (handle, (*data).open_result as c_int, (*data).flags)
        };
        let mut archive = Self {
            handle,
            context,
            flags,
            name: vec![0; NAME_LEN],
            target: vec![0; NAME_LEN],
        };
        if handle.is_null() || code != sys::ERAR_SUCCESS {
            let code = if code == sys::ERAR_SUCCESS {
                sys::ERAR_EOPEN
            } else {
                code
            };
            return Err(archive.explain(code, None));
        }
        Ok(archive)
    }

    fn next(&mut self) -> Result<Option<Entry>> {
        // SAFETY: ceros es un valor válido para todos los campos.
        let mut header: Box<Header> = Box::new(unsafe { std::mem::zeroed() });
        header.file_name = self.name.as_mut_ptr();
        header.file_name_len = NAME_LEN as c_uint;
        header.redirect_name = self.target.as_mut_ptr();
        header.redirect_name_len = NAME_LEN as c_uint;
        self.target[0] = 0;
        // SAFETY: el archivo está abierto y la cabecera tiene el tamaño y la
        // forma que espera la biblioteca; sus búferes viven en `self`.
        let code =
            unsafe { sys::RARReadHeaderEx(self.handle, ptr::from_mut(header.as_mut()).cast()) };
        match code {
            sys::ERAR_SUCCESS => {}
            sys::ERAR_END_ARCHIVE => return Ok(None),
            code => return Err(self.explain(code, None)),
        }
        let flags = header.flags;
        let size = u64::from(header.size_high) << 32 | u64::from(header.size_low);
        Ok(Some(Entry {
            name: narrow(&self.name),
            // Un valor enorme quiere decir que no se sabe.
            size: (size < 1 << 60).then_some(size),
            folder: flags & sys::RHDF_DIRECTORY != 0,
            encrypted: flags & sys::RHDF_ENCRYPTED != 0,
            redirect: header.redirect,
            target: narrow(&self.target),
        }))
    }

    fn process(&mut self, operation: c_int, entry: &Entry) -> Result<()> {
        // SAFETY: el archivo está abierto y se acaba de leer una cabecera. Sin
        // rutas de destino, la biblioteca no crea ningún archivo.
        let code =
            unsafe { sys::RARProcessFileW(self.handle, operation, ptr::null(), ptr::null()) };
        if let Some(error) = self.context.error.take() {
            return Err(error);
        }
        match code {
            sys::ERAR_SUCCESS => Ok(()),
            code => Err(self.explain(code, Some(entry))),
        }
    }

    fn explain(&mut self, code: c_int, entry: Option<&Entry>) -> Error {
        if let Some(error) = self.context.error.take() {
            return error;
        }
        let context = &self.context;
        let protected = context.password.is_some() && entry.is_none_or(|e| e.encrypted);
        let volume = context.volumes.get(context.current);
        let volume = volume.map(|v| file_name(v)).unwrap_or_default();
        match code {
            sys::ERAR_MISSING_PASSWORD => Error::NeedsPassword,
            sys::ERAR_BAD_PASSWORD => Error::WrongPassword,
            // Los RAR antiguos no saben distinguir una cosa de la otra.
            sys::ERAR_BAD_DATA if protected => Error::WrongPassword,
            sys::ERAR_EOPEN => match context.volumes.get(context.current + 1) {
                Some(next) => Error::Damaged(file_name(next)),
                None => Error::MissingVolume(format!("la que va después de {volume}")),
            },
            sys::ERAR_NO_MEMORY | ERAR_LARGE_DICT => {
                Error::Unsupported("necesita demasiada memoria".into())
            }
            sys::ERAR_UNKNOWN_FORMAT => Error::Unsupported("RAR de una versión nueva".into()),
            _ => Error::Damaged(entry.map_or(volume, |e| e.name.clone())),
        }
    }
}

impl Drop for Archive<'_> {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: es un archivo abierto por la biblioteca y se cierra una sola vez.
            unsafe { sys::RARCloseArchive(self.handle) };
        }
    }
}

/// Si es un volumen de un RAR partido y si es el primero.
pub fn volume(path: &Path) -> Option<bool> {
    let paths = [path.to_owned()];
    let progress = Progress::default();
    // Con los nombres cifrados no se puede abrir, pero un volumen suelto con
    // nombre irreconocible y además cifrado ya es mucho pedir.
    let archive = Archive::open(&paths, None, sys::RAR_OM_LIST, &progress).ok()?;
    let has = |flag| archive.flags & flag != 0;
    has(sys::ROADF_VOLUME).then(|| has(sys::ROADF_FIRSTVOLUME))
}

/// Recorre el índice de todos los volúmenes: así se sabe si falta alguno, si
/// hace falta contraseña y cuánto ocupa antes de extraer nada.
pub fn index(volumes: &[PathBuf], password: Option<&str>, progress: &Progress) -> Result<Index> {
    let mut archive = Archive::open(volumes, password, sys::RAR_OM_LIST, progress)?;
    let mut index = Index::default();
    while let Some(entry) = archive.next()? {
        progress.check()?;
        index.size = index.size.saturating_add(entry.size.unwrap_or(0));
        index.encrypted |= entry.encrypted;
        archive.process(sys::RAR_SKIP, &entry)?;
    }
    if archive.flags & sys::ROADF_VOLUME != 0 && archive.flags & sys::ROADF_FIRSTVOLUME == 0 {
        return Err(Error::MissingVolume("la primera".into()));
    }
    if index.encrypted && password.is_none_or(str::is_empty) {
        return Err(Error::NeedsPassword);
    }
    Ok(index)
}

pub fn extract(volumes: &[PathBuf], password: Option<&str>, output: &mut Output) -> Result<()> {
    let progress = output.progress;
    let mut archive = Archive::open(volumes, password, sys::RAR_OM_EXTRACT, progress)?;
    // Dónde quedó cada archivo, para los que son copia de otro.
    let mut written: HashMap<String, PathBuf> = HashMap::new();
    while let Some(entry) = archive.next()? {
        progress.check()?;
        match entry.redirect {
            0 if entry.folder => {
                output.folder(&entry.name)?;
                archive.process(sys::RAR_SKIP, &entry)?;
            }
            0 => {
                let (file, path) = output.create(&entry.name)?;
                archive.context.file = Some((file, entry.size.unwrap_or(u64::MAX)));
                let result = archive.process(sys::RAR_TEST, &entry);
                let left = archive.context.file.take().map_or(0, |(_, left)| left);
                result?;
                if entry.size.is_some() && left > 0 {
                    return Err(Error::Damaged(entry.name));
                }
                written.insert(key(&entry.name), path);
            }
            // Copia de otro archivo del comprimido, que ya se extrajo.
            4 | 5 => {
                archive.process(sys::RAR_SKIP, &entry)?;
                let source = written.get(&key(&entry.target)).cloned();
                let source = source.ok_or_else(|| Error::Damaged(entry.name.clone()))?;
                let (file, path) = output.create(&entry.name)?;
                drop(file);
                progress.advance(fs::copy(source, &path)?);
                written.insert(key(&entry.name), path);
            }
            // Enlaces a otra ruta: podrían llevar fuera de la carpeta.
            _ => {
                archive.process(sys::RAR_SKIP, &entry)?;
                output.skipped += 1;
            }
        }
    }
    Ok(())
}

fn key(name: &str) -> String {
    name.replace('\\', "/").to_lowercase()
}
