use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::virustotal::Lookup;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CheckId {
    Defender,
    VirusTotal,
    FileType,
    Archive,
    Signature,
    Yara,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Ok,
    /// No se pudo o no hizo falta comprobarlo.
    Skipped,
    Warning,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Green,
    Yellow,
    Red,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub id: CheckId,
    pub outcome: Outcome,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

impl Check {
    fn new(id: CheckId, outcome: Outcome, detail: impl Into<String>) -> Self {
        Self {
            id,
            outcome,
            detail: detail.into(),
            link: None,
        }
    }

    pub fn ok(id: CheckId, detail: impl Into<String>) -> Self {
        Self::new(id, Outcome::Ok, detail)
    }

    pub fn skipped(id: CheckId, detail: impl Into<String>) -> Self {
        Self::new(id, Outcome::Skipped, detail)
    }

    pub fn warning(id: CheckId, detail: impl Into<String>) -> Self {
        Self::new(id, Outcome::Warning, detail)
    }

    pub fn danger(id: CheckId, detail: impl Into<String>) -> Self {
        Self::new(id, Outcome::Danger, detail)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub level: Level,
    pub summary: String,
    pub checks: Vec<Check>,
    /// VirusTotal no conoce el archivo y se puede ofrecer subirlo.
    pub unknown_to_virustotal: bool,
}

impl Report {
    /// Un peligro lo pone en rojo y una duda en amarillo. Para el verde hace
    /// falta además que algún antivirus lo haya mirado de verdad.
    pub fn from_checks(checks: Vec<Check>) -> Self {
        let worst = |outcome| checks.iter().find(|c| c.outcome == outcome);
        let antivirus = checks.iter().any(|c| {
            c.outcome == Outcome::Ok && matches!(c.id, CheckId::Defender | CheckId::VirusTotal)
        });
        let (level, summary) = if let Some(check) = worst(Outcome::Danger) {
            (Level::Red, check.detail.clone())
        } else if let Some(check) = worst(Outcome::Warning) {
            (Level::Yellow, check.detail.clone())
        } else if antivirus {
            (Level::Green, "No se encontró nada sospechoso".into())
        } else {
            (Level::Yellow, "Ningún antivirus pudo analizarlo".into())
        };
        let unknown_to_virustotal = checks.iter().any(|c| {
            c.id == CheckId::VirusTotal && c.outcome == Outcome::Warning && c.link.is_none()
        });
        Self {
            level,
            summary,
            checks,
            unknown_to_virustotal,
        }
    }

    /// Sustituye una comprobación (por ejemplo, tras subir el archivo) y recalcula.
    pub fn with(mut self, check: Check) -> Self {
        match self.checks.iter_mut().find(|c| c.id == check.id) {
            Some(old) => *old = check,
            None => self.checks.push(check),
        }
        Self::from_checks(self.checks)
    }
}

pub fn from_lookup(result: Result<Lookup>, sha256: &str) -> Check {
    let id = CheckId::VirusTotal;
    let report = match result {
        Ok(Lookup::Found(report)) => report,
        Ok(Lookup::Unknown) => {
            return Check::warning(id, "Archivo desconocido: VirusTotal nunca lo ha visto");
        }
        Err(error) => return Check::skipped(id, error.to_string()),
    };
    let clean = report.harmless + report.undetected;
    let total = report.malicious + report.suspicious + clean;
    let (bad, odd) = (report.malicious, report.suspicious);
    let counts = format!("{bad} malicioso, {odd} sospechoso y {clean} limpio de {total} antivirus");
    let mut check = match (bad, odd) {
        (0, 0) if total == 0 => Check::skipped(id, "VirusTotal aún no tiene resultados"),
        (0, 0) => Check::ok(id, format!("Limpio para {clean} antivirus de VirusTotal")),
        (3.., _) => Check::danger(id, format!("VirusTotal: {counts}")),
        // Uno o dos avisos sueltos suelen ser falsos positivos.
        _ => Check::warning(
            id,
            format!("VirusTotal: {counts}. Puede ser un falso positivo"),
        ),
    };
    check.link = Some(format!("https://www.virustotal.com/gui/file/{sha256}"));
    check
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_rules() {
        let ok = Check::ok(CheckId::Defender, "");
        let level = |checks: &[Check]| Report::from_checks(checks.to_vec()).level;
        assert_eq!(level(std::slice::from_ref(&ok)), Level::Green);
        let skipped = Check::skipped(CheckId::VirusTotal, "");
        assert_eq!(level(&[ok.clone(), skipped]), Level::Green);
        let warning = Check::warning(CheckId::Signature, "");
        assert_eq!(level(&[ok.clone(), warning.clone()]), Level::Yellow);
        let danger = Check::danger(CheckId::FileType, "");
        assert_eq!(level(&[ok, warning, danger]), Level::Red);
        // Sin antivirus no hay verde, por bien que vaya lo demás.
        assert_eq!(level(&[Check::ok(CheckId::FileType, "")]), Level::Yellow);
        assert_eq!(level(&[]), Level::Yellow);
    }

    #[test]
    fn uploading_replaces_the_unknown_check() {
        let report = Report::from_checks(vec![
            Check::ok(CheckId::Defender, ""),
            from_lookup(Ok(Lookup::Unknown), "abc"),
        ]);
        assert!(report.unknown_to_virustotal);
        assert_eq!(report.level, Level::Yellow);
        let report = report.with(Check::ok(CheckId::VirusTotal, ""));
        assert_eq!((report.level, report.checks.len()), (Level::Green, 2));
        assert!(!report.unknown_to_virustotal);
    }
}
