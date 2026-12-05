//! `--vss` da CLI (Fase 8). Sem administrador, confere o que o usuário
//! comum vê; com administrador (CI, `PANDA_REQUIRE_ADMIN_TESTS=1`), a
//! leitura pela cópia de sombra.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use panda_fs_windows::vss::is_elevated;
use std::os::windows::fs::OpenOptionsExt;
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

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

struct Setup {
    base: tempfile::TempDir,
    repo: String,
    src: std::path::PathBuf,
}

fn setup() -> Setup {
    let base = tempfile::tempdir().unwrap();
    let repo = base.path().join("repo").to_str().unwrap().to_owned();
    let src = base.path().join("origem");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("banco.db"), b"banco").unwrap();
    std::fs::write(src.join("leia.txt"), b"leia").unwrap();
    let o = cli(base.path(), &["repo", "init", "--formato", "2", &repo]);
    assert!(o.status.success(), "{}", text(&o));
    Setup { base, repo, src }
}

fn lock(path: &Path) -> std::fs::File {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
        .unwrap()
}

fn require_admin_env_unset() {
    assert!(
        std::env::var_os("PANDA_REQUIRE_ADMIN_TESTS").is_none(),
        "exige administrador e PANDA_REQUIRE_ADMIN_TESTS está definida"
    );
}

#[test]
fn always_without_admin_fails_and_writes_nothing() {
    if is_elevated() {
        return; // com administrador a cópia é possível (teste abaixo)
    }
    let s = setup();
    let src = s.src.to_str().unwrap();
    let o = cli(
        s.base.path(),
        &[
            "--vss", "sempre", "snapshot", "create", &s.repo, "--dir", src,
        ],
    );
    assert!(!o.status.success());
    let t = text(&o);
    assert!(
        t.contains("administrador") && t.contains("nada foi gravado"),
        "{t}"
    );
    let o = cli(
        s.base.path(),
        &[
            "--json", "--vss", "sempre", "snapshot", "create", &s.repo, "--dir", src,
        ],
    );
    // Erros em JSON saem no stderr.
    let v: serde_json::Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(v["error"], "vss.not_elevated");
    let o = cli(s.base.path(), &["--json", "snapshot", "list", &s.repo]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 0, "nada pode ter sido gravado");
}

#[test]
fn auto_is_the_default_and_explains_files_in_use() {
    let _serial = panda_fs_windows::vss::test_support::serial();
    let s = setup();
    let src = s.src.to_str().unwrap();
    let held = lock(&s.src.join("banco.db"));
    // Sem --vss: modo automático.
    let o = cli(
        s.base.path(),
        &["snapshot", "create", &s.repo, "--dir", src],
    );
    assert!(o.status.success(), "{}", text(&o));
    let t = text(&o);
    if is_elevated() {
        assert!(t.contains("Lido de uma cópia de sombra (VSS)"), "{t}");
        assert!(t.contains("Todos os itens da pasta foram copiados."), "{t}");
    } else {
        require_admin_env_unset();
        assert!(t.contains("Cópia de sombra (VSS) não usada"), "{t}");
        assert!(t.contains("administrador"), "{t}");
        assert!(t.contains("banco.db"), "{t}");
    }
    let o = cli(
        s.base.path(),
        &["--json", "snapshot", "create", &s.repo, "--dir", src],
    );
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["vss"]["used"], is_elevated());
    if !is_elevated() {
        assert_eq!(v["vss"]["notUsedCode"], "vss.not_elevated");
        assert_eq!(v["skipped"][0]["reason"], "inUse");
    }
    // Nunca: sem linha sobre o VSS, item em uso listado.
    let o = cli(
        s.base.path(),
        &[
            "--vss", "nunca", "snapshot", "create", &s.repo, "--dir", src,
        ],
    );
    let t = text(&o);
    assert!(o.status.success(), "{t}");
    assert!(!t.contains("VSS"), "{t}");
    assert!(t.contains("banco.db"), "{t}");
    drop(held);
}

/// Monitor como administrador com cópia de sombra: as pastas do catálogo
/// precisam ser confirmadas no console (o catálogo pode ser alterado por
/// programas sem privilégio). Sem console: recusa, nada gravado.
#[test]
fn elevated_monitor_with_vss_requires_console_confirmation() {
    if !is_elevated() {
        require_admin_env_unset();
        eprintln!(
            "sem administrador: confirmação do monitor elevado não testada aqui (roda no CI)"
        );
        return;
    }
    let s = setup();
    let src = s.src.to_str().unwrap();
    let o = cli(
        s.base.path(),
        &["--vss", "nunca", "monitor", "add", &s.repo, "--dir", src],
    );
    assert!(o.status.success(), "{}", text(&o));
    let mut child = Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"))
        .arg("--data-dir")
        .arg(s.base.path())
        .args(["--json", "monitor", "run"])
        .env_remove("PANDA_LOG")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Sem a confirmação, o monitor rodaria para sempre: limite de tempo,
    // e o processo é encerrado antes de o teste falhar.
    let start = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > std::time::Duration::from_secs(120) {
            let _ = child.kill();
            let o = child.wait_with_output().unwrap();
            panic!("o monitor elevado rodou sem confirmação: {}", text(&o));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let o = child.wait_with_output().unwrap();
    assert!(!o.status.success());
    let t = text(&o);
    assert!(t.contains("ADMINISTRADOR") && t.contains(src), "{t}");
    assert!(t.contains("monitor.elevated_confirmation"), "{t}");
    let o = cli(s.base.path(), &["--json", "snapshot", "list", &s.repo]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 0, "nada pode ter sido gravado");
}

#[test]
fn always_with_admin_copies_the_locked_file() {
    if !is_elevated() {
        require_admin_env_unset();
        eprintln!("sem administrador: cópia de sombra não testada aqui (roda no CI)");
        return;
    }
    let _serial = panda_fs_windows::vss::test_support::serial();
    let s = setup();
    let src = s.src.to_str().unwrap();
    let held = lock(&s.src.join("banco.db"));
    let o = cli(
        s.base.path(),
        &[
            "--json", "--vss", "sempre", "snapshot", "create", &s.repo, "--dir", src,
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["vss"]["used"], true);
    assert_eq!(v["skipped"].as_array().unwrap().len(), 0, "{v}");
    let id = v["snapshotId"].as_str().unwrap().to_owned();
    drop(held);
    let dest = s.base.path().join("restaurado");
    let o = cli(
        s.base.path(),
        &["restore", &s.repo, &id, "--to", dest.to_str().unwrap()],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(std::fs::read(dest.join("banco.db")).unwrap(), b"banco");
}
