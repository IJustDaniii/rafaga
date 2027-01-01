//! Juntar partes hechas con WinRAR y 7-Zip de verdad (`tests/datos`).
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

use rafaga_parts::{join, Error, Job, Joined, Progress};
use tempfile::TempDir;

/// El mismo contenido con el que se hicieron los archivos de prueba.
fn mix(seed: u32, len: usize) -> Vec<u8> {
    let mut x = seed;
    let next = || {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345) & 0x7FFF_FFFF;
        (x >> 16) as u8
    };
    std::iter::repeat_with(next).take(len).collect()
}

fn game() -> BTreeMap<String, Option<Vec<u8>>> {
    BTreeMap::from([
        ("datos".into(), None),
        ("datos/vacía".into(), None),
        ("datos/nivel 1.bin".into(), Some(mix(1, 7000))),
        (
            "datos/ñandú.txt".into(),
            Some("pío\n".repeat(300).into_bytes()),
        ),
        ("leeme.txt".into(), Some(b"hola\n".to_vec())),
        ("vacio.txt".into(), Some(Vec::new())),
    ])
}

/// Todo lo que hay en una carpeta, con rutas relativas.
fn tree(root: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    fn walk(root: &Path, dir: &Path, all: &mut BTreeMap<String, Option<Vec<u8>>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(root).unwrap().to_string_lossy();
            let name = name.replace('\\', "/");
            if path.is_dir() {
                all.insert(name, None);
                walk(root, &path, all);
            } else {
                all.insert(name, Some(fs::read(&path).unwrap()));
            }
        }
    }
    let mut all = BTreeMap::new();
    walk(root, root, &mut all);
    all
}

struct Case {
    dir: TempDir,
    files: Vec<(String, PathBuf)>,
    keep: HashSet<usize>,
    progress: Progress,
    free: u64,
}

impl Case {
    fn empty() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("partes")).unwrap();
        Self {
            dir,
            files: Vec::new(),
            keep: HashSet::new(),
            progress: Progress::default(),
            free: u64::MAX,
        }
    }

    /// Copia un conjunto de `tests/datos`.
    fn of(name: &str) -> Self {
        let mut case = Self::empty();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/datos");
        let mut files: Vec<PathBuf> = fs::read_dir(source.join(name))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        // `.rar` va antes que `.r00`.
        files.sort_by_key(|f| (f.extension().is_some_and(|e| e != "rar"), f.clone()));
        for file in files {
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            case.add(&name, &fs::read(&file).unwrap());
        }
        case
    }

    fn add(&mut self, name: &str, data: &[u8]) {
        let path = self.dir.path().join("partes").join(name);
        fs::write(&path, data).unwrap();
        self.files.push((name.into(), path));
    }

    fn rename(&mut self, index: usize, name: &str) {
        let (old, path) = &mut self.files[index];
        let new = path.with_file_name(name);
        fs::rename(&*path, &new).unwrap();
        (*old, *path) = (name.into(), new);
    }

    fn dest(&self) -> PathBuf {
        self.dir.path().join("descargas")
    }

    fn join(&self, password: Option<&str>) -> Result<Joined, Error> {
        let result = join(&Job {
            files: &self.files,
            keep: &self.keep,
            dest: &self.dest(),
            name: "Mi juego",
            work: &self.dir.path().join("descargas").join("provisional"),
            password,
            progress: &self.progress,
            free_space: &|_| self.free,
        });
        assert!(!self.dest().join("provisional").exists());
        result
    }

    /// Falla y no deja rastro: ni resultado a medias ni partes perdidas.
    fn fails(&self, password: Option<&str>) -> Error {
        self.fails_beside(password, 0)
    }

    /// Lo mismo cuando ya había `others` cosas en la carpeta.
    fn fails_beside(&self, password: Option<&str>, others: usize) -> Error {
        let error = self.join(password).unwrap_err();
        let left = fs::read_dir(self.dest()).map_or(0, |d| d.count());
        assert_eq!(left, others, "{error}");
        assert!(self.files.iter().all(|(_, path)| path.exists()));
        error
    }
}

#[test]
fn every_format_gives_the_same_folder() {
    for (name, password) in [
        ("nuevos", None),
        ("viejos", None),
        ("solido", None),
        ("clave", Some("secreto")),
        ("cifrado", Some("secreto")),
        ("siete", None),
        ("siete-clave", Some("secreto")),
        ("zip", None),
    ] {
        let mut case = Case::of(name);
        // El orden en que se pegaron los enlaces no importa.
        case.files.reverse();
        let joined = case
            .join(password)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(joined.path, case.dest().join("Juego"), "{name}");
        assert_eq!(tree(&joined.path), game(), "{name}");
        assert_eq!(joined.notice, None, "{name}");
        let done = case.progress.done.load(Relaxed);
        assert_eq!(done, case.progress.total.load(Relaxed), "{name}");
        assert!(case.files.iter().all(|(_, path)| path.exists()), "{name}");

        // Otra vez: no pisa la carpeta anterior.
        fs::write(joined.path.join("leeme.txt"), "mío").unwrap();
        let again = case.join(password).unwrap();
        assert_eq!(again.path, case.dest().join("Juego (1)"), "{name}");
        assert_eq!(
            fs::read(joined.path.join("leeme.txt")).unwrap(),
            "mío".as_bytes()
        );
    }
}

#[test]
fn asks_for_the_password_and_notices_a_wrong_one() {
    for name in ["clave", "cifrado", "siete-clave", "zip-clave"] {
        let case = Case::of(name);
        for none in [None, Some("")] {
            let error = case.fails(none);
            assert!(matches!(error, Error::NeedsPassword), "{name}: {error}");
        }
        let error = case.fails(Some("otra"));
        assert!(matches!(error, Error::WrongPassword), "{name}: {error}");
    }
}

#[test]
fn independent_archives_share_a_folder() {
    let case = Case::of("zip-clave");
    let joined = case.join(Some("secreto")).unwrap();
    // Los dos traen lo mismo: el segundo no pisa al primero.
    let mut expected = game();
    for (name, data) in game() {
        if let (Some(data), Some((stem, extension))) = (data, name.rsplit_once('.')) {
            expected.insert(format!("{stem} (1).{extension}"), Some(data));
        }
    }
    assert_eq!(tree(&joined.path), expected);
    assert!(joined.notice.unwrap().ends_with(": 4"));
}

#[test]
fn a_missing_or_broken_part_is_explained() {
    for name in ["nuevos", "viejos", "solido", "siete", "zip"] {
        let mut case = Case::of(name);
        case.files.pop();
        let error = case.fails(None);
        let expected = match name {
            "siete" | "zip" => matches!(error, Error::Damaged(_)),
            _ => matches!(error, Error::MissingVolume(_)),
        };
        assert!(expected, "{name}: {error}");
        let mut case = Case::of(name);
        case.files.remove(1);
        let error = case.fails(None);
        assert!(
            matches!(error, Error::MissingParts { .. }),
            "{name}: {error}"
        );

        for index in 0..3 {
            let case = Case::of(name);
            let path = &case.files[index].1;
            let mut data = fs::read(path).unwrap();
            let middle = data.len() / 2;
            data[middle] ^= 0xFF;
            fs::write(path, data).unwrap();
            let error = case.fails(None);
            assert!(matches!(error, Error::Damaged(_)), "{name}: {error}");
        }
    }
}

#[test]
fn volumes_with_meaningless_names_go_in_the_given_order() {
    let mut case = Case::of("nuevos");
    for (index, name) in ["uno.rar", "dos.rar", "tres.rar"].into_iter().enumerate() {
        case.rename(index, name);
    }
    let joined = case.join(None).unwrap();
    assert_eq!(tree(&joined.path), game());
    // `.001` en volúmenes que no son trozos.
    let mut case = Case::of("nuevos");
    for index in 0..3 {
        case.rename(index, &format!("Juego.00{}", index + 1));
    }
    assert_eq!(tree(&case.join(None).unwrap().path), game());
}

#[test]
fn a_rar_cut_in_pieces_is_glued_first() {
    let whole = fs::read(&Case::of("entero").files[0].1).unwrap();
    let mut case = Case::empty();
    for (index, piece) in whole.chunks(3000).enumerate() {
        case.add(&format!("J.rar.00{}", index + 1), piece);
    }
    assert_eq!(tree(&case.join(None).unwrap().path), game());
    case.files.pop();
    let error = case.fails_beside(None, 1);
    assert!(matches!(error, Error::Damaged(_)), "{error}");
}

#[test]
fn links_stay_out_and_copies_come_in() {
    let case = Case::of("enlaces");
    let joined = case.join(None).unwrap();
    let mut expected = game();
    expected.insert("copia.bin".into(), Some(mix(1, 7000)));
    expected.insert("duro.txt".into(), Some(b"hola\n".to_vec()));
    assert_eq!(tree(&joined.path), expected);
    assert!(joined.notice.unwrap().ends_with("no se han creado: 1"));
}

#[test]
fn plain_pieces_become_one_file() {
    let mut case = Case::empty();
    for (name, seed) in [
        ("Juego.iso.002", 2),
        ("Juego.iso.003", 3),
        ("Juego.iso.001", 1),
    ] {
        case.add(name, &mix(seed, 1000));
    }
    let joined = case.join(None).unwrap();
    assert_eq!(joined.path, case.dest().join("Juego.iso"));
    let expected = [mix(1, 1000), mix(2, 1000), mix(3, 1000)].concat();
    assert_eq!(fs::read(&joined.path).unwrap(), expected);
}

#[test]
fn loose_files_end_up_together() {
    let mut case = Case::empty();
    case.add("instalador.exe", b"MZ");
    case.add("datos-1.bin", b"uno");
    case.add("paquete.jar", b"PK\x03\x04 esto no se abre");
    let joined = case.join(None).unwrap();
    assert_eq!(joined.path, case.dest().join("Mi juego"));
    assert_eq!(tree(&joined.path).len(), 3);
    assert_eq!(joined.moved.len(), 3);
    assert!(case.files.iter().all(|(_, path)| !path.exists()));

    // Con un comprimido al lado: todo dentro de la misma carpeta.
    let mut case = Case::of("nuevos");
    case.add("leeme antes.txt", b"hola");
    let joined = case.join(None).unwrap();
    assert_eq!(joined.path, case.dest().join("Mi juego"));
    let names = tree(&joined.path);
    assert!(names.contains_key("Juego/leeme.txt") && names.contains_key("leeme antes.txt"));
    assert_eq!(joined.moved, [(3, joined.path.join("leeme antes.txt"))]);
}

#[test]
fn refuses_what_it_should() {
    let mut case = Case::of("nuevos");
    case.free = 1000;
    let error = case.fails(None);
    assert!(matches!(error, Error::NoSpace { .. }), "{error}");

    let case = Case::of("siete");
    case.progress.cancelled.store(true, Relaxed);
    assert!(matches!(case.fails(None), Error::Cancelled));

    let mut case = Case::empty();
    case.add("malo.zip", &zip_with("../../fuera.txt"));
    let error = case.fails(None);
    assert!(matches!(error, Error::Unsafe(_)), "{error}");
    assert!(!case.dir.path().join("fuera.txt").exists());

    let mut case = Case::empty();
    case.add("J.z01", b"PK\x07\x08");
    case.add("J.zip", b"PK\x01\x02");
    assert!(matches!(case.fails(None), Error::SpannedZip));
}

#[test]
fn a_folder_that_was_there_is_never_deleted() {
    let case = Case::of("nuevos");
    let work = case.dest().join("provisional");
    fs::create_dir_all(&work).unwrap();
    fs::write(work.join("mío.txt"), "x").unwrap();
    let result = join(&Job {
        files: &case.files,
        keep: &case.keep,
        dest: &case.dest(),
        name: "Mi juego",
        work: &work,
        password: None,
        progress: &case.progress,
        free_space: &|_| u64::MAX,
    });
    assert!(result.is_err());
    assert!(work.join("mío.txt").exists());
}

/// RAR 4 sin comprimir y partido, como los de antes, montado a mano.
fn old_rar(name: &str, data: &[u8], pieces: usize) -> Vec<Vec<u8>> {
    let block = |kind: u8, flags: u16, body: &[u8]| {
        let mut head = vec![kind];
        head.extend(flags.to_le_bytes());
        head.extend((7 + body.len() as u16).to_le_bytes());
        head.extend(body);
        let mut out = (crc32(&head) as u16).to_le_bytes().to_vec();
        out.extend(head);
        out
    };
    let chunks: Vec<&[u8]> = data.chunks(data.len().div_ceil(pieces)).collect();
    let last = chunks.len() - 1;
    let volume = |(index, chunk): (usize, &&[u8])| {
        let (before, after) = (u16::from(index > 0), u16::from(index < last));
        // Cada trozo lleva su suma; el último, la del archivo entero.
        let sum = crc32(if index < last { chunk } else { data });
        let mut file = Vec::new();
        file.extend((chunk.len() as u32).to_le_bytes());
        file.extend((data.len() as u32).to_le_bytes());
        file.push(2);
        file.extend(sum.to_le_bytes());
        file.extend([0, 0, 0x21, 0x58, 20, 0x30]);
        file.extend((name.len() as u16).to_le_bytes());
        file.extend(0x20u32.to_le_bytes());
        file.extend(name.as_bytes());
        let mut out = b"Rar!\x1A\x07\0".to_vec();
        out.extend(block(0x73, 1 | (0x100 * (1 - before)), &[0; 6]));
        out.extend(block(0x74, 0x8000 | before | after << 1, &file));
        out.extend(*chunk);
        out.extend(block(0x7B, 0x4000 | after, &[]));
        out
    };
    chunks.iter().enumerate().map(volume).collect()
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |mut crc, &byte| {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
        crc
    })
}

#[test]
fn old_volumes_past_r99() {
    let data = mix(9, 50_000);
    let mut case = Case::empty();
    for (index, volume) in old_rar("datos\\a.bin", &data, 105).iter().enumerate() {
        let name = match index {
            0 => "J.rar".into(),
            1..=100 => format!("J.r{:02}", index - 1),
            _ => format!("J.s{:02}", index - 101),
        };
        case.add(&name, volume);
    }
    assert_eq!(case.files.len(), 105);
    let joined = case.join(None).unwrap();
    assert_eq!(joined.path, case.dest().join("datos"));
    assert_eq!(fs::read(joined.path.join("a.bin")).unwrap(), data);
    case.files.pop();
    let error = case.fails_beside(None, 1);
    assert!(matches!(error, Error::MissingVolume(_)), "{error}");
}

fn zip_with(name: &str) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file(name, options).unwrap();
    zip.write_all(b"hola").unwrap();
    zip.finish().unwrap().into_inner()
}

#[test]
fn files_of_the_user_are_never_moved() {
    let mut case = Case::of("nuevos");
    case.add("notas.txt", b"mias");
    case.keep = (0..4).collect();
    let before = tree(&case.dir.path().join("partes"));
    let joined = case.join(None).unwrap();
    assert!(joined.moved.is_empty());
    assert!(joined.notice.unwrap().contains("notas.txt"));
    assert_eq!(tree(&joined.path), game());
    assert_eq!(tree(&case.dir.path().join("partes")), before);

    // Sin ninguna parte no hay nada que juntar, y no se crea nada.
    let mut case = Case::empty();
    case.add("notas.txt", b"mias");
    case.keep = HashSet::from([0]);
    assert!(matches!(case.join(None), Err(Error::NothingToJoin)));
    assert!(!case.dest().exists());
}
