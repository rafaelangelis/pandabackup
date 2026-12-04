//! Testes ponta a ponta do binário `pandabackup-cli`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::{Command, Output};

fn cli(base: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"))
        .arg("--data-dir")
        .arg(base)
        .args(args)
        .env_remove("PANDA_LOG")
        .output()
        .unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn status_on_empty_base_creates_nothing() {
    let base = tempfile::tempdir().unwrap();
    let o = cli(base.path(), &["catalog", "status"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("não inicializado"));
    assert_eq!(std::fs::read_dir(base.path()).unwrap().count(), 0);
}

#[test]
fn init_status_verify_roundtrip() {
    let base = tempfile::tempdir().unwrap();
    let o = cli(base.path(), &["--json", "catalog", "init"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["report"]["created"], true);
    assert_eq!(v["report"]["schemaVersion"], 1);
    let id = v["info"]["catalogId"].as_str().unwrap().to_owned();

    let o = cli(base.path(), &["--json", "catalog", "init"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["report"]["created"], false);
    assert_eq!(v["report"]["migrationsApplied"], serde_json::json!([]));
    assert_eq!(v["info"]["catalogId"], id.as_str());

    let o = cli(base.path(), &["--json", "catalog", "status"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["state"], "upToDate");
    assert_eq!(v["schemaVersion"], 1);

    let o = cli(base.path(), &["catalog", "verify"]);
    assert!(o.status.success(), "{}{}", stdout(&o), stderr(&o));
    assert!(stdout(&o).contains("OK"));
}

#[test]
fn verify_without_catalog_fails_clearly() {
    let base = tempfile::tempdir().unwrap();
    let o = cli(base.path(), &["catalog", "verify"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("catalog.not_initialized"));
}

#[test]
fn wrong_key_fails_with_code_and_sqlcipher_logs_stay_silent() {
    let base = tempfile::tempdir().unwrap();
    assert!(cli(base.path(), &["catalog", "init"]).status.success());
    let key = base
        .path()
        .join("PandaBackup")
        .join("catalog")
        .join("catalog.key");
    std::fs::remove_file(&key).unwrap();
    panda_keystore::create_new(&key).unwrap();

    for cmd in [["catalog", "status"], ["catalog", "verify"]] {
        let o = cli(base.path(), &cmd);
        assert_eq!(o.status.code(), Some(1), "{cmd:?}");
        let err = stderr(&o);
        assert!(err.contains("catalog.wrong_key_or_not_catalog"), "{err}");
        // O log nativo do SQLCipher ("ERROR CORE ... hmac check failed")
        // não pode escapar para o stderr.
        assert!(!err.contains("CORE"), "log do SQLCipher vazou: {err}");
        assert!(
            !err.to_lowercase().contains("hmac"),
            "log do SQLCipher vazou: {err}"
        );
        assert_eq!(err.lines().count(), 1, "saída inesperada: {err}");
    }
}

#[test]
fn logs_are_written_without_secrets_or_user_name() {
    let base = tempfile::tempdir().unwrap();
    assert!(cli(base.path(), &["catalog", "init"]).status.success());
    // Segunda execução: a pasta de logs já existe, então há log.
    assert!(cli(base.path(), &["catalog", "verify"]).status.success());
    let logs = base.path().join("PandaBackup").join("logs");
    let file = std::fs::read_dir(&logs)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.to_string_lossy().contains("cli"))
        .expect("arquivo de log da CLI");
    let text = std::fs::read_to_string(file).unwrap();
    assert!(text.contains("catálogo aberto"), "{text}");
    for line in text.lines() {
        serde_json::from_str::<serde_json::Value>(line).expect("linha JSON válida");
    }
    if let Ok(user) = std::env::var("USERNAME") {
        assert!(!text.contains(&user), "nome do usuário no log: {text}");
    }
    let key = base
        .path()
        .join("PandaBackup")
        .join("catalog")
        .join("catalog.key");
    let raw = panda_keystore::load(&key).unwrap().sqlcipher_raw_key();
    let hex = std::str::from_utf8(&raw[2..66]).unwrap().to_owned();
    assert!(!text.contains(&hex), "chave no log");
}

#[test]
fn paths_command_lists_dirs() {
    let base = tempfile::tempdir().unwrap();
    let o = cli(base.path(), &["paths"]);
    assert!(o.status.success());
    assert!(stdout(&o).contains("PandaBackup"));
}
