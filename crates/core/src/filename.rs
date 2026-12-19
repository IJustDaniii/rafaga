use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use url::Url;

const FALLBACK: &str = "descarga";
const MAX_LEN: usize = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Video,
    Audio,
    Image,
    Document,
    Archive,
    Program,
}

impl Category {
    pub fn of(file_name: &str) -> Option<Self> {
        let ext = file_name.rsplit_once('.')?.1.to_ascii_lowercase();
        Some(match ext.as_str() {
            "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" | "m4v" | "flv" | "ts" => Self::Video,
            "mp3" | "flac" | "wav" | "ogg" | "opus" | "m4a" | "aac" | "wma" => Self::Audio,
            "jpg" | "jpeg" | "png" | "gif" | "webp" | "avif" | "svg" | "bmp" | "tif" | "tiff"
            | "psd" | "heic" => Self::Image,
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp"
            | "txt" | "rtf" | "csv" | "epub" | "md" => Self::Document,
            "zip" | "rar" | "7z" | "tar" | "gz" | "xz" | "bz2" | "zst" | "tgz" | "iso" => {
                Self::Archive
            }
            "exe" | "msi" | "msix" | "appx" | "msixbundle" | "apk" | "bat" | "cmd" | "ps1" => {
                Self::Program
            }
            _ => return None,
        })
    }
}

/// Deja el nombre en algo que Windows acepta y que no puede salir de su carpeta.
pub fn sanitize_file_name(raw: &str) -> String {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = last
        .chars()
        .filter(|c| !c.is_control() && !is_invisible(*c))
        .map(|c| if r#"<>:"|?*"#.contains(c) { '_' } else { c })
        .collect();
    let mut name = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    if name.is_empty() {
        return FALLBACK.into();
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix)
            .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"))
    };
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT")
    {
        name.insert(0, '_');
    }
    if name.chars().count() > MAX_LEN {
        let (stem, ext) = split_extension(&name);
        let keep = MAX_LEN.saturating_sub(ext.chars().count());
        name = stem.chars().take(keep).chain(ext.chars()).collect();
    }
    name
}

/// Marcas de dirección y caracteres de ancho cero: sirven para disfrazar
/// «exe.pdf» de «fdp.exe», así que nunca llegan al nombre final.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

/// Separa `nombre` y `.ext` (con el punto). Las extensiones largas no cuentan.
pub fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 12 => name.split_at(i),
        _ => (name, ""),
    }
}

pub fn numbered(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_string();
    }
    let (stem, ext) = split_extension(name);
    format!("{stem} ({n}){ext}")
}

pub fn from_response(
    disposition: Option<&[u8]>,
    final_url: &Url,
    original_url: &Url,
    content_type: Option<&str>,
) -> String {
    let named = disposition
        .map(|raw| match std::str::from_utf8(raw) {
            Ok(text) => text.to_string(),
            // Los servidores antiguos mandan el nombre en Latin-1.
            Err(_) => raw.iter().map(|&b| b as char).collect(),
        })
        .and_then(|text| from_disposition(&text))
        .or_else(|| from_url(final_url).filter(|n| !split_extension(n).1.is_empty()))
        .or_else(|| from_url(original_url).filter(|n| !split_extension(n).1.is_empty()))
        .or_else(|| from_url(final_url))
        .or_else(|| from_url(original_url))
        .unwrap_or_else(|| FALLBACK.into());
    let name = sanitize_file_name(&named);
    if split_extension(&name).1.is_empty() {
        if let Some(ext) = content_type.and_then(extension_for) {
            return format!("{name}.{ext}");
        }
    }
    name
}

fn from_url(url: &Url) -> Option<String> {
    let segment = url.path_segments()?.rfind(|s| !s.is_empty())?;
    Some(percent_decode_str(segment).decode_utf8_lossy().into_owned())
}

fn from_disposition(value: &str) -> Option<String> {
    let mut plain = None;
    for (key, value) in parameters(value) {
        match key.as_str() {
            // `filename*` (RFC 5987) manda sobre `filename`.
            "filename*" => {
                let mut parts = value.splitn(3, '\'');
                let charset = parts.next().unwrap_or("").to_ascii_lowercase();
                let encoded = parts.nth(1)?;
                let bytes: Vec<u8> = percent_decode_str(encoded).collect();
                let decoded = if charset == "iso-8859-1" {
                    bytes.iter().map(|&b| b as char).collect()
                } else {
                    String::from_utf8_lossy(&bytes).into_owned()
                };
                if !decoded.is_empty() {
                    return Some(decoded);
                }
            }
            "filename" if !value.is_empty() => {
                let decoded = percent_decode_str(&value).decode_utf8();
                plain = Some(decoded.map_or(value.clone(), |d| d.into_owned()));
            }
            _ => {}
        }
    }
    plain
}

/// Parámetros `clave=valor` separados por `;`, respetando las comillas.
fn parameters(value: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut chars = value.chars().peekable();
    while chars.peek().is_some() {
        let mut key = String::new();
        let mut has_value = false;
        for c in chars.by_ref() {
            match c {
                '=' => {
                    has_value = true;
                    break;
                }
                ';' => break,
                _ => key.push(c),
            }
        }
        if !has_value {
            continue;
        }
        let mut text = String::new();
        let mut quoted = false;
        while let Some(c) = chars.next() {
            match c {
                '"' => quoted = !quoted,
                '\\' if quoted => text.extend(chars.next()),
                ';' if !quoted => break,
                _ => text.push(c),
            }
        }
        out.push((key.trim().to_ascii_lowercase(), text.trim().to_string()));
    }
    out
}

fn extension_for(content_type: &str) -> Option<&'static str> {
    let mime = content_type.split(';').next()?.trim().to_ascii_lowercase();
    Some(match mime.as_str() {
        "application/pdf" => "pdf",
        "application/zip" | "application/x-zip-compressed" => "zip",
        "application/x-7z-compressed" => "7z",
        "application/vnd.rar" | "application/x-rar-compressed" => "rar",
        "application/gzip" | "application/x-gzip" => "gz",
        "application/x-msdownload" | "application/vnd.microsoft.portable-executable" => "exe",
        "application/x-msi" => "msi",
        "application/json" => "json",
        "text/html" => "html",
        "text/plain" => "txt",
        "text/csv" => "csv",
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/x-matroska" => "mkv",
        "audio/mpeg" => "mp3",
        "audio/flac" => "flac",
        "audio/ogg" => "ogg",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(disposition: Option<&str>, url: &str) -> String {
        let url = Url::parse(url).unwrap();
        from_response(disposition.map(str::as_bytes), &url, &url, None)
    }

    #[test]
    fn disposition_wins_over_url() {
        let url = "https://x.test/a/b.zip?token=1";
        assert_eq!(
            name(Some("attachment; filename=\"mi; foto.png\""), url),
            "mi; foto.png"
        );
        assert_eq!(
            name(
                Some("attachment; filename=a.txt; filename*=UTF-8''a%C3%B1o.txt"),
                url
            ),
            "año.txt"
        );
        assert_eq!(name(Some("inline"), url), "b.zip");
        assert_eq!(name(None, "https://x.test/mi%20libro.pdf"), "mi libro.pdf");
        assert_eq!(name(None, "https://x.test/"), "descarga");
    }

    #[test]
    fn names_cannot_escape_or_deceive() {
        assert_eq!(sanitize_file_name(r"..\..\Windows\evil.exe"), "evil.exe");
        assert_eq!(sanitize_file_name("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_file_name("con.txt"), "_con.txt");
        assert_eq!(sanitize_file_name("a:b?.txt. "), "a_b_.txt");
        assert_eq!(sanitize_file_name("foto\u{202E}gpj.exe"), "fotogpj.exe");
        assert_eq!(sanitize_file_name(".."), "descarga");
        assert!(sanitize_file_name(&format!("{}.zip", "a".repeat(400))).ends_with("a.zip"));
    }

    #[test]
    fn numbering_keeps_extension() {
        assert_eq!(numbered("a.tar.gz", 2), "a.tar (2).gz");
        assert_eq!(numbered("a", 1), "a (1)");
    }
}
