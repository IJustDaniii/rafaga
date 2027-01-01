//! Partes que ya están en el PC. Solo se leen: nunca se mueven ni se borran.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::{Error, Result};
use crate::plan::{companions, plan};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LocalFile {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
}

/// Comprueba un archivo elegido por el usuario.
pub(crate) fn open_local(path: &Path) -> Result<LocalFile> {
    let missing = || Error::NoFile(path.display().to_string());
    let name = path.file_name().and_then(|n| n.to_str());
    let name = name.ok_or_else(missing)?.to_owned();
    let data = fs::metadata(path).map_err(|_| missing())?;
    if !path.is_absolute() || !data.is_file() {
        return Err(missing());
    }
    Ok(LocalFile {
        path: path.to_owned(),
        name,
        size: data.len(),
    })
}

/// Los archivos elegidos y las demás partes que haya junto a ellos, en orden.
pub fn find_local(chosen: &[PathBuf]) -> Result<Vec<LocalFile>> {
    let mut files: Vec<LocalFile> = Vec::new();
    let mut folders: Vec<&Path> = Vec::new();
    for path in chosen {
        let file = open_local(path)?;
        if !files.iter().any(|f| f.path == file.path) {
            files.push(file);
        }
        folders.extend(path.parent().filter(|dir| !folders.contains(dir)));
    }
    for folder in folders {
        let here: HashSet<&Path> = files.iter().map(|f| f.path.as_path()).collect();
        let others: Vec<LocalFile> = fs::read_dir(folder)?
            .filter_map(|entry| open_local(&entry.ok()?.path()).ok())
            .filter(|file| !here.contains(file.path.as_path()))
            .collect();
        let names = |list: &[LocalFile]| list.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
        let found = companions(&names(&files), &names(&others));
        files.extend(found.into_iter().map(|i| others[i].clone()));
    }
    let names: Vec<String> = files.iter().map(|f| f.name.clone()).collect();
    // Si falta alguna, lo dice la ventana con todas las casillas a la vista.
    Ok(match plan(&names) {
        Ok(groups) => {
            let order = groups.iter().flat_map(|g| &g.members);
            order.map(|&i| files[i].clone()).collect()
        }
        Err(_) => files,
    })
}
