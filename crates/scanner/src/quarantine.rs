use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::file_name;

/// Mueve el archivo a `dir` con una extensión inerte, para que un doble clic
/// no lo abra. El contenido se conserva siempre.
pub fn quarantine(path: &Path, dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let name = file_name(path);
    let target = (0..10_000)
        .map(|n| match n {
            0 => dir.join(format!("{name}.cuarentena")),
            n => dir.join(format!("{name} ({n}).cuarentena")),
        })
        .find(|p| !p.exists())
        .ok_or_else(|| std::io::Error::other("la carpeta de cuarentena está llena"))?;
    if std::fs::rename(path, &target).is_err() {
        // Otro disco: el original solo se quita si la copia está completa.
        let copied = std::fs::copy(path, &target)?;
        if copied != std::fs::metadata(path)?.len() {
            return Err(std::io::Error::other("la copia quedó incompleta").into());
        }
        std::fs::remove_file(path)?;
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    #[test]
    fn moves_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let safe = dir.path().join("cuarentena");
        for text in ["uno", "dos"] {
            let path = dir.path().join("a.exe");
            std::fs::write(&path, text).unwrap();
            let moved = super::quarantine(&path, &safe).unwrap();
            assert!(!path.exists());
            assert_eq!(std::fs::read_to_string(moved).unwrap(), text);
        }
        assert_eq!(std::fs::read_dir(safe).unwrap().count(), 2);
    }
}
