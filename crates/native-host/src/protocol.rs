//! Mensajes y su validación. Todo lo que llega de fuera pasa por [`parse`].

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use url::Url;

/// Chrome admite más, pero ninguna petición legítima se acerca a esto.
pub const MAX_MESSAGE: usize = 512 * 1024;
const MAX_URL: usize = 32 * 1024;
const MAX_HEADER: usize = 256 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("mensaje demasiado grande")]
    TooLarge,
    #[error("mensaje mal formado")]
    Malformed,
    #[error("solo se admiten enlaces http y https")]
    BadUrl,
    #[error("la cabecera {0} no es válida")]
    BadHeader(&'static str),
    #[error("el nombre de archivo no puede llevar una ruta")]
    BadName,
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum Request {
    Ping,
    Download(Box<Download>),
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Download {
    pub url: String,
    pub referrer: Option<String>,
    pub user_agent: Option<String>,
    pub cookies: Option<String>,
    pub file_name: Option<String>,
    pub total_bytes: Option<u64>,
    pub mime: Option<String>,
}

/// Ni el enlace ni las cookies deben acabar en un registro.
impl std::fmt::Debug for Download {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Download").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Reply {
    pub fn ok() -> Self {
        Self {
            ok: true,
            error: None,
        }
    }

    pub fn error(error: impl ToString) -> Self {
        Self {
            ok: false,
            error: Some(error.to_string()),
        }
    }
}

pub fn parse(raw: &[u8]) -> Result<Request, Error> {
    if raw.len() > MAX_MESSAGE {
        return Err(Error::TooLarge);
    }
    let request: Request = serde_json::from_slice(raw).map_err(|_| Error::Malformed)?;
    if let Request::Download(download) = &request {
        validate(download)?;
    }
    Ok(request)
}

fn is_web(raw: &str) -> bool {
    raw.len() <= MAX_URL
        && Url::parse(raw)
            .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
}

fn validate(download: &Download) -> Result<(), Error> {
    if !is_web(&download.url) {
        return Err(Error::BadUrl);
    }
    if download.referrer.as_deref().is_some_and(|r| !is_web(r)) {
        return Err(Error::BadHeader("referer"));
    }
    let clean = |value: &Option<String>| {
        value
            .as_deref()
            .is_none_or(|v| v.len() <= MAX_HEADER && !v.contains(|c: char| c.is_control()))
    };
    if !clean(&download.cookies) {
        return Err(Error::BadHeader("cookie"));
    }
    if !clean(&download.user_agent) {
        return Err(Error::BadHeader("user-agent"));
    }
    if let Some(name) = &download.file_name {
        let path_like =
            name.contains(['/', '\\', ':', '\0']) || matches!(name.as_str(), "." | "..");
        if path_like || name.len() > 1024 {
            return Err(Error::BadName);
        }
    }
    Ok(())
}

/// Lee un mensaje de native messaging: longitud en 4 bytes y JSON.
/// `None` si el navegador cerró la conexión.
pub fn read_message(input: &mut impl Read) -> Result<Option<Vec<u8>>, Error> {
    let mut length = [0; 4];
    match input.read_exact(&mut length) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let length = u32::from_le_bytes(length) as usize;
    if length > MAX_MESSAGE {
        // Se comprueba antes de reservar memoria.
        return Err(Error::TooLarge);
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    Ok(Some(body))
}

pub fn write_message(output: &mut impl Write, reply: &Reply) -> Result<(), Error> {
    let body = serde_json::to_vec(reply).map_err(|_| Error::Malformed)?;
    output.write_all(&(body.len() as u32).to_le_bytes())?;
    output.write_all(&body)?;
    output.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(json: &str) -> Result<Request, Error> {
        parse(json.as_bytes())
    }

    #[test]
    fn accepts_a_normal_download() {
        let json = r#"{"type":"download","url":"https://a.test/f.zip","referrer":"https://a.test/",
            "cookies":"a=1; b=2","userAgent":"X","fileName":"f.zip","totalBytes":10,"mime":"application/zip"}"#;
        let Ok(Request::Download(download)) = check(json) else {
            panic!("rechazado");
        };
        assert_eq!(download.total_bytes, Some(10));
        assert!(!format!("{download:?}").contains("a=1"));
        assert_eq!(check(r#"{"type":"ping"}"#).unwrap(), Request::Ping);
    }

    #[test]
    fn rejects_anything_odd() {
        let url = |u: &str| check(&format!(r#"{{"type":"download","url":"{u}"}}"#));
        for bad in [
            "file:///C:/Windows/win.ini",
            "ftp://a.test/x",
            "javascript:alert(1)",
            "C:/x",
            "",
        ] {
            assert!(matches!(url(bad), Err(Error::BadUrl)), "{bad}");
        }
        let with = |extra: &str| {
            check(&format!(
                r#"{{"type":"download","url":"https://a.test/x",{extra}}}"#
            ))
        };
        for name in ["..\\\\x.exe", "C:\\\\x.exe", "../x", "/etc/x", ".."] {
            let result = with(&format!(r#""fileName":"{name}""#));
            assert!(matches!(result, Err(Error::BadName)), "{name}");
        }
        let injected = with(r#""cookies":"a=1\r\nHost: b""#);
        assert!(matches!(injected, Err(Error::BadHeader("cookie"))));
        assert!(matches!(
            with(r#""referrer":"file:///x""#),
            Err(Error::BadHeader("referer"))
        ));
        assert!(matches!(
            check(r#"{"type":"run","cmd":"calc"}"#),
            Err(Error::Malformed)
        ));
        assert!(matches!(
            parse(&vec![b' '; MAX_MESSAGE + 1]),
            Err(Error::TooLarge)
        ));
    }

    #[test]
    fn framing() {
        let mut raw = Vec::new();
        write_message(&mut raw, &Reply::error("no")).unwrap();
        let body = read_message(&mut raw.as_slice()).unwrap().unwrap();
        assert_eq!(
            serde_json::from_slice::<Reply>(&body).unwrap(),
            Reply::error("no")
        );
        assert!(read_message(&mut [].as_slice()).unwrap().is_none());
        let huge = u32::MAX.to_le_bytes();
        assert!(matches!(
            read_message(&mut huge.as_slice()),
            Err(Error::TooLarge)
        ));
    }
}
