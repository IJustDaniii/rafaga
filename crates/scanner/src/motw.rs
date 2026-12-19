use std::path::Path;

/// Escribe el flujo alternativo `Zone.Identifier` para que SmartScreen y
/// Defender traten el archivo como venido de Internet.
///
/// Conviene pasar solo el origen del enlace: la ruta puede llevar tokens.
pub fn mark_of_the_web(path: &Path, origin: Option<&str>) -> std::io::Result<()> {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    let mut text = String::from("[ZoneTransfer]\r\nZoneId=3\r\n");
    if let Some(origin) = origin.filter(|o| !o.contains(['\r', '\n'])) {
        text.push_str("HostUrl=");
        text.push_str(origin);
        text.push_str("\r\n");
    }
    std::fs::write(stream, text)
}

#[cfg(test)]
mod tests {
    #[test]
    fn stream_is_written_and_content_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.exe");
        std::fs::write(&path, "contenido").unwrap();
        super::mark_of_the_web(&path, Some("https://a.test")).unwrap();
        let text = std::fs::read_to_string(dir.path().join("a.exe:Zone.Identifier")).unwrap();
        assert_eq!(
            text,
            "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://a.test\r\n"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"contenido");
    }
}
