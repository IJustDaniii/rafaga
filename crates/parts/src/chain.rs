//! Varios archivos leídos como si fueran uno, sin gastar disco en unirlos.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::fs::FileExt;
use std::path::Path;

#[derive(Debug)]
pub struct Chain {
    /// Cada archivo y dónde termina.
    parts: Vec<(File, u64)>,
    position: u64,
}

impl Chain {
    pub fn open<P: AsRef<Path>>(paths: &[P]) -> io::Result<Self> {
        let mut end = 0;
        let mut parts = Vec::with_capacity(paths.len());
        for path in paths {
            let file = File::open(path)?;
            end += file.metadata()?.len();
            parts.push((file, end));
        }
        Ok(Self { parts, position: 0 })
    }

    pub fn len(&self) -> u64 {
        self.parts.last().map_or(0, |(_, end)| *end)
    }
}

impl Read for Chain {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let index = self.parts.partition_point(|(_, end)| *end <= self.position);
        let Some((file, end)) = self.parts.get(index) else {
            return Ok(0);
        };
        let start = match index {
            0 => 0,
            _ => self.parts[index - 1].1,
        };
        let left = usize::try_from(end - self.position).unwrap_or(usize::MAX);
        let want = buffer.len().min(left);
        let read = file.seek_read(&mut buffer[..want], self.position - start)?;
        self.position += read as u64;
        Ok(read)
    }
}

impl Seek for Chain {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(offset) => self.len().checked_add_signed(offset),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
        };
        self.position = target.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_across_files() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["abc", "", "defgh", "i"].map(|text| {
            let path = dir.path().join(format!("{text}.x"));
            std::fs::write(&path, text).unwrap();
            path
        });
        let mut chain = Chain::open(&paths).unwrap();
        let mut text = String::new();
        chain.read_to_string(&mut text).unwrap();
        assert_eq!(text, "abcdefghi");
        chain.seek(SeekFrom::End(-7)).unwrap();
        let mut three = [0; 3];
        chain.read_exact(&mut three).unwrap();
        assert_eq!(&three, b"cde");
        chain.seek(SeekFrom::Current(-1)).unwrap();
        chain.read_exact(&mut three).unwrap();
        assert_eq!(&three, b"efg");
        assert!(chain.seek(SeekFrom::Current(-90)).is_err());
        assert_eq!(chain.seek(SeekFrom::Start(90)).unwrap(), 90);
        assert_eq!(chain.read(&mut three).unwrap(), 0);
    }
}
