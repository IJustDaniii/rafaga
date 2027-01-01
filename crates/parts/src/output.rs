//! Escribe lo que sale de un comprimido sin salirse de su carpeta ni pisar nada.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rafaga_core::{numbered, sanitize_file_name};

use crate::error::{Error, Result};

const BUFFER: usize = 512 * 1024;

/// Por dónde va y si hay que parar. Se lee desde otros hilos.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub cancelled: AtomicBool,
}

impl Progress {
    pub fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    pub fn advance(&self, bytes: u64) {
        self.done.fetch_add(bytes, Ordering::Relaxed);
    }
}

pub struct Output<'a> {
    pub root: PathBuf,
    pub progress: &'a Progress,
    /// Archivos que ya existían con ese nombre y se guardaron numerados.
    pub renamed: u32,
    /// Enlaces a otros archivos, que no se crean.
    pub skipped: u32,
}

impl Output<'_> {
    /// Ruta de `name` dentro de la carpeta.
    fn resolve(&self, name: &str) -> Result<PathBuf> {
        let mut path = self.root.clone();
        for part in name.split(['/', '\\']) {
            match part.trim() {
                "" | "." => {}
                ".." => return Err(Error::Unsafe(name.to_owned())),
                part => path.push(sanitize_file_name(part)),
            }
        }
        Ok(path)
    }

    pub fn folder(&self, name: &str) -> Result<()> {
        Ok(fs::create_dir_all(self.resolve(name)?)?)
    }

    pub fn create(&mut self, name: &str) -> Result<(File, PathBuf)> {
        let path = self.resolve(name)?;
        let (Some(parent), Some(file)) = (path.parent(), path.file_name()) else {
            return Err(Error::Unsafe(name.to_owned()));
        };
        if path == self.root {
            return Err(Error::Unsafe(name.to_owned()));
        }
        fs::create_dir_all(parent)?;
        let (created, path, tries) = create_new(parent, &file.to_string_lossy())?;
        self.renamed += u32::from(tries > 0);
        Ok((created, path))
    }

    /// Guarda en `name` todo lo que dé `reader`. Un error de lectura significa
    /// que el comprimido está mal; uno de escritura, que el disco no puede.
    pub fn save(&mut self, name: &str, reader: &mut dyn Read) -> Result<u64, SaveError> {
        let (mut file, _) = self.create(name).map_err(SaveError::Write)?;
        let mut buffer = vec![0; BUFFER];
        let mut total = 0;
        loop {
            self.progress.check().map_err(SaveError::Write)?;
            let read = match reader.read(&mut buffer) {
                Ok(0) => return Ok(total),
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(SaveError::Read(error)),
            };
            file.write_all(&buffer[..read])
                .map_err(|e| SaveError::Write(e.into()))?;
            total += read as u64;
            self.progress.advance(read as u64);
        }
    }
}

pub enum SaveError {
    Read(io::Error),
    Write(Error),
}

/// Crea un archivo que no existía: si el nombre está cogido, le pone un número.
pub fn create_new(dir: &Path, name: &str) -> Result<(File, PathBuf, u32)> {
    let mut tries = 0;
    loop {
        let path = dir.join(numbered(name, tries));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((file, path, tries)),
            // Si hay una carpeta con ese nombre, Windows dice «acceso denegado».
            Err(_) if path.exists() => tries += 1,
            Err(error) => return Err(error.into()),
        }
    }
}

/// Mueve `from` a `dir` con el nombre `name`, sin pisar lo que ya haya.
pub fn move_into(from: &Path, dir: &Path, name: &str) -> Result<PathBuf> {
    if !from.is_dir() {
        // El archivo vacío reserva el nombre: lo único que se sustituye es eso.
        let (_, path, _) = create_new(dir, name)?;
        if let Err(error) = fs::rename(from, &path) {
            let _ = fs::remove_file(&path);
            return Err(error.into());
        }
        return Ok(path);
    }
    let path = free_folder(dir, name);
    fs::rename(from, &path)?;
    Ok(path)
}

/// Una ruta que no existe todavía dentro de `dir`.
pub fn free_folder(dir: &Path, name: &str) -> PathBuf {
    let mut tries = 1;
    let mut path = dir.join(name);
    while path.exists() {
        path = dir.join(format!("{name} ({tries})"));
        tries += 1;
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_stay_inside_and_nothing_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let progress = Progress::default();
        let mut output = Output {
            root: dir.path().join("dentro"),
            progress: &progress,
            renamed: 0,
            skipped: 0,
        };
        for bad in ["../fuera.txt", r"a\..\..\fuera.txt", "", "/", "./"] {
            assert!(matches!(output.create(bad), Err(Error::Unsafe(_))), "{bad}");
        }
        for (name, expected) in [
            ("/etc/passwd", r"etc\passwd"),
            (r"C:\Windows\a.dll", r"C_\Windows\a.dll"),
            ("nota.txt:oculto", "nota.txt_oculto"),
            ("datos/CON", r"datos\_CON"),
            ("a.txt", "a.txt"),
            ("A.TXT", "A (1).TXT"),
            ("datos", "datos (1)"),
        ] {
            let (_, path) = output.create(name).unwrap();
            assert_eq!(path, output.root.join(expected), "{name}");
        }
        assert_eq!(output.renamed, 2);
        assert!(!dir.path().join("fuera.txt").exists());
    }

    #[test]
    fn moving_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::write(at("a.txt"), "viejo").unwrap();
        fs::write(at("nuevo"), "nuevo").unwrap();
        let moved = move_into(&at("nuevo"), dir.path(), "a.txt").unwrap();
        assert_eq!(moved, at("a (1).txt"));
        assert_eq!(fs::read(at("a.txt")).unwrap(), b"viejo");
        assert_eq!(fs::read(moved).unwrap(), b"nuevo");
        fs::create_dir(at("v1.2")).unwrap();
        fs::create_dir(at("x")).unwrap();
        assert_eq!(
            move_into(&at("x"), dir.path(), "v1.2").unwrap(),
            at("v1.2 (1)")
        );
    }
}
