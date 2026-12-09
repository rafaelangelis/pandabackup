#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;
use std::ffi::OsStr;

fn req(v: serde_json::Value) -> Result<Plan, BridgeError> {
    serde_json::from_value::<CliRequest>(v).unwrap().plan()
}

#[test]
fn requests_become_fixed_arguments() {
    let p = req(serde_json::json!({"op": "repoList"})).unwrap();
    assert_eq!(p.args, ["repo", "list"]);
    assert!(p.stdin.is_empty() && !p.progress);
    let p = req(serde_json::json!({
        "op": "snapshotCreate", "repo": "C:\\R", "dir": "D:\\Docs", "password": "abc"
    }))
    .unwrap();
    assert_eq!(
        p.args,
        [
            "--senha-stdin",
            "snapshot",
            "create",
            "C:\\R",
            "--dir",
            "D:\\Docs"
        ]
    );
    assert_eq!(p.stdin.as_str(), "abc\n");
    assert!(p.progress);
    let p = req(serde_json::json!({
        "op": "repoInit", "path": "C:\\Novo", "password": "s3nha", "remember": true
    }))
    .unwrap();
    assert_eq!(
        p.args,
        ["--senha-stdin", "repo", "init", "--lembrar", "C:\\Novo"]
    );
    assert_eq!(p.stdin.as_str(), "s3nha\ns3nha\n");
}

#[test]
fn debug_never_shows_secrets() {
    let r: CliRequest = serde_json::from_value(serde_json::json!({
        "op": "repoInit", "path": "C:\\R", "password": "segredo-xyz", "remember": false
    }))
    .unwrap();
    let d = format!("{r:?}");
    assert_eq!(d, "CliRequest(repoInit)");
    assert_eq!(r.name(), "repoInit");
}

#[test]
fn unknown_operations_and_fields_are_refused() {
    assert!(serde_json::from_value::<CliRequest>(serde_json::json!({"op": "repoGc"})).is_err());
    assert!(
        serde_json::from_value::<CliRequest>(serde_json::json!({"op": "shell", "cmd": "x"}))
            .is_err()
    );
}

#[test]
fn values_that_would_become_options_or_relative_paths_are_refused() {
    for v in [
        serde_json::json!({"op": "snapshotList", "repo": "--local"}),
        serde_json::json!({"op": "snapshotList", "repo": "relativo\\repo"}),
        serde_json::json!({"op": "snapshotList", "repo": ""}),
        serde_json::json!({"op": "monitorPause", "folder": "--todas"}),
        serde_json::json!({"op": "monitorPause", "folder": "abc xyz"}),
        serde_json::json!({"op": "destSend", "id": "../../x"}),
        serde_json::json!({"op": "repoInit", "path": "C:\\R", "password": "a\nb", "remember": false}),
        serde_json::json!({"op": "destAddS3", "repo": "C:\\R", "url": "ftp://x", "region": "r",
            "accessKey": "k", "secret": "s"}),
        serde_json::json!({"op": "destAddSftp", "repo": "C:\\R", "target": "u@h/x",
            "fingerprint": "MD5:aa"}),
    ] {
        let e = req(v.clone())
            .err()
            .unwrap_or_else(|| panic!("aceitou {v}"));
        assert_eq!(e.code, "ui.bad_request", "{v}");
    }
}

/// A CLI de verdade, compilada no mesmo `target` (o `cargo test
/// --workspace` a compila antes).
fn real_cli() -> PathBuf {
    let me = std::env::current_exe().unwrap();
    me.ancestors()
        .map(|a| a.join(CLI_EXE))
        .find(|p| p.is_file())
        .unwrap_or_else(|| {
            panic!(
                "{CLI_EXE} não encontrada acima de {}: compile a CLI (cargo build -p panda-cli)",
                me.display()
            )
        })
}

#[test]
fn real_cli_end_to_end_with_progress_and_errors() {
    let exe = real_cli();
    let base = tempfile::tempdir().unwrap();
    let pre: Vec<&OsStr> = vec![
        OsStr::new("--data-dir"),
        base.path().as_os_str(),
        OsStr::new("--vss"),
        OsStr::new("nunca"),
    ];
    let go = |v: serde_json::Value, prog: &mut Vec<Value>| {
        run_with(&exe, &pre, req(v).unwrap(), |p| prog.push(p))
    };
    let mut prog = Vec::new();
    go(serde_json::json!({"op": "catalogInit"}), &mut prog).unwrap();
    let repo = base.path().join("repo");
    let src = base.path().join("origem");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.txt"), b"conteudo").unwrap();
    let repo_s = repo.to_str().unwrap();
    let src_s = src.to_str().unwrap();
    // Sem senha num repositório cifrado sem chave lembrada: erro de senha,
    // com código, para a tela pedir.
    let out = go(
        serde_json::json!({"op": "repoInit", "path": repo_s, "password": "senha-de-teste-123", "remember": false}),
        &mut prog,
    )
    .unwrap();
    assert!(out.data["recoveryKey"].as_str().unwrap().len() > 20);
    let e = go(
        serde_json::json!({"op": "snapshotCreate", "repo": repo_s, "dir": src_s}),
        &mut prog,
    )
    .unwrap_err();
    assert!(
        e.code.starts_with("cli.") || e.code.starts_with("repo."),
        "{e:?}"
    );
    assert!(!e.message.contains("senha-de-teste-123"));
    let out = go(
        serde_json::json!({"op": "snapshotCreate", "repo": repo_s, "dir": src_s, "password": "senha-de-teste-123"}),
        &mut prog,
    )
    .unwrap();
    assert!(out.data["snapshotId"].is_string());
    let last = prog.last().expect("houve progresso");
    assert_eq!(last["stage"], "backup");
    assert_eq!(last["finished"], true);
    assert_eq!(last["done"], 1);
    let out = go(
        serde_json::json!({"op": "repoStats", "repo": repo_s, "password": "senha-de-teste-123"}),
        &mut prog,
    )
    .unwrap();
    assert_eq!(out.data["snapshots"], 1);
    assert_eq!(out.data["logicalBytes"], 8);
    let list = go(serde_json::json!({"op": "repoList"}), &mut prog).unwrap();
    assert_eq!(list.data.as_array().unwrap().len(), 1);
}

#[test]
fn missing_cli_is_reported() {
    let e = run(
        Path::new("C:\\nao-existe\\pandabackup-cli.exe"),
        plan(&["repo", "list"], false),
        |_| {},
    )
    .unwrap_err();
    assert_eq!(e.code, "ui.cli_failed");
}
