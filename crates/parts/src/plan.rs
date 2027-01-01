//! Deduce del nombre de los archivos cuáles van juntos, en qué orden y si falta alguno.

use std::collections::{BTreeMap, BTreeSet};

use rafaga_core::{sanitize_file_name, split_extension};

use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// Volúmenes RAR: `.part1.rar`, `.part2.rar`… o `.rar`, `.r00`, `.r01`…
    Rar,
    /// Un archivo cortado en trozos: `.7z.001`, `.zip.001`, `.iso.001`…
    Split,
    /// ZIP de varios discos: `.z01`, `.z02`… y el último, `.zip`.
    SpannedZip,
    /// Un archivo suelto.
    Single,
}

/// Archivos que forman uno solo, ya en orden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub kind: Kind,
    /// Sin el número de parte: `Juego`, o `Juego.iso` si es un archivo cortado.
    pub name: String,
    /// Posiciones en la lista de la que salió.
    pub members: Vec<usize>,
}

/// Agrupa y ordena. Falla si se ve que falta una parte o que hay una repetida.
pub fn plan(names: &[String]) -> Result<Vec<Group>> {
    if names.is_empty() {
        return Err(Error::Empty);
    }
    let parsed: Vec<Option<Part>> = names.iter().map(|n| parse(n)).collect();
    let has = |kind, base: &str| {
        let matches =
            |p: &Part| p.kind == kind && !p.new_style && p.base.eq_ignore_ascii_case(base);
        parsed.iter().flatten().any(matches)
    };
    // Por orden de aparición, para que la lista salga como la pegó el usuario.
    let mut groups: Vec<Group> = Vec::new();
    let mut index: BTreeMap<(Kind, bool, String), usize> = BTreeMap::new();
    let mut numbers: Vec<BTreeMap<u32, usize>> = Vec::new();
    for (position, name) in names.iter().enumerate() {
        let (stem, extension) = split_extension(name);
        let part = match &parsed[position] {
            Some(part) => Some(part.clone()),
            // `.rar` y `.zip` a secas solo son una parte si están sus compañeras.
            None if extension.eq_ignore_ascii_case(".rar") && has(Kind::Rar, stem) => {
                Some(Part::new(Kind::Rar, stem, 1))
            }
            None if extension.eq_ignore_ascii_case(".zip") && has(Kind::SpannedZip, stem) => {
                Some(Part::new(Kind::SpannedZip, stem, u32::MAX))
            }
            None => None,
        };
        let Some(part) = part else {
            groups.push(Group {
                kind: Kind::Single,
                name: stem.to_owned(),
                members: vec![position],
            });
            numbers.push(BTreeMap::new());
            continue;
        };
        let key = (part.kind, part.new_style, part.base.to_lowercase());
        let slot = *index.entry(key).or_insert_with(|| {
            groups.push(Group {
                kind: part.kind,
                name: part.base.clone(),
                members: Vec::new(),
            });
            numbers.push(BTreeMap::new());
            groups.len() - 1
        });
        if numbers[slot].insert(part.number, position).is_some() {
            return Err(Error::RepeatedPart {
                name: part.base,
                number: part.number,
            });
        }
    }
    for (group, numbers) in groups.iter_mut().zip(numbers) {
        if group.kind == Kind::Single {
            continue;
        }
        let missing = missing(group.kind, &numbers);
        if !missing.is_empty() {
            return Err(Error::MissingParts {
                name: group.name.clone(),
                numbers: missing,
            });
        }
        group.members = numbers.into_values().collect();
    }
    Ok(groups)
}

/// Cuáles de `others` son las partes que les faltan a `chosen`. Si una está
/// repetida, gana la de nombre más corto: la otra será una copia.
pub fn companions(chosen: &[String], others: &[String]) -> Vec<usize> {
    let part = |name: &String| {
        let (stem, extension) = split_extension(name);
        let part = parse(name).or_else(|| match extension.to_ascii_lowercase().as_str() {
            ".rar" => Some(Part::new(Kind::Rar, stem, 1)),
            ".zip" => Some(Part::new(Kind::SpannedZip, stem, u32::MAX)),
            _ => None,
        })?;
        let set = (part.kind, part.new_style, part.base.to_lowercase());
        Some((set, part.number))
    };
    let mut have: BTreeSet<_> = chosen.iter().filter_map(part).collect();
    let sets: BTreeSet<_> = have.iter().map(|(set, _)| set.clone()).collect();
    let mut order: Vec<usize> = (0..others.len()).collect();
    order.sort_by_key(|&i| (others[i].len(), &others[i]));
    order.retain(|&i| part(&others[i]).is_some_and(|p| sets.contains(&p.0) && have.insert(p)));
    order
}

/// Huecos en la numeración. La última parte no se echa en falta aquí: por los
/// nombres no se sabe cuántas hay.
fn missing(kind: Kind, numbers: &BTreeMap<u32, usize>) -> Vec<u32> {
    // Algunos programas de cortar archivos empiezan en `.000`.
    let first = u32::from(!(kind == Kind::Split && numbers.contains_key(&0)));
    let last = match kind {
        Kind::SpannedZip if !numbers.contains_key(&u32::MAX) => return Vec::new(),
        Kind::SpannedZip => numbers.keys().rev().nth(1).copied().unwrap_or(0),
        _ => numbers.keys().next_back().copied().unwrap_or(0),
    };
    (first..=last)
        .filter(|n| !numbers.contains_key(n))
        .collect()
}

/// Nombre para el conjunto entero.
pub fn title(names: &[String]) -> String {
    let groups = plan(names).unwrap_or_default();
    let mut titles = groups.iter().map(|g| match g.kind {
        Kind::Split => archive_stem(&g.name),
        _ => g.name.as_str(),
    });
    let first = match titles.next() {
        Some(first) => first.to_owned(),
        // Falta alguna: con el primer nombre basta.
        None => match names.first() {
            Some(name) => parse(name).map_or_else(
                || split_extension(name).0.to_owned(),
                |part| archive_stem(&part.base).to_owned(),
            ),
            None => String::new(),
        },
    };
    let common = titles.fold(first.clone(), |common, title| {
        let same = common
            .chars()
            .zip(title.chars())
            .take_while(|(a, b)| a == b);
        same.map(|(a, _)| a).collect()
    });
    let trimmed = common.trim_end_matches([' ', '-', '_', '.', '(', '[']);
    let name = if trimmed.chars().count() >= 3 {
        trimmed
    } else {
        &first
    };
    sanitize_file_name(name)
}

fn archive_stem(name: &str) -> &str {
    let (stem, extension) = split_extension(name);
    match extension.to_ascii_lowercase().as_str() {
        ".7z" | ".zip" | ".rar" => stem,
        _ => name,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Part {
    kind: Kind,
    base: String,
    number: u32,
    /// `.part1.rar`, que no se mezcla con `.rar`, `.r00`…
    new_style: bool,
}

impl Part {
    fn new(kind: Kind, base: &str, number: u32) -> Self {
        Self {
            kind,
            base: base.to_owned(),
            number,
            new_style: false,
        }
    }
}

fn parse(name: &str) -> Option<Part> {
    let (stem, extension) = name.rsplit_once('.')?;
    let extension = extension.to_ascii_lowercase();
    if matches!(extension.as_str(), "rar" | "exe") {
        // Mega y los navegadores añaden « (1)» a los nombres repetidos.
        let (base, label) = without_copy_number(stem).rsplit_once('.')?;
        let digits = label.to_ascii_lowercase();
        let number = number(digits.strip_prefix("part")?)?;
        // Un `.part1.exe` suelto no dice que sea un RAR autoextraíble, pero
        // nadie más usa ese nombre.
        return Some(Part {
            new_style: true,
            ..Part::new(Kind::Rar, base, number)
        });
    }
    if stem.is_empty() {
        return None;
    }
    if extension.len() == 3 {
        if let Some(number) = number(&extension) {
            return Some(Part::new(Kind::Split, stem, number));
        }
        let letter = extension.as_bytes()[0];
        let rest = extension.get(1..).and_then(number);
        return match (letter, rest) {
            // Después de `.r99` viene `.s00`.
            (b'r'..=b'v', Some(n)) => {
                let hundreds = u32::from(letter - b'r') * 100;
                Some(Part::new(Kind::Rar, stem, hundreds + n + 2))
            }
            (b'z', Some(n)) => Some(Part::new(Kind::SpannedZip, stem, n)),
            _ => None,
        };
    }
    None
}

fn number(digits: &str) -> Option<u32> {
    let valid = (1..=5).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit());
    valid.then(|| digits.parse().ok()).flatten()
}

fn without_copy_number(stem: &str) -> &str {
    let inner = stem
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once('('))
        .filter(|(_, digits)| number(digits).is_some());
    inner.map_or(stem, |(start, _)| start.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|n| n.to_string()).collect()
    }

    fn order(list: &[&str]) -> Vec<(Kind, String, Vec<usize>)> {
        let groups = plan(&names(list)).unwrap();
        groups
            .into_iter()
            .map(|g| (g.kind, g.name, g.members))
            .collect()
    }

    #[test]
    fn volumes_are_sorted_by_number() {
        let one = |kind, name: &str, members: &[usize]| vec![(kind, name.into(), members.to_vec())];
        assert_eq!(
            order(&[
                "J.part10.rar",
                "J.part2.rar",
                "j.Part1.rar",
                "J.part3.rar",
                "J.part4.rar",
                "J.part5.rar",
                "J.part6.rar",
                "J.part7.rar",
                "J.part8.rar",
                "J.part9 (1).rar"
            ]),
            one(Kind::Rar, "J", &[2, 1, 3, 4, 5, 6, 7, 8, 9, 0])
        );
        assert_eq!(
            order(&["a.b.part02.rar", "a.b.part01.exe"]),
            one(Kind::Rar, "a.b", &[1, 0])
        );
        assert_eq!(
            order(&["J.r01", "J.r00", "J.rar"]),
            one(Kind::Rar, "J", &[2, 1, 0])
        );
        assert_eq!(
            order(&["J.7z.002", "J.7z.001"]),
            one(Kind::Split, "J.7z", &[1, 0])
        );
        assert_eq!(
            order(&["J.iso.001", "J.iso.000"]),
            one(Kind::Split, "J.iso", &[1, 0])
        );
        assert_eq!(
            order(&["J.zip", "J.z02", "J.z01"]),
            one(Kind::SpannedZip, "J", &[2, 1, 0])
        );
    }

    #[test]
    fn loose_files_and_several_sets() {
        assert_eq!(
            order(&[
                "J.part1.rar",
                "leeme.txt",
                "J.part2.rar",
                "J.rar",
                "datos.bin"
            ]),
            [
                (Kind::Rar, "J".into(), vec![0, 2]),
                (Kind::Single, "leeme".into(), vec![1]),
                (Kind::Single, "J".into(), vec![3]),
                (Kind::Single, "datos".into(), vec![4]),
            ]
        );
    }

    #[test]
    fn says_which_part_is_missing() {
        let error = |list: &[&str]| plan(&names(list)).unwrap_err().to_string();
        assert_eq!(
            error(&["J.part1.rar", "J.part3.rar"]),
            "Falta la parte 2 de «J»"
        );
        assert_eq!(
            error(&["J.part2.rar", "J.part5.rar"]),
            "Faltan las partes 1, 3 y 4 de «J»"
        );
        assert_eq!(error(&["J.r00"]), "Falta la parte 1 de «J»");
        assert_eq!(error(&["J.7z.002"]), "Falta la parte 1 de «J.7z»");
        assert_eq!(
            error(&["J.part01.rar", "J.part1.rar"]),
            "La parte 1 de «J» está dos veces"
        );
        assert!(plan(&[]).is_err());
    }

    #[test]
    fn titles() {
        let title = |list: &[&str]| title(&names(list));
        assert_eq!(
            title(&["Mi Juego.part1.rar", "Mi Juego.part2.rar"]),
            "Mi Juego"
        );
        assert_eq!(title(&["Juego.7z.001"]), "Juego");
        assert_eq!(title(&["Juego.iso.001"]), "Juego.iso");
        assert_eq!(title(&["Juego-1.bin", "Juego-2.bin", "Juego.exe"]), "Juego");
        assert_eq!(title(&["a.zip", "b.zip"]), "a");
        assert_eq!(title(&["J.part3.rar"]), "J");
        assert_eq!(title(&["../x.part1.rar"]), "x");
    }
}
