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

    // Fase 12b: explorar, histórico e restaurar de verdade.
    let snap = out_id(&go(
        serde_json::json!({"op": "snapshotList", "repo": repo_s}),
        &mut prog,
    ));
    let pw = "senha-de-teste-123";
    let l = go(
        serde_json::json!({"op": "snapshotExplore", "repo": repo_s, "snapshot": snap, "folder": [], "password": pw}),
        &mut prog,
    )
    .unwrap();
    assert_eq!(l.data["entries"][0]["name"], "a.txt");
    let v = go(
        serde_json::json!({"op": "historyVersions", "repo": repo_s, "file": src.join("a.txt").to_str().unwrap()}),
        &mut prog,
    )
    .unwrap();
    assert_eq!(v.data["entries"][0]["number"], 1);
    let to = base.path().join("restaurado");
    prog.clear();
    let r = go(
        serde_json::json!({"op": "restore", "repo": repo_s, "snapshot": snap, "to": to.to_str().unwrap(), "password": pw}),
        &mut prog,
    )
    .unwrap();
    assert_eq!(r.data["files"], 1);
    assert_eq!(std::fs::read(to.join("a.txt")).unwrap(), b"conteudo");
    let last = prog.last().expect("houve progresso");
    assert_eq!(
        (&last["stage"], &last["finished"]),
        (&Value::from("restore"), &Value::from(true))
    );
    // A pasta de destino já existe: recusado, nada sobrescrito.
    let e = go(
        serde_json::json!({"op": "restore", "repo": repo_s, "snapshot": snap, "to": to.to_str().unwrap(), "password": pw}),
        &mut prog,
    )
    .unwrap_err();
    assert!(
        e.code.starts_with("restore.") || e.code.starts_with("cli."),
        "{e:?}"
    );
    let to2 = base.path().join("versao");
    go(
        serde_json::json!({"op": "restoreVersion", "repo": repo_s, "file": src.join("a.txt").to_str().unwrap(), "version": 1, "to": to2.to_str().unwrap(), "password": pw}),
        &mut prog,
    )
    .unwrap();
    assert_eq!(std::fs::read(to2.join("a.txt")).unwrap(), b"conteudo");
}

fn out_id(r: &Result<CliOutput, BridgeError>) -> String {
    r.as_ref().unwrap().data[0]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn history_explore_and_restore_arguments() {
    let p =
        req(serde_json::json!({"op": "historyTimeline", "repo": "C:\\R", "folder": "D:\\Docs"}))
            .unwrap();
    assert_eq!(
        p.args,
        ["history", "timeline", "--catalogo", "C:\\R", "D:\\Docs"]
    );
    assert!(p.stdin.is_empty());
    let p = req(serde_json::json!({"op": "historyDeleted", "repo": "C:\\R"})).unwrap();
    assert_eq!(p.args, ["history", "deleted", "--catalogo", "C:\\R"]);
    let p = req(serde_json::json!({
        "op": "snapshotExplore", "repo": "C:\\R", "snapshot": "ab-12",
        "folder": ["Fotos", "-2024"], "password": "pw"
    }))
    .unwrap();
    assert_eq!(
        p.args,
        [
            "--senha-stdin",
            "snapshot",
            "explorar",
            "C:\\R",
            "ab-12",
            "--pasta=Fotos\\-2024"
        ]
    );
    assert_eq!(p.stdin.as_str(), "pw\n");
    let p = req(serde_json::json!({
        "op": "restore", "repo": "C:\\R", "snapshot": "ab-12", "to": "E:\\Novo",
        "path": ["Fotos"], "copy": "cd34", "downloadTo": "E:\\Baixar"
    }))
    .unwrap();
    assert_eq!(
        p.args,
        [
            "--senha-stdin",
            "restore",
            "C:\\R",
            "ab-12",
            "--to",
            "E:\\Novo",
            "--path=Fotos",
            "--copia",
            "cd34",
            "--baixar-em",
            "E:\\Baixar"
        ]
    );
    assert!(p.progress);
    let p = req(serde_json::json!({
        "op": "restoreVersion", "repo": "C:\\R", "file": "D:\\a.txt", "version": 3, "to": "E:\\N"
    }))
    .unwrap();
    assert_eq!(
        p.args,
        [
            "--senha-stdin",
            "restore",
            "C:\\R",
            "--file",
            "D:\\a.txt",
            "--versao",
            "3",
            "--to",
            "E:\\N"
        ]
    );
}

#[test]
fn bad_inner_paths_and_targets_are_refused() {
    for folder in [
        serde_json::json!([".."]),
        serde_json::json!(["a\\b"]),
        serde_json::json!(["a/b"]),
        serde_json::json!([""]),
        serde_json::json!(["x\u{1}"]),
    ] {
        let e = req(serde_json::json!({
            "op": "snapshotExplore", "repo": "C:\\R", "snapshot": "ab", "folder": folder
        }));
        assert!(e.is_err(), "{folder}");
    }
    // Destino relativo, cópia com id inválido, caminho vazio, versão 0.
    for v in [
        serde_json::json!({"op": "restore", "repo": "C:\\R", "snapshot": "ab", "to": "Novo"}),
        serde_json::json!({"op": "restore", "repo": "C:\\R", "snapshot": "ab", "to": "E:\\N", "copy": "--x"}),
        serde_json::json!({"op": "restore", "repo": "C:\\R", "snapshot": "ab", "to": "E:\\N", "path": []}),
        serde_json::json!({"op": "restore", "repo": "C:\\R", "snapshot": "../x", "to": "E:\\N"}),
        serde_json::json!({"op": "restoreVersion", "repo": "C:\\R", "file": "D:\\a", "version": 0, "to": "E:\\N"}),
        serde_json::json!({"op": "historyVersions", "repo": "C:\\R", "file": "a.txt"}),
    ] {
        assert!(req(v.clone()).is_err(), "{v}");
    }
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
