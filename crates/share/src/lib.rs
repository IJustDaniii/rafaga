//! Envío directo de archivos entre contactos de Ráfaga.
//!
//! Dos PC se encuentran por su clave pública (iroh), hablan un protocolo propio
//! sobre QUIC cifrado y el receptor tira del archivo por tramos, así que puede
//! cortarse y continuar. No hay servidor propio ni límite de tamaño.

mod error;
mod identity;
mod node;
mod space;
mod store;
mod wire;

pub use error::{Error, Result};
pub use identity::load_or_create as load_identity;
pub use node::{
    Config, ContactView, Direction, Event, Fault, Host, Network, Node, Received, Share, Snapshot,
    Transfer,
};
pub use space::free as free_space;
pub use store::{Phase, Store};
pub use wire::ALPN;
