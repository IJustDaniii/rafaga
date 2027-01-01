//! Junta las partes ya descargadas: reconoce qué son, las descomprime en una
//! carpeta aparte y solo cuando todo ha salido bien la pone en su sitio.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use rafaga_core::split_extension;
use sevenz_rust2::{ArchiveEntry, ArchiveReader, Password};
use zip::result::ZipError;

use crate::chain::Chain;
use crate::error::{Error, Result};
use crate::output::{free_folder, move_into, Output, Progress, SaveError};
use crate::plan::{plan, Group, Kind};
use crate::rar;

/// Margen que se deja libre en el disco.
const SPARE: u64 = 64 * 1024 * 1024;
const SYMLINK: u32 = 0o120_000;
const FILE_TYPE: u32 = 0o170_000;

pub struct Job<'a> {
    /// Las partes, con el nombre que tenían al descargarlas.
    pub files: &'a [(String, PathBuf)],
    /// Las que ya eran del usuario, por su posición: se leen, pero no se mueven.
    pub keep: &'a HashSet<usize>,
    /// Dónde va el resultado.
    pub dest: &'a Path,
    pub name: &'a str,
    /// Carpeta provisional. No puede existir, y si algo falla se borra.
    pub work: &'a Path,
    pub password: Option<&'a str>,
    pub progress: &'a Progress,
    pub free_space: &'a (dyn Fn(&Path) -> u64 + Send + Sync),
}

#[derive(Debug)]
pub struct Joined {
    pub path: PathBuf,
    /// Archivos sueltos que pasaron a la carpeta del resultado: posición y ruta.
    pub moved: Vec<(usize, PathBuf)>,
    pub notice: Option<String>,
}

/// Qué hay que hacer con un grupo de archivos.
enum Work {
    Rar(Vec<PathBuf>),
    /// Un RAR cortado a lo bruto: hay que unirlo antes de abrirlo.
    CutRar(Vec<PathBuf>),
    SevenZip(Vec<PathBuf>),
    Zip(Vec<PathBuf>),
    /// Un archivo cortado que no es un comprimido.
    Glue(String, Vec<PathBuf>),
}

pub fn join(job: &Job) -> Result<Joined> {
    let names: Vec<String> = job.files.iter().map(|(name, _)| name.clone()).collect();
    let (works, loose) = sort_out(plan(&names)?, job)?;
    if works.is_empty() {
        if loose.iter().all(|i| job.keep.contains(i)) {
            return Err(Error::NothingToJoin);
        }
        return gather(job, &loose);
    }
    fs::create_dir_all(job.dest)?;
    // Si ya existiera, no es nuestra: falla sin tocarla.
    fs::create_dir(job.work)?;
    let with_loose = loose.iter().any(|i| !job.keep.contains(i));
    let result = extract_all(job, &works, with_loose);
    if let Err(error) = fs::remove_dir_all(job.work) {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(%error, "no se pudo borrar la carpeta provisional");
        }
    }
    let (path, mut notices) = result?;
    let moved = move_loose(job, &loose, &path, &mut notices);
    Ok(Joined {
        path,
        moved,
        notice: (!notices.is_empty()).then(|| notices.join(". ")),
    })
}

fn extract_all(job: &Job, works: &[Work], with_loose: bool) -> Result<(PathBuf, Vec<String>)> {
    let need = measure(job, works)?;
    job.progress.total.store(need, Ordering::Relaxed);
    let free = (job.free_space)(job.work);
    if free < need.saturating_add(SPARE) {
        return Err(Error::NoSpace { need, free });
    }
    let content = job.work.join("contenido");
    fs::create_dir(&content)?;
    let mut output = Output {
        root: content.clone(),
        progress: job.progress,
        renamed: 0,
        skipped: 0,
    };
    for work in works {
        extract(job, work, &mut output)?;
    }
    job.progress.check()?;
    let path = publish(job, &content, with_loose)?;
    let mut notices = Vec::new();
    if output.renamed > 0 {
        let count = output.renamed;
        notices.push(format!(
            "Archivos repetidos guardados con otro nombre: {count}"
        ));
    }
    if output.skipped > 0 {
        let count = output.skipped;
        notices.push(format!(
            "Accesos a otras carpetas que no se han creado: {count}"
        ));
    }
    Ok((path, notices))
}

/// Mira qué es cada grupo por su contenido, no solo por su nombre.
fn sort_out(groups: Vec<Group>, job: &Job) -> Result<(Vec<Work>, Vec<usize>)> {
    let mut works = Vec::new();
    let mut loose = Vec::new();
    // Volúmenes RAR con nombres que no dicen su número: valen en el orden dado.
    let mut unnamed: Vec<PathBuf> = Vec::new();
    for group in groups {
        let paths: Vec<PathBuf> = group
            .members
            .iter()
            .map(|&i| job.files[i].1.clone())
            .collect();
        match group.kind {
            Kind::SpannedZip => return Err(Error::SpannedZip),
            Kind::Rar => works.push(Work::Rar(paths)),
            Kind::Split => {
                let stem = group.name;
                // Algunos llaman `.001` a los volúmenes RAR.
                let volumes = || paths.iter().all(|p| magic(p).is_ok_and(|m| is_rar(&m)));
                works.push(match magic(&paths[0])? {
                    m if is_rar(&m) && paths.len() > 1 && volumes() => Work::Rar(paths),
                    m if is_rar(&m) => Work::CutRar(paths),
                    m if is_7z(&m) => Work::SevenZip(paths),
                    m if is_zip(&m) && has_extension(&stem, ".zip") => Work::Zip(paths),
                    _ => Work::Glue(stem, paths),
                });
            }
            Kind::Single => {
                let index = group.members[0];
                let (name, path) = &job.files[index];
                let found = magic(path)?;
                if is_rar(&found) && has_extension(name, ".rar") {
                    match rar::volume(path) {
                        Some(true) => unnamed.insert(0, path.clone()),
                        Some(false) => unnamed.push(path.clone()),
                        None => works.push(Work::Rar(paths)),
                    }
                } else if is_7z(&found) && has_extension(name, ".7z") {
                    works.push(Work::SevenZip(paths));
                } else if is_zip(&found) && has_extension(name, ".zip") {
                    works.push(Work::Zip(paths));
                } else {
                    loose.push(index);
                }
            }
        }
    }
    if !unnamed.is_empty() {
        works.push(Work::Rar(unnamed));
    }
    Ok((works, loose))
}

fn magic(path: &Path) -> Result<[u8; 8]> {
    let mut start = [0; 8];
    let mut file = File::open(path)?;
    let mut read = 0;
    while read < start.len() {
        match file.read(&mut start[read..])? {
            0 => break,
            n => read += n,
        }
    }
    Ok(start)
}

fn is_rar(magic: &[u8; 8]) -> bool {
    magic.starts_with(b"Rar!\x1A\x07")
}

fn is_7z(magic: &[u8; 8]) -> bool {
    magic.starts_with(b"7z\xBC\xAF\x27\x1C")
}

fn is_zip(magic: &[u8; 8]) -> bool {
    magic.starts_with(b"PK\x03\x04") || magic.starts_with(b"PK\x05\x06")
}

fn has_extension(name: &str, extension: &str) -> bool {
    split_extension(name).1.eq_ignore_ascii_case(extension)
}

fn title(paths: &[PathBuf]) -> String {
    let name = paths.first().and_then(|p| p.file_name());
    name.map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Cuánto sitio hará falta. De paso comprueba la contraseña que se pueda y que
/// no falten volúmenes, antes de escribir nada.
fn measure(job: &Job, works: &[Work]) -> Result<u64> {
    let mut need = 0u64;
    for work in works {
        job.progress.check()?;
        need = need.saturating_add(match work {
            Work::Rar(paths) => rar::index(paths, job.password, job.progress)?.size,
            // Unirlo y además descomprimirlo; lo que ocupe de más se verá al abrirlo.
            Work::CutRar(paths) => Chain::open(paths)?.len().saturating_mul(2),
            Work::Glue(_, paths) => Chain::open(paths)?.len(),
            Work::SevenZip(paths) => {
                let archive = open_7z(paths, job.password)?;
                let sizes = archive.archive().files.iter().map(ArchiveEntry::size);
                sizes.fold(0, u64::saturating_add)
            }
            Work::Zip(paths) => {
                let mut archive = open_zip(paths)?;
                let mut size = 0u64;
                for index in 0..archive.len() {
                    let entry = archive
                        .by_index_raw(index)
                        .map_err(|e| zip_error(e, paths, false))?;
                    if entry.encrypted() && job.password.is_none_or(str::is_empty) {
                        return Err(Error::NeedsPassword);
                    }
                    size = size.saturating_add(entry.size());
                }
                size
            }
        });
    }
    Ok(need)
}

fn extract(job: &Job, work: &Work, output: &mut Output) -> Result<()> {
    match work {
        Work::Rar(paths) => rar::extract(paths, job.password, output),
        Work::CutRar(paths) => {
            let whole = job.work.join("unido.rar");
            let mut glued = Output {
                root: job.work.to_owned(),
                progress: job.progress,
                renamed: 0,
                skipped: 0,
            };
            glue(&mut glued, "unido.rar", paths)?;
            let whole = [whole];
            rar::index(&whole, job.password, job.progress)?;
            rar::extract(&whole, job.password, output)?;
            Ok(fs::remove_file(&whole[0])?)
        }
        Work::Glue(name, paths) => glue(output, name, paths),
        Work::SevenZip(paths) => extract_7z(paths, job.password, output),
        Work::Zip(paths) => extract_zip(paths, job.password, output),
    }
}

fn glue(output: &mut Output, name: &str, paths: &[PathBuf]) -> Result<()> {
    let mut chain = Chain::open(paths)?;
    output
        .save(name, &mut chain)
        .map(drop)
        .map_err(|e| match e {
            SaveError::Read(error) => error.into(),
            SaveError::Write(error) => error,
        })
}

fn open_7z(paths: &[PathBuf], password: Option<&str>) -> Result<ArchiveReader<BufReader<Chain>>> {
    let reader = BufReader::with_capacity(256 * 1024, Chain::open(paths)?);
    let secret = password.map(Password::from).unwrap_or_default();
    let archive = ArchiveReader::new(reader, secret)
        .map_err(|e| sevenz_error(e, paths, password.is_some()))?;
    if password.is_none_or(str::is_empty) {
        let index = archive.archive();
        if (0..index.files.len()).any(|i| index.is_file_encrypted(i)) {
            return Err(Error::NeedsPassword);
        }
    }
    Ok(archive)
}

fn sevenz_error(error: sevenz_rust2::Error, paths: &[PathBuf], password: bool) -> Error {
    use sevenz_rust2::Error as E;
    match error {
        E::PasswordRequired => Error::NeedsPassword,
        E::MaybeBadPassword(_) if password => Error::WrongPassword,
        E::MaybeBadPassword(_) => Error::NeedsPassword,
        E::UnsupportedCompressionMethod(name) => Error::Unsupported(name),
        E::Unsupported(why) => Error::Unsupported(why.into_owned()),
        E::ExternalUnsupported | E::UnsupportedVersion { .. } => {
            Error::Unsupported("7z de una versión rara".into())
        }
        E::MaxMemLimited { .. } => Error::Unsupported("necesita demasiada memoria".into()),
        error => {
            tracing::debug!(%error, "7z ilegible");
            Error::Damaged(title(paths))
        }
    }
}

fn extract_7z(paths: &[PathBuf], password: Option<&str>, output: &mut Output) -> Result<()> {
    let mut archive = open_7z(paths, password)?;
    let protected = {
        let index = archive.archive();
        (0..index.files.len()).any(|i| index.is_file_encrypted(i))
    };
    // La biblioteca solo deja salir con un error suyo: el nuestro espera aquí.
    let mut failure = None;
    let result = archive.for_each_entries(|entry, reader| match save_7z(entry, reader, output) {
        Ok(()) => Ok(true),
        Err(SaveError::Read(error)) => Err(error.into()),
        Err(SaveError::Write(error)) => {
            failure = Some(error);
            Err(sevenz_rust2::Error::Other("interrumpido".into()))
        }
    });
    if let Some(error) = failure {
        return Err(error);
    }
    result.map_err(
        |error| match sevenz_error(error, paths, password.is_some()) {
            // Con otra contraseña salen datos sin sentido.
            Error::Damaged(_) if protected => Error::WrongPassword,
            error => error,
        },
    )
}

fn save_7z(
    entry: &ArchiveEntry,
    reader: &mut dyn Read,
    output: &mut Output,
) -> Result<(), SaveError> {
    if entry.is_anti_item() {
        return Ok(());
    }
    if entry.is_directory() {
        return output.folder(entry.name()).map_err(SaveError::Write);
    }
    // 7-Zip en Linux guarda el modo de Unix en la mitad alta.
    if (entry.windows_attributes() >> 16) & FILE_TYPE == SYMLINK {
        output.skipped += 1;
        return Ok(());
    }
    output.save(entry.name(), reader).map(drop)
}

type Zip = zip::ZipArchive<BufReader<Chain>>;

fn open_zip(paths: &[PathBuf]) -> Result<Zip> {
    let reader = BufReader::with_capacity(256 * 1024, Chain::open(paths)?);
    zip::ZipArchive::new(reader).map_err(|e| zip_error(e, paths, false))
}

fn zip_error(error: ZipError, paths: &[PathBuf], protected: bool) -> Error {
    match error {
        ZipError::InvalidPassword => Error::WrongPassword,
        ZipError::UnsupportedArchive(why) if why == ZipError::PASSWORD_REQUIRED => {
            Error::NeedsPassword
        }
        ZipError::UnsupportedArchive(why) => Error::Unsupported(why.to_string()),
        _ if protected => Error::WrongPassword,
        error => {
            tracing::debug!(%error, "ZIP ilegible");
            Error::Damaged(title(paths))
        }
    }
}

fn extract_zip(paths: &[PathBuf], password: Option<&str>, output: &mut Output) -> Result<()> {
    let mut archive = open_zip(paths)?;
    for index in 0..archive.len() {
        let protected = archive
            .by_index_raw(index)
            .map_err(|e| zip_error(e, paths, false))?
            .encrypted();
        let entry = match password {
            Some(password) if protected => archive.by_index_decrypt(index, password.as_bytes()),
            _ => archive.by_index(index),
        };
        let mut entry = entry.map_err(|e| zip_error(e, paths, protected))?;
        let name = entry
            .name()
            .map_err(|e| zip_error(e, paths, false))?
            .into_owned();
        if entry.is_dir() {
            output.folder(&name)?;
        } else if entry.is_symlink() {
            output.skipped += 1;
        } else {
            output.save(&name, &mut entry).map_err(|e| match e {
                SaveError::Read(_) if protected => Error::WrongPassword,
                SaveError::Read(_) => Error::Damaged(name),
                SaveError::Write(error) => error,
            })?;
        }
    }
    Ok(())
}

/// Lleva el contenido a su sitio. Si todo estaba dentro de una sola carpeta (o
/// era un solo archivo), se pone esa tal cual, sin meterla en otra.
fn publish(job: &Job, content: &Path, with_loose: bool) -> Result<PathBuf> {
    let mut entries = fs::read_dir(content)?;
    let first = entries.next().transpose()?;
    let Some(first) = first else {
        return Err(Error::Damaged(job.name.to_owned()));
    };
    let only = entries.next().is_none() && !with_loose;
    drop(entries);
    if only {
        let name = first.file_name().to_string_lossy().into_owned();
        return move_into(&first.path(), job.dest, &name);
    }
    move_into(content, job.dest, job.name)
}

/// Solo hay archivos sueltos, como un instalador con sus `.bin`: van juntos a
/// una carpeta, que es como funcionan.
fn gather(job: &Job, loose: &[usize]) -> Result<Joined> {
    fs::create_dir_all(job.dest)?;
    let path = free_folder(job.dest, job.name);
    fs::create_dir(&path)?;
    let mut notices = Vec::new();
    let moved = move_loose(job, loose, &path, &mut notices);
    Ok(Joined {
        path,
        moved,
        notice: (!notices.is_empty()).then(|| notices.join(". ")),
    })
}

/// Lo último de todo: si uno no se puede mover, se queda donde estaba.
fn move_loose(
    job: &Job,
    loose: &[usize],
    path: &Path,
    notices: &mut Vec<String>,
) -> Vec<(usize, PathBuf)> {
    let mut moved = Vec::new();
    for &index in loose {
        let (name, from) = &job.files[index];
        if job.keep.contains(&index) {
            notices.push(format!("«{name}» no es una parte y se queda donde estaba"));
            continue;
        }
        match move_into(from, path, name) {
            Ok(to) => moved.push((index, to)),
            Err(error) => {
                tracing::warn!(%error, "no se pudo mover un archivo suelto");
                notices.push(format!("«{name}» sigue en la carpeta de las partes"));
            }
        }
    }
    moved
}
