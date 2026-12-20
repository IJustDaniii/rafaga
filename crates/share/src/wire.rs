//! Mensajes de control del protocolo `rafaga/enviar/1`: longitud (u32, big endian)
//! seguida de JSON. Los datos del archivo van aparte, sin formato.

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::error::{net, Error, Result};

pub const ALPN: &[u8] = b"rafaga/enviar/1";
/// Tamaño máximo de cualquier mensaje de control.
pub const MAX_CONTROL: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Msg {
    /// Primer mensaje de quien usa una invitación.
    Invite {
        token: String,
        name: String,
    },
    InviteOk {
        name: String,
    },
    /// Oferta de archivo. `mtime` en milisegundos desde 1970.
    Offer {
        offer: u64,
        name: String,
        size: u64,
        mtime: u64,
        /// Cómo se llama ahora quien ofrece; así los contactos ven el nombre al día.
        #[serde(default)]
        from: String,
    },
    /// Respuesta a la oferta; `done` si el archivo ya se recibió entero.
    Answer {
        accept: bool,
        done: bool,
    },
    /// El receptor pide el archivo desde `start`.
    Get {
        offer: u64,
        start: u64,
    },
    /// Cabecera de la respuesta a `Get`: tamaño total; los bytes de `start` al final siguen.
    Data {
        size: u64,
    },
    /// El original ya no es el que se ofreció.
    Changed,
    /// El emisor ya no ofrece ese archivo.
    Gone,
    /// El receptor ha recibido todo y pide el SHA-256.
    Fin {
        offer: u64,
    },
    FinOk {
        sha256: String,
    },
    /// Resultado de la comparación, dicho por el receptor.
    Verified {
        ok: bool,
    },
    Cancel {
        offer: u64,
        by_sender: bool,
    },
    Refused {
        reason: String,
    },
}

pub async fn write_msg<W: AsyncWrite + Unpin>(out: &mut W, msg: &Msg) -> Result<()> {
    let body = serde_json::to_vec(msg)?;
    if body.len() > MAX_CONTROL {
        return Err(Error::Protocol);
    }
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(&body);
    out.write_all(&frame).await.map_err(net)
}

pub async fn read_msg<R: AsyncRead + Unpin>(input: &mut R) -> Result<Msg> {
    let mut head = [0u8; 4];
    input.read_exact(&mut head).await.map_err(net)?;
    let len = u32::from_be_bytes(head) as usize;
    if len == 0 || len > MAX_CONTROL {
        return Err(Error::Protocol);
    }
    let mut body = vec![0u8; len];
    input.read_exact(&mut body).await.map_err(net)?;
    Ok(serde_json::from_slice(&body)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn roundtrip_and_size_limit() {
        let (mut a, mut b) = tokio::io::duplex(64 * 1024);
        let msg = Msg::Offer {
            offer: 7,
            name: "a.zip".into(),
            size: 3_400_000_000,
            mtime: 1,
            from: "Dani".into(),
        };
        write_msg(&mut a, &msg).await.unwrap();
        assert_eq!(read_msg(&mut b).await.unwrap(), msg);

        // Un emisor hostil anuncia 1 GB de control: se corta sin reservar nada.
        a.write_all(&(1u32 << 30).to_be_bytes()).await.unwrap();
        assert!(matches!(read_msg(&mut b).await, Err(Error::Protocol)));
        let big = Msg::Refused {
            reason: "x".repeat(MAX_CONTROL),
        };
        assert!(write_msg(&mut a, &big).await.is_err());
    }

    #[tokio::test]
    async fn garbage_is_rejected() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        a.write_all(&5u32.to_be_bytes()).await.unwrap();
        a.write_all(b"nada!").await.unwrap();
        assert!(matches!(read_msg(&mut b).await, Err(Error::Protocol)));
    }
}
