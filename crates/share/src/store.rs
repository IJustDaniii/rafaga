//! Lo que Ráfaga recuerda del envío entre reinicios: contactos, invitaciones y envíos.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

/// En qué punto está un envío, visto desde quien lo mira.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// El otro no está conectado: se reintenta mientras Ráfaga siga abierta.
    Offline,
    /// Oferta enviada, sin respuesta todavía.
    Awaiting,
    /// Oferta recibida, a la espera de que el usuario decida.
    Pending,
    /// Los datos están viajando.
    Active,
    Done,
    Rejected,
    Failed,
    Cancelled,
}

impl Phase {
    pub fn is_final(self) -> bool {
        matches!(
            self,
            Self::Done | Self::Rejected | Self::Failed | Self::Cancelled
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contact {
    pub id: String,
    pub name: String,
    pub added: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InviteRec {
    pub token: String,
    pub expires: u64,
    pub used_by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutRec {
    pub offer: u64,
    pub peer: String,
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub mtime: u64,
    pub phase: Phase,
    pub error: Option<String>,
    pub created: u64,
    pub finished: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InRec {
    pub offer: u64,
    pub peer: String,
    pub name: String,
    pub size: u64,
    pub mtime: u64,
    pub phase: Phase,
    pub error: Option<String>,
    /// Dónde acabará el archivo y su parcial (`<destino>.part`), una vez aceptado.
    pub target: Option<PathBuf>,
    /// Bytes ya escritos, siempre desde el principio y sin huecos.
    pub received: u64,
    /// Estado interno del SHA-256 hasta `received`.
    pub hash_state: String,
    pub created: u64,
    pub finished: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Data {
    pub name: String,
    pub contacts: Vec<Contact>,
    pub invites: Vec<InviteRec>,
    pub outgoing: Vec<OutRec>,
    pub incoming: Vec<InRec>,
}

impl Data {
    pub fn contact(&self, id: &str) -> Option<&Contact> {
        self.contacts.iter().find(|c| c.id == id)
    }

    pub fn out_mut(&mut self, offer: u64) -> Option<&mut OutRec> {
        self.outgoing.iter_mut().find(|o| o.offer == offer)
    }

    pub fn in_mut(&mut self, peer: &str, offer: u64) -> Option<&mut InRec> {
        self.incoming
            .iter_mut()
            .find(|i| i.offer == offer && i.peer == peer)
    }
}

pub struct Store {
    path: PathBuf,
    data: Mutex<Data>,
}

impl Store {
    pub fn open(path: &Path) -> Arc<Self> {
        let data = match std::fs::read(path) {
            Ok(raw) => serde_json::from_slice(&raw).unwrap_or_else(|error| {
                tracing::error!(%error, "datos de envío ilegibles; se aparta una copia");
                let _ = std::fs::rename(path, path.with_extension("dañado.json"));
                Data::default()
            }),
            Err(_) => Data::default(),
        };
        Arc::new(Self {
            path: path.to_owned(),
            data: Mutex::new(data),
        })
    }

    pub fn read<R>(&self, f: impl FnOnce(&Data) -> R) -> R {
        f(&self.data.lock())
    }

    /// Cambia y guarda.
    pub fn edit<R>(&self, f: impl FnOnce(&mut Data) -> R) -> R {
        let result = f(&mut self.data.lock());
        self.save();
        result
    }

    /// Cambia sin guardar: para el avance, que se guarda cada pocos segundos.
    pub fn edit_quiet<R>(&self, f: impl FnOnce(&mut Data) -> R) -> R {
        f(&mut self.data.lock())
    }

    pub fn save(&self) {
        let json = match serde_json::to_vec(&*self.data.lock()) {
            Ok(json) => json,
            Err(error) => {
                tracing::error!(%error, "no se pudo preparar el guardado de envíos");
                return;
            }
        };
        if let Err(error) = rafaga_core::write_atomic(&self.path, &json) {
            tracing::error!(%error, "no se pudieron guardar los envíos");
        }
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}
