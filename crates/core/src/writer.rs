//! Hilo único que escribe en disco y calcula el SHA-256 de una descarga.
//!
//! Los trozos llegan desordenados pero el hash exige orden. Lo adelantado se
//! guarda en memoria hasta un tope; solo si se supera (una conexión muy lenta
//! frente a las demás) se relee de disco el tramo que no cupo.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD, Engine};
use bytes::Bytes;
use sha2::digest::common::hazmat::{SerializableState, SerializedState};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

use crate::engine::Progress;
use crate::error::{Error, Result};
use crate::mega::{Cipher, Mac};
use crate::state::PartState;

const REORDER_BUDGET: usize = 48 * 1024 * 1024;
const SAVE_EVERY: Duration = Duration::from_secs(5);

pub struct Piece {
    pub offset: u64,
    pub data: Bytes,
}

pub struct Writer {
    pub file: File,
    pub progress: Arc<Progress>,
    /// Dónde y con qué guardar el avance; `None` si no se puede reanudar.
    pub state: Option<(PathBuf, PartState)>,
    /// En los archivos de Mega, para comprobar su código de integridad.
    pub cipher: Option<Cipher>,
}

/// Lo que se sabe del archivo desde el inicio hasta el primer hueco.
pub struct Hashed {
    pub len: u64,
    pub sha256: String,
    /// `false` si no coincide con el código que dio el servidor.
    pub intact: bool,
}

impl Writer {
    /// Consume trozos hasta que se cierran todos los emisores.
    pub fn run(mut self, mut pieces: mpsc::Receiver<Piece>) -> Result<Hashed> {
        let mut hasher = StreamHasher::new(REORDER_BUDGET, self.cipher.as_ref());
        if let Some((_, state)) = &self.state {
            hasher.resume(state);
        }
        let mut last_save = Instant::now();
        let mut saving: Option<JoinHandle<Result<()>>> = None;
        while let Some(piece) = pieces.blocking_recv() {
            write_at(&self.file, piece.offset, &piece.data)?;
            let end = piece.offset + piece.data.len() as u64;
            self.progress.record(piece.offset, end);
            hasher.feed(piece, &self.file)?;
            if last_save.elapsed() >= SAVE_EVERY
                && saving.as_ref().is_none_or(JoinHandle::is_finished)
            {
                // Aparte: vaciar al disco puede tardar y frenaría la descarga.
                finish_saving(saving.take())?;
                if let Some(snapshot) = self.snapshot(&hasher)? {
                    saving = Some(std::thread::spawn(move || snapshot.save()));
                }
                last_save = Instant::now();
            }
        }
        hasher.advance(&self.file)?;
        finish_saving(saving)?;
        if let Some(snapshot) = self.snapshot(&hasher)? {
            snapshot.save()?;
        }
        Ok(Hashed {
            len: hasher.pos,
            sha256: hasher.hex(),
            intact: hasher.mac.as_ref().is_none_or(Mac::matches),
        })
    }

    /// Avance actual. Los bytes que cita ya se han escrito en el archivo.
    fn snapshot(&mut self, hasher: &StreamHasher) -> Result<Option<Snapshot>> {
        let Some((target, state)) = &mut self.state else {
            return Ok(None);
        };
        state.done = self.progress.done.lock().pairs();
        state.hashed = hasher.pos;
        state.hash_state = STANDARD.encode(hasher.hasher.serialize());
        state.mac_state = hasher
            .mac
            .as_ref()
            .map(|mac| STANDARD.encode(mac.save()))
            .unwrap_or_default();
        Ok(Some(Snapshot {
            file: self.file.try_clone()?,
            target: target.clone(),
            state: state.clone(),
        }))
    }
}

struct Snapshot {
    file: File,
    target: PathBuf,
    state: PartState,
}

impl Snapshot {
    fn save(self) -> Result<()> {
        // Primero los datos: el estado no debe prometer bytes que no llegaron al disco.
        self.file.sync_data()?;
        self.state.save(&self.target)
    }
}

fn finish_saving(saving: Option<JoinHandle<Result<()>>>) -> Result<()> {
    saving.map_or(Ok(()), |thread| {
        thread
            .join()
            .map_err(|_| Error::Internal("falló el guardado del avance".into()))?
    })
}

struct StreamHasher {
    hasher: Sha256,
    mac: Option<Mac>,
    pos: u64,
    pending: BTreeMap<u64, Bytes>,
    pending_bytes: usize,
    /// Tramos escritos que ya no están en memoria: `inicio -> fin`.
    on_disk: BTreeMap<u64, u64>,
    budget: usize,
}

impl StreamHasher {
    fn new(budget: usize, cipher: Option<&Cipher>) -> Self {
        Self {
            hasher: Sha256::new(),
            mac: cipher.map(Mac::new),
            pos: 0,
            pending: BTreeMap::new(),
            pending_bytes: 0,
            on_disk: BTreeMap::new(),
            budget,
        }
    }

    /// Sigue donde se quedó. Si el estado guardado no sirve, se relee todo de disco.
    fn resume(&mut self, state: &PartState) {
        let saved = STANDARD
            .decode(&state.hash_state)
            .ok()
            .and_then(|raw| SerializedState::<Sha256>::try_from(raw.as_slice()).ok())
            .and_then(|raw| Sha256::deserialize(&raw).ok());
        let mac_restored = match &mut self.mac {
            Some(mac) => STANDARD
                .decode(&state.mac_state)
                .is_ok_and(|raw| mac.restore(state.hashed, &raw)),
            None => true,
        };
        if let Some(hasher) = saved.filter(|_| mac_restored) {
            self.hasher = hasher;
            self.pos = state.hashed;
        }
        for &(start, end) in &state.done {
            if end > self.pos {
                self.on_disk.insert(start.max(self.pos), end);
            }
        }
    }

    fn feed(&mut self, piece: Piece, file: &File) -> Result<()> {
        if piece.offset == self.pos && self.on_disk.is_empty() && self.pending.is_empty() {
            self.absorb(&piece.data);
            return Ok(());
        }
        self.pending_bytes += piece.data.len();
        self.pending.insert(piece.offset, piece.data);
        self.advance(file)?;
        // Si no cabe, se suelta lo más lejano: es lo que más tardará en hacer falta.
        while self.pending_bytes > self.budget {
            let Some((offset, data)) = self.pending.pop_last() else {
                break;
            };
            self.pending_bytes -= data.len();
            let mut end = offset + data.len() as u64;
            if let Some(next) = self.on_disk.remove(&end) {
                end = next;
            }
            self.on_disk.insert(offset, end);
        }
        Ok(())
    }

    fn advance(&mut self, file: &File) -> Result<()> {
        loop {
            if let Some(data) = self.pending.remove(&self.pos) {
                self.pending_bytes -= data.len();
                self.absorb(&data);
            } else if let Some(end) = self.on_disk.remove(&self.pos) {
                let mut buffer = vec![0; 1024 * 1024];
                while self.pos < end {
                    let want = (end - self.pos).min(buffer.len() as u64) as usize;
                    let read = read_at(file, self.pos, &mut buffer[..want])?;
                    if read == 0 {
                        return Err(Error::Incomplete);
                    }
                    self.absorb(&buffer[..read]);
                }
            } else {
                return Ok(());
            }
        }
    }

    fn absorb(&mut self, data: &[u8]) {
        self.hasher.update(data);
        if let Some(mac) = &mut self.mac {
            mac.update(data);
        }
        self.pos += data.len() as u64;
    }

    fn hex(&self) -> String {
        use std::fmt::Write;
        let digest = self.hasher.clone().finalize();
        digest
            .iter()
            .fold(String::with_capacity(64), |mut out, byte| {
                let _ = write!(out, "{byte:02x}");
                out
            })
    }
}

fn write_at(file: &File, mut offset: u64, mut data: &[u8]) -> io::Result<()> {
    while !data.is_empty() {
        #[cfg(windows)]
        let written = std::os::windows::fs::FileExt::seek_write(file, data, offset)?;
        #[cfg(unix)]
        let written = std::os::unix::fs::FileExt::write_at(file, data, offset)?;
        if written == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        data = &data[written..];
        offset += written as u64;
    }
    Ok(())
}

fn read_at(file: &File, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(file, buffer, offset);
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(file, buffer, offset);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_right_out_of_order_and_over_budget() {
        let data: Vec<u8> = (0..1_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let expected = {
            let mut whole = StreamHasher::new(0, None);
            whole.absorb(&data);
            whole.hex()
        };
        for budget in [0, 30_000, usize::MAX] {
            let file = tempfile::tempfile().unwrap();
            let mut hasher = StreamHasher::new(budget, None);
            let mut order: Vec<usize> = (0..data.len().div_ceil(10_000)).collect();
            fastrand::Rng::with_seed(7).shuffle(&mut order);
            for i in order {
                let offset = i * 10_000;
                let chunk = &data[offset..(offset + 10_000).min(data.len())];
                write_at(&file, offset as u64, chunk).unwrap();
                let piece = Piece {
                    offset: offset as u64,
                    data: Bytes::copy_from_slice(chunk),
                };
                hasher.feed(piece, &file).unwrap();
            }
            assert_eq!(hasher.pos, data.len() as u64);
            assert_eq!(hasher.hex(), expected, "budget {budget}");
        }
    }
}
