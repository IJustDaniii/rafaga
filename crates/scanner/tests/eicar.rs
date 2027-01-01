//! Detección real con Microsoft Defender y el archivo de prueba EICAR.
//!
//! Va aparte porque dispara un aviso de Seguridad de Windows en cada ejecución:
//! `cargo test -p rafaga-scanner --test eicar -- --ignored`
#![allow(clippy::unwrap_used)]

use rafaga_scanner::{defender, scan, Level, Outcome, ScanOptions};

#[tokio::test]
#[ignore = "muestra un aviso de Seguridad de Windows"]
async fn defender_detects_eicar() {
    let dir = tempfile::tempdir().unwrap();
    // Partido en dos para que este código fuente no sea detectado.
    let text = [
        r"X5O!P%@AP[4\PZX54(P^)7CC)7}",
        "$EICAR-STANDARD-ANTIVIRUS-TEST-FILE!$H+H*",
    ];
    let path = dir.path().join("eicar.txt");
    std::fs::write(&path, text.concat()).unwrap();
    let check = defender::scan(&path, 0).await;
    println!("{}", check.detail);
    assert_eq!(check.outcome, Outcome::Danger);
    assert!(check.detail.contains("EICAR"));
    let report = scan(&path, "", &ScanOptions::default(), None, dir.path()).await;
    assert_eq!(report.level, Level::Red);
}

#[tokio::test]
async fn defender_passes_a_clean_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("limpio año & raro.txt");
    std::fs::write(&path, "hola").unwrap();
    let check = defender::scan(&path, 0).await;
    // Sin Defender (otro antivirus, CI) se salta, pero nunca acusa.
    let fine = matches!(check.outcome, Outcome::Ok | Outcome::Skipped);
    assert!(fine, "{}", check.detail);
}
