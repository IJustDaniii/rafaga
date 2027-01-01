//! Motor de descargas de Ráfaga.
//!
//! No depende de ninguna interfaz: se maneja con [`Manager`] y se observa a
//! través del canal que devuelve [`Manager::subscribe`].

mod engine;
mod error;
mod filename;
mod http;
mod limiter;
mod manager;
mod mega;
mod pacer;
mod ranges;
mod secret;
mod state;
mod writer;

pub use engine::{Bottleneck, Completed, Destination, EngineConfig, Job, Progress};
pub use error::{Error, Result};
pub use filename::{numbered, sanitize_file_name, split_extension, Category};
pub use http::{build_client, probe, Expectation, RemoteInfo, RequestHeaders};
pub use limiter::RateLimiter;
pub use manager::{AddRequest, Download, Event, Manager, Settings, Status};
pub use mega::Found;
pub use secret::{open as unseal, seal};
pub use state::write_atomic;

/// Piezas de bajo nivel que usan los tests de integración y el benchmark.
pub mod raw {
    pub use crate::engine::{run, EngineContext, EngineEvent};
    pub use crate::state::{part_path, state_path};
}
