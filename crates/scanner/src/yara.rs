//! Reglas YARA de la carpeta `rules/`, que se puede editar a mano.

use std::path::{Path, PathBuf};
use std::time::Duration;

use yara_x::{Compiler, MetaValue, Rules, Scanner};

use crate::report::{Check, CheckId};
use crate::{extension, file_name};

const MAX_SIZE: u64 = 512 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);

/// Las reglas ya preparadas, para mirar varios archivos con ellas.
pub struct Ruleset {
    rules: Rules,
    /// Archivos de reglas con errores.
    broken: Vec<String>,
}

impl Ruleset {
    pub fn load(dir: &Path) -> Self {
        let (rules, broken) = compile(dir);
        Self { rules, broken }
    }

    pub fn check(&self, path: &Path) -> Check {
        check(path, &self.rules, &self.broken)
    }
}

fn check(path: &Path, rules: &Rules, broken: &[String]) -> Check {
    let id = CheckId::Yara;
    let count = rules.iter().len();
    if count == 0 {
        return Check::skipped(id, "No hay reglas YARA en la carpeta de reglas");
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_SIZE) {
        return Check::skipped(id, "Demasiado grande para las reglas YARA (más de 512 MB)");
    }
    let mut scanner = Scanner::new(rules);
    scanner.set_timeout(TIMEOUT);
    let results = match scanner.scan_file(path) {
        Ok(results) => results,
        Err(error) => return Check::skipped(id, format!("YARA no pudo leerlo: {error}")),
    };
    let mut hits = Vec::new();
    let mut serious = false;
    for rule in results.matching_rules() {
        let mut text = rule.identifier().to_string();
        for (key, value) in rule.metadata() {
            match (key, value) {
                ("descripcion" | "description", MetaValue::String(s)) => text = s.to_string(),
                ("gravedad" | "severity", MetaValue::String("alta" | "high" | "critical")) => {
                    serious = true;
                }
                _ => {}
            }
        }
        hits.push(text);
    }
    if !hits.is_empty() {
        let detail = format!("Coincide con reglas YARA: {}", hits.join("; "));
        return if serious {
            Check::danger(id, detail)
        } else {
            Check::warning(id, detail)
        };
    }
    if broken.is_empty() {
        Check::ok(id, format!("Ninguna de las {count} reglas YARA coincide"))
    } else {
        let files = broken.join(", ");
        Check::skipped(
            id,
            format!("{count} reglas sin coincidencias; con errores: {files}"),
        )
    }
}

/// Compila cada archivo por separado: uno roto no inutiliza los demás.
fn compile(dir: &Path) -> (Rules, Vec<String>) {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| matches!(extension(&file_name(p)).as_str(), "yar" | "yara"))
        .collect();
    files.sort();
    let mut compiler = Compiler::new();
    let mut broken = Vec::new();
    for file in files {
        // Se prueba aparte, porque un error dejaría a medias el compilador común.
        let valid = std::fs::read_to_string(&file)
            .ok()
            .filter(|source| Compiler::new().add_source(source.as_str()).is_ok());
        let added = valid.is_some_and(|source| {
            compiler.new_namespace(&file_name(&file));
            compiler.add_source(source.as_str()).is_ok()
        });
        if !added {
            broken.push(file_name(&file));
        }
    }
    (compiler.build(), broken)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::Outcome;

    fn check(path: &Path, dir: &Path) -> Check {
        Ruleset::load(dir).check(path)
    }

    #[test]
    fn rules_from_folder() {
        let dir = tempfile::tempdir().unwrap();
        let sample = dir.path().join("muestra.bin");
        std::fs::write(&sample, "aquí hay una marca-sospechosa dentro").unwrap();
        assert_eq!(check(&sample, dir.path()).outcome, Outcome::Skipped);

        let rule = |gravedad: &str| {
            format!(
                "rule marca {{ meta: descripcion = \"Marca de prueba\" gravedad = \"{gravedad}\" \
                 strings: $a = \"marca-sospechosa\" condition: $a }}"
            )
        };
        std::fs::write(dir.path().join("a.yar"), rule("media")).unwrap();
        let result = check(&sample, dir.path());
        assert_eq!(result.outcome, Outcome::Warning);
        assert!(result.detail.contains("Marca de prueba"));

        // Una regla con errores no tapa a las que funcionan.
        std::fs::write(dir.path().join("rota.yar"), "rule {").unwrap();
        std::fs::write(dir.path().join("a.yar"), rule("alta")).unwrap();
        assert_eq!(check(&sample, dir.path()).outcome, Outcome::Danger);
        std::fs::write(&sample, "nada").unwrap();
        assert!(check(&sample, dir.path()).detail.contains("rota.yar"));
    }

    #[test]
    fn bundled_rules_compile_and_match() {
        let rules = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rules");
        let (compiled, broken) = compile(&rules);
        assert!(broken.is_empty(), "{broken:?}");
        assert!(compiled.iter().len() >= 4);
        let dir = tempfile::tempdir().unwrap();
        let outcome = |name: &str, data: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, data).unwrap();
            check(&path, &rules).outcome
        };
        assert_eq!(outcome("a.txt", b"un texto normal"), Outcome::Ok);
        let pdf = b"%PDF-1.7 /OpenAction << /S /JavaScript /JS (x) >>";
        assert_eq!(outcome("a.pdf", pdf), Outcome::Warning);
        let pdf = b"%PDF-1.7 /Launch /Action cmd.exe";
        assert_eq!(outcome("b.pdf", pdf), Outcome::Danger);
        // Ningún programa corriente debe dar falsos positivos.
        let program = crate::defender::locate().unwrap();
        assert_eq!(check(&program, &rules).outcome, Outcome::Ok);
    }
}
