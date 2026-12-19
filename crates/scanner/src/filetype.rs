//! Extensión frente a contenido real, y dobles extensiones.

use std::path::Path;

use crate::report::{Check, CheckId};
use crate::{extension, file_name};

/// Extensiones que comparten formato por dentro.
const FAMILIES: &[&[&str]] = &[
    &[
        "exe", "dll", "scr", "sys", "ocx", "cpl", "com", "efi", "ax", "drv", "pyd", "node", "mui",
    ],
    &[
        "zip",
        "docx",
        "docm",
        "xlsx",
        "xlsm",
        "pptx",
        "pptm",
        "odt",
        "ods",
        "odp",
        "epub",
        "jar",
        "apk",
        "xpi",
        "vsix",
        "nupkg",
        "cbz",
        "whl",
        "msix",
        "msixbundle",
        "appx",
        "appxbundle",
        "kmz",
        "3mf",
        "aab",
        "ipa",
        "mcpack",
        "mcaddon",
        "mcworld",
        "mrpack",
        "usdz",
        "xapk",
    ],
    &[
        "doc", "xls", "ppt", "msi", "msp", "msg", "dot", "xlt", "pps", "mst",
    ],
    &[
        "mp4", "m4v", "mov", "m4a", "m4b", "3gp", "heic", "heif", "avif", "f4v", "qt",
    ],
    &["mkv", "webm", "mka", "mk3d"],
    &["jpg", "jpeg", "jfif", "jpe"],
    &["tif", "tiff", "dng", "cr2", "nef", "arw"],
    &["gz", "tgz", "svgz"],
    &["bz2", "tbz2", "tbz"],
    &["xz", "txz"],
    &["zst", "tzst"],
    &["rar", "cbr"],
    &["7z", "cb7"],
    &["tar", "ova", "cbt"],
    &["ogg", "opus", "oga", "ogv", "ogx"],
    &["html", "htm", "xhtml", "mht"],
    &["xml", "svg", "rss", "xaml", "gpx", "kml", "xsd", "xsl"],
    &["pdf", "ai"],
    &["mid", "midi"],
    &["mpg", "mpeg", "vob"],
    &["wmv", "wma", "asf"],
    &["png", "apng"],
    &["mp3"],
    &["aac"],
    &["wav"],
    &["avi"],
    &["flac"],
    &["flv"],
    &["gif"],
    &["webp"],
    &["bmp"],
    &["ico"],
    &["psd"],
    &["rtf"],
    &["ttf"],
    &["otf"],
    &["woff"],
    &["woff2"],
];

/// Formatos cuya firma no falla: si no se reconoce nada, el archivo no lo es.
const STRICT: &[&str] = &[
    "exe", "zip", "pdf", "rar", "7z", "png", "jpg", "gif", "docx", "xlsx", "pptx", "msi", "gz",
];

/// Lo que Windows ejecuta con un doble clic.
const EXECUTABLE: &[&str] = &[
    "exe",
    "scr",
    "com",
    "pif",
    "bat",
    "cmd",
    "ps1",
    "psm1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "hta",
    "lnk",
    "msi",
    "msp",
    "cpl",
    "jar",
    "reg",
    "msc",
    "gadget",
    "url",
    "appref-ms",
];

/// Extensiones con las que se suele disfrazar un ejecutable.
const DECOY: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "txt", "rtf", "csv", "jpg", "jpeg",
    "png", "gif", "webp", "bmp", "mp3", "mp4", "mkv", "avi", "mov", "wav", "zip", "rar", "7z",
    "html", "htm", "epub", "iso",
];

fn family(ext: &str) -> Option<usize> {
    FAMILIES.iter().position(|f| f.contains(&ext))
}

pub fn is_executable(name: &str) -> bool {
    EXECUTABLE.contains(&extension(name).as_str())
}

/// «factura.pdf.exe», también con espacios de relleno antes del final.
pub fn double_extension(name: &str) -> Option<String> {
    let (stem, last) = name.rsplit_once('.')?;
    let inner = extension(stem);
    (is_executable(name) && DECOY.contains(&inner.as_str()))
        .then(|| format!(".{inner}.{}", last.trim().to_ascii_lowercase()))
}

pub fn check(path: &Path) -> Check {
    let id = CheckId::FileType;
    let name = file_name(path);
    if let Some(pair) = double_extension(&name) {
        return Check::danger(
            id,
            format!("Doble extensión «{pair}»: es un programa disfrazado"),
        );
    }
    let ext = extension(&name);
    let found = match infer::get_from_path(path) {
        Ok(found) => found,
        Err(error) => return Check::warning(id, format!("No se pudo leer el tipo: {error}")),
    };
    let nothing_odd = || Check::ok(id, "Nada raro en el nombre ni en el tipo");
    let Some(kind) = found else {
        return if std::fs::metadata(path).is_ok_and(|m| m.len() == 0) {
            Check::warning(id, "El archivo está vacío")
        } else if STRICT.contains(&ext.as_str()) {
            Check::warning(id, format!("No tiene el formato de un archivo .{ext}"))
        } else {
            nothing_odd()
        };
    };
    let real = kind.extension();
    let real_family = family(real);
    if ext == real || (real_family.is_some() && real_family == family(&ext)) {
        return Check::ok(id, format!("El contenido corresponde a .{ext}"));
    }
    if matches!(real, "exe" | "dll" | "elf") {
        return if DECOY.contains(&ext.as_str()) {
            Check::danger(
                id,
                format!("Dice ser .{ext}, pero por dentro es un programa"),
            )
        } else {
            Check::warning(id, "Es un programa aunque su extensión no lo diga")
        };
    }
    // Una extensión que no conocemos no contradice nada.
    if family(&ext).is_some() && real_family.is_some() {
        return Check::warning(id, format!("Dice ser .{ext}, pero su contenido es .{real}"));
    }
    nothing_odd()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::Outcome;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    /// Cabecera mínima de un ejecutable de Windows.
    fn program() -> Vec<u8> {
        let mut data = vec![0u8; 256];
        data[..2].copy_from_slice(b"MZ");
        data[0x3c] = 0x80;
        data[0x80..0x84].copy_from_slice(b"PE\0\0");
        data
    }

    fn outcome(name: &str, data: &[u8]) -> Outcome {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, data).unwrap();
        let check = check(&path);
        println!("{name}: {}", check.detail);
        check.outcome
    }

    #[test]
    fn content_against_extension() {
        let mut zip = b"PK\x03\x04\x14".to_vec();
        zip.resize(64, 0);
        assert_eq!(outcome("foto.png", PNG), Outcome::Ok);
        assert_eq!(outcome("foto.jpg", PNG), Outcome::Warning);
        assert_eq!(outcome("app.exe", &program()), Outcome::Ok);
        assert_eq!(outcome("manual.pdf", &program()), Outcome::Danger);
        assert_eq!(outcome("datos.xyz", &program()), Outcome::Warning);
        assert_eq!(outcome("libro.docx", &zip), Outcome::Ok);
        assert_eq!(outcome("roto.zip", b"esto no es un zip"), Outcome::Warning);
        let page = b"<!DOCTYPE html><html></html>";
        assert_eq!(outcome("error.zip", page), Outcome::Warning);
        assert_eq!(outcome("notas.txt", b"hola"), Outcome::Ok);
        assert_eq!(outcome("nada.txt", b""), Outcome::Warning);
    }

    #[test]
    fn double_extensions() {
        assert!(double_extension("documento.pdf.exe").is_some());
        assert!(double_extension("foto.JPG          .scr").is_some());
        assert!(double_extension("instalador.v1.2.exe").is_none());
        assert!(double_extension("datos.tar.gz").is_none());
        assert!(double_extension("app.exe").is_none());
        assert_eq!(outcome("documento.pdf.exe", &program()), Outcome::Danger);
    }
}
