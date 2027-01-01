//! Análisis de una carpeta entera, como la que sale de juntar un juego.

use std::path::{Path, PathBuf};

use crate::report::{Check, CheckId, Outcome, Report};
use crate::{
    archive, defender, file_name, filetype, mark_of_the_web, signature, yara, ScanOptions,
};

const MAX_FILES: usize = 500_000;
/// Programas que se miran uno a uno; los antivirus los ven todos.
const MAX_PROGRAMS: usize = 200;

/// Lo mismo que [`crate::scan`], pero con todo lo que hay dentro de `path`, que
/// también puede ser un solo archivo. Solo usa lo que hay en este equipo.
pub async fn scan_folder(path: &Path, options: &ScanOptions, rules: &Path) -> Report {
    let local = {
        let (path, rules, options) = (path.to_owned(), rules.to_owned(), options.clone());
        tokio::task::spawn_blocking(move || local_checks(&path, &rules, &options))
    };
    let (size, local) = local.await.unwrap_or_else(|error| {
        tracing::error!(%error, "el análisis local se interrumpió");
        let text = "El análisis local se interrumpió por un error";
        (0, vec![Check::warning(CheckId::FileType, text)])
    });
    let mut checks = Vec::new();
    if options.defender {
        checks.push(defender::scan(path, size).await);
    }
    checks.extend(local);
    Report::from_checks(checks)
}

/// Devuelve también cuánto ocupa todo.
fn local_checks(path: &Path, rules: &Path, options: &ScanOptions) -> (u64, Vec<Check>) {
    let (files, size) = walk(path);
    let names: Vec<String> = files.iter().map(|f| file_name(f)).collect();
    let programs: Vec<&PathBuf> = files
        .iter()
        .zip(&names)
        .filter(|(_, name)| archive::is_risky(name, files.len()))
        .map(|(file, _)| file)
        .collect();
    if options.mark_of_the_web {
        for program in &programs {
            if let Err(error) = mark_of_the_web(program, None) {
                tracing::warn!(%error, "no se pudo marcar como venido de Internet");
            }
        }
    }
    let mut checks = Vec::new();
    if let Some(first) = files.first().filter(|_| files.len() == 1) {
        checks.extend(crate::local_checks(first, rules, options));
        return (size, checks);
    }
    // Los programas disfrazados se buscan entre todos, no solo entre los primeros.
    let disguised = names
        .iter()
        .find(|n| options.file_type && filetype::double_extension(n).is_some());
    if let Some(name) = disguised {
        let text = format!("{name}: es un programa disfrazado");
        checks.push(Check::danger(CheckId::FileType, text));
    }
    let rules = options.yara.then(|| yara::Ruleset::load(rules));
    let mut all = Vec::new();
    for program in programs.iter().take(MAX_PROGRAMS) {
        let name = file_name(program);
        let mut found = Vec::new();
        if options.file_type {
            found.push(filetype::check(program));
        }
        if options.signature {
            found.extend(signature::check(program));
        }
        if let Some(rules) = &rules {
            found.push(rules.check(program));
        }
        all.extend(found.into_iter().map(|check| (name.clone(), check)));
    }
    for id in [CheckId::FileType, CheckId::Signature, CheckId::Yara] {
        if !checks.iter().any(|c| c.id == id) {
            checks.extend(worst(id, &all));
        }
    }
    if options.archives {
        let (files, programs) = (files.len(), programs.len());
        let text = match programs {
            0 => format!("Sin programas entre sus {files} archivos"),
            1 => format!("Un programa entre sus {files} archivos"),
            _ => format!("{programs} programas o scripts entre sus {files} archivos"),
        };
        checks.push(Check::ok(CheckId::Archive, text));
    }
    (size, checks)
}

/// Resume lo mismo mirado en muchos archivos: manda el peor resultado.
fn worst(id: CheckId, all: &[(String, Check)]) -> Option<Check> {
    let checks: Vec<&(String, Check)> = all.iter().filter(|(_, c)| c.id == id).collect();
    for outcome in [Outcome::Danger, Outcome::Warning] {
        let bad: Vec<_> = checks
            .iter()
            .filter(|(_, c)| c.outcome == outcome)
            .collect();
        if let Some((name, check)) = bad.first() {
            let others = match bad.len() - 1 {
                0 => String::new(),
                1 => " (y otro más)".into(),
                n => format!(" (y otros {n})"),
            };
            let mut check = check.clone();
            check.detail = format!("{name}: {}{others}", check.detail);
            return Some(check);
        }
    }
    let skipped = checks.iter().find(|(_, c)| c.outcome == Outcome::Skipped);
    let (_, check) = skipped.or(checks.first())?;
    let mut check = check.clone();
    if check.outcome == Outcome::Ok && checks.len() > 1 {
        check.detail = format!("Nada raro en los {} programas", checks.len());
    }
    Some(check)
}

fn walk(path: &Path) -> (Vec<PathBuf>, u64) {
    let mut files = Vec::new();
    let mut size = 0u64;
    let mut pending = vec![path.to_owned()];
    while let Some(path) = pending.pop() {
        // Sin seguir enlaces: podrían llevar fuera o dar vueltas.
        let Ok(info) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if info.is_file() {
            size = size.saturating_add(info.len());
            files.push(path);
        } else if info.is_dir() {
            let entries = std::fs::read_dir(&path).into_iter().flatten().flatten();
            pending.extend(entries.map(|e| e.path()));
        }
        if files.len() >= MAX_FILES {
            tracing::warn!("carpeta enorme: solo se analiza una parte");
            break;
        }
    }
    files.sort();
    (files, size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::Level;

    fn checks(dir: &Path) -> Vec<Check> {
        let rules = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rules");
        local_checks(dir, &rules, &ScanOptions::default()).1
    }

    #[test]
    fn worst_file_decides() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("Juego");
        std::fs::create_dir_all(game.join("datos")).unwrap();
        let file = |name: &str, text: &str| std::fs::write(game.join(name), text).unwrap();
        file("leeme.txt", "hola");
        file("datos/mapa.bin", "datos");
        let clean = checks(&game);
        assert!(clean.iter().all(|c| c.outcome == Outcome::Ok), "{clean:?}");
        assert!(clean[0].detail.contains("2 archivos"));
        // Sin antivirus, nunca verde.
        assert_eq!(Report::from_checks(clean).level, Level::Yellow);

        file("datos/arranca.bat", "echo");
        let found = checks(&game);
        let signature = found.iter().find(|c| c.id == CheckId::Signature).unwrap();
        assert_eq!(signature.outcome, Outcome::Warning);
        assert!(signature.detail.starts_with("arranca.bat: "));
        let mark = std::fs::read_to_string(game.join("datos/arranca.bat:Zone.Identifier"));
        assert!(mark.unwrap().contains("ZoneId=3"));

        file("datos/mapa.pdf.exe", "MZ");
        let found = checks(&game);
        let kind = found.iter().find(|c| c.id == CheckId::FileType).unwrap();
        assert_eq!(kind.outcome, Outcome::Danger);
    }
}
