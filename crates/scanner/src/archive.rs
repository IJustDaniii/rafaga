//! Busca programas dentro de comprimidos leyendo solo el índice.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use crate::filetype::{double_extension, is_executable};
use crate::report::{Check, CheckId};
use crate::{extension, file_name};

const MAX_ENTRIES: usize = 200_000;
/// En un comprimido grande el `.js` es lo normal; en uno con dos o tres
/// archivos es una forma clásica de colar un script.
const FEW: usize = 3;

struct Listing {
    names: Vec<String>,
    encrypted: bool,
}

/// El índice no se puede leer: está cifrado o dañado.
struct Locked;

/// `None` si no es un comprimido.
pub fn check(path: &Path) -> Option<Check> {
    let id = CheckId::Archive;
    let mut magic = [0u8; 8];
    let read = File::open(path)
        .and_then(|mut f| f.read(&mut magic))
        .unwrap_or(0);
    let magic = &magic[..read];
    let listing = if magic.starts_with(b"PK") {
        // Office, APK y similares también son ZIP, pero no se abren como carpeta.
        if !matches!(extension(&file_name(path)).as_str(), "zip" | "cbz" | "") {
            return None;
        }
        list_zip(path)
    } else if magic.starts_with(b"7z\xBC\xAF\x27\x1C") {
        // El primer trozo de un archivo cortado (`.7z.001`): el índice está en el último.
        let extension = extension(&file_name(path));
        if !extension.is_empty() && extension.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        list_7z(path)
    } else if magic.starts_with(b"Rar!\x1A\x07") {
        list_rar(path)
    } else {
        return None;
    };
    Some(match listing {
        Ok(listing) => judge(id, &listing),
        Err(Locked) => Check::warning(
            id,
            "El comprimido está cifrado o dañado: no se puede ver qué contiene",
        ),
    })
}

fn judge(id: CheckId, listing: &Listing) -> Check {
    let names = &listing.names;
    if let Some(bad) = names.iter().find(|n| double_extension(n).is_some()) {
        return Check::danger(
            id,
            format!("Contiene un programa disfrazado: {}", short(bad)),
        );
    }
    let escapes = |n: &&String| n.split(['/', '\\']).any(|part| part == "..") || n.contains(":\\");
    if let Some(bad) = names.iter().find(escapes) {
        return Check::danger(
            id,
            format!("Intenta escribir fuera de su carpeta: {}", short(bad)),
        );
    }
    let risky: Vec<&String> = names.iter().filter(|n| is_risky(n, names.len())).collect();
    if let Some(first) = risky.first() {
        let others = match risky.len() - 1 {
            0 => String::new(),
            1 => " y otro más".into(),
            n => format!(" y otros {n}"),
        };
        return Check::warning(
            id,
            format!("Contiene programas o scripts: {}{others}", short(first)),
        );
    }
    if listing.encrypted {
        return Check::warning(
            id,
            "Está protegido con contraseña: los antivirus no ven su contenido",
        );
    }
    Check::ok(
        id,
        format!("Sin programas entre sus {} elementos", names.len()),
    )
}

/// Si conviene mirar de cerca un archivo que va con otros, `total` en conjunto.
pub fn is_risky(name: &str, total: usize) -> bool {
    let common = matches!(extension(name).as_str(), "js" | "url" | "jar");
    is_executable(name) && (!common || total <= FEW)
}

fn short(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or(name);
    match last.char_indices().nth(60) {
        Some((cut, _)) => format!("{}…", &last[..cut]),
        None => last.to_string(),
    }
}

fn list_zip(path: &Path) -> Result<Listing, Locked> {
    let file = File::open(path).map_err(|_| Locked)?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).map_err(|_| Locked)?;
    let mut encrypted = false;
    let mut names = Vec::new();
    for index in 0..zip.len().min(MAX_ENTRIES) {
        let entry = zip.by_index_raw(index).map_err(|_| Locked)?;
        encrypted |= entry.encrypted();
        names.push(String::from_utf8_lossy(entry.name_raw()).into_owned());
    }
    Ok(Listing { names, encrypted })
}

fn list_7z(path: &Path) -> Result<Listing, Locked> {
    let archive = sevenz_rust2::Archive::open(path).map_err(|_| Locked)?;
    let names = archive
        .files
        .iter()
        .take(MAX_ENTRIES)
        .map(|f| f.name().to_string())
        .collect();
    Ok(Listing {
        names,
        encrypted: false,
    })
}

fn list_rar(path: &Path) -> Result<Listing, Locked> {
    let archive = unrar::Archive::new(path)
        .open_for_listing()
        .map_err(|_| Locked)?;
    let mut names = Vec::new();
    let mut encrypted = false;
    for entry in archive.take(MAX_ENTRIES) {
        let entry = match entry {
            Ok(entry) => entry,
            // Un volumen suelto: lo que sigue está en otro archivo.
            Err(error) if error.code == unrar::error::Code::EOpen => break,
            Err(_) => return Err(Locked),
        };
        encrypted |= entry.is_encrypted();
        names.push(entry.filename.to_string_lossy().into_owned());
    }
    Ok(Listing { names, encrypted })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::Outcome;
    use std::io::Write;

    fn outcome(names: &[&str]) -> Outcome {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zip");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for name in names {
            zip.start_file(*name, stored).unwrap();
            zip.write_all(b"hola").unwrap();
        }
        zip.finish().unwrap();
        check(&path).unwrap().outcome
    }

    #[test]
    fn zip_contents() {
        assert_eq!(outcome(&["a.txt", "b/c.png"]), Outcome::Ok);
        assert_eq!(outcome(&["a.txt", "bin/setup.exe"]), Outcome::Warning);
        assert_eq!(outcome(&["acceso.lnk"]), Outcome::Warning);
        assert_eq!(outcome(&["factura.pdf.js"]), Outcome::Danger);
        assert_eq!(outcome(&["../../inicio.bat"]), Outcome::Danger);
        assert_eq!(outcome(&["factura.js"]), Outcome::Warning);
        assert_eq!(
            outcome(&["index.html", "a.js", "b.css", "c.js"]),
            Outcome::Ok
        );
    }

    #[test]
    fn broken_zip_is_suspicious() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zip");
        std::fs::write(&path, b"PK\x03\x04 esto no sigue").unwrap();
        assert_eq!(check(&path).unwrap().outcome, Outcome::Warning);
        std::fs::write(&path, b"texto").unwrap();
        assert!(check(&path).is_none());
    }

    #[test]
    fn sevenz_and_rar_contents() {
        let dir = tempfile::tempdir().unwrap();
        for (name, expected) in [("nota.txt", Outcome::Ok), ("setup.exe", Outcome::Warning)] {
            for (file, data) in [
                ("a.7z", stored_7z(name, b"hola")),
                ("a.rar", stored_rar(name, b"hola")),
            ] {
                let path = dir.path().join(file);
                std::fs::write(&path, data).unwrap();
                assert_eq!(check(&path).unwrap().outcome, expected, "{file}: {name}");
            }
        }
    }

    #[test]
    fn a_loose_volume_is_not_broken() {
        let volumes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../parts/tests/datos");
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "nuevos/Juego.part1.rar",
            "nuevos/Juego.part2.rar",
            "nuevos/Juego.part3.rar",
            "viejos/Juego.r00",
        ] {
            let path = dir.path().join(name.replace('/', "-"));
            std::fs::copy(volumes.join(name), &path).unwrap();
            let check = check(&path).unwrap();
            assert_eq!(check.outcome, Outcome::Ok, "{name}: {}", check.detail);
        }
        assert!(check(&volumes.join("siete/Juego.7z.001")).is_none());
    }

    /// 7z sin comprimir, montado a mano: cabecera, datos e índice.
    fn stored_7z(name: &str, data: &[u8]) -> Vec<u8> {
        let utf16: Vec<u8> = name
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        let size = data.len() as u8;
        let mut index = vec![1, 4, 6, 0, 1, 9, size, 0];
        index.extend([7, 11, 1, 0, 1, 1, 0, 12, size, 0]);
        index.extend([8, 10, 1]);
        index.extend(crc32(data).to_le_bytes());
        index.extend([0, 0, 5, 1, 17, utf16.len() as u8 + 1, 0]);
        index.extend(&utf16);
        index.extend([0, 0]);
        let mut start = Vec::new();
        start.extend((data.len() as u64).to_le_bytes());
        start.extend((index.len() as u64).to_le_bytes());
        start.extend(crc32(&index).to_le_bytes());
        let mut out = b"7z\xBC\xAF\x27\x1C\0\x04".to_vec();
        out.extend(crc32(&start).to_le_bytes());
        out.extend(start);
        out.extend(data);
        out.extend(index);
        out
    }

    /// RAR 4 sin comprimir, montado a mano.
    fn stored_rar(name: &str, data: &[u8]) -> Vec<u8> {
        let block = |kind: u8, flags: u16, body: &[u8]| {
            let mut head = vec![kind];
            head.extend(flags.to_le_bytes());
            head.extend((7 + body.len() as u16).to_le_bytes());
            head.extend(body);
            let mut out = (crc32(&head) as u16).to_le_bytes().to_vec();
            out.extend(head);
            out
        };
        let mut file = Vec::new();
        file.extend((data.len() as u32).to_le_bytes());
        file.extend((data.len() as u32).to_le_bytes());
        file.push(2);
        file.extend(crc32(data).to_le_bytes());
        file.extend([0, 0, 0x21, 0x58, 20, 0x30]);
        file.extend((name.len() as u16).to_le_bytes());
        file.extend(0x20u32.to_le_bytes());
        file.extend(name.as_bytes());
        let mut out = b"Rar!\x1A\x07\0".to_vec();
        out.extend(block(0x73, 0, &[0; 6]));
        out.extend(block(0x74, 0x8000, &file));
        out.extend(data);
        out.extend(block(0x7B, 0x4000, &[]));
        out
    }

    fn crc32(data: &[u8]) -> u32 {
        !data.iter().fold(!0u32, |mut crc, &byte| {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
            }
            crc
        })
    }
}
