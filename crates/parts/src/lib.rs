//! Descargas repartidas en varios archivos: los ordena, los descarga y los junta.

mod chain;
mod error;
mod join;
mod local;
mod output;
mod plan;
mod rar;
mod sets;

pub use error::{Error, Result};
pub use join::{join, Job, Joined};
pub use local::{find_local, LocalFile};
pub use output::Progress;
pub use plan::{plan, title, Group, Kind};
pub use sets::{Event, Host, NewSet, Part, Phase, Set, Sets, Verdict};
