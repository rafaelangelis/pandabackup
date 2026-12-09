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

fn r(v: serde_json::Value) -> CliRequest {
    serde_json::from_value(v).unwrap()
}

#[test]
fn settings_requests_become_fixed_arguments() {
    let p = req(serde_json::json!({"op": "scheduleSet", "repo": "C:\\R", "task": "copyCheckFull", "every": "30d"})).unwrap();
    assert_eq!(
        p.args,
        [
            "agenda",
            "definir",
            "C:\\R",
            "conferencia-completa",
            "--a-cada=30d"
        ]
    );
    let p = req(serde_json::json!({"op": "scheduleOff", "repo": "C:\\R", "task": "retention"}))
        .unwrap();
    assert_eq!(p.args, ["agenda", "desligar", "C:\\R", "retencao"]);
    let p = req(serde_json::json!({"op": "scheduleRunNow", "repo": "C:\\R", "task": "repoCheck", "password": "pw"})).unwrap();
    assert_eq!(
        p.args,
        [
            "--senha-stdin",
            "agenda",
            "executar-agora",
            "C:\\R",
            "verificacao"
        ]
    );
    assert_eq!(p.stdin.as_str(), "pw\n");
    let p = req(serde_json::json!({
        "op": "retentionSet", "repo": "C:\\R",
        "rules": {"keepLast": 3, "keepMonthly": 12, "safetyDays": 7}
    }))
    .unwrap();
    assert_eq!(
        p.args,
        [
            "repo",
            "retencao",
            "definir",
            "C:\\R",
            "--manter-ultimos=3",
            "--manter-mensais=12",
            "--periodo-seguranca=7"
        ]
    );
    let p = req(serde_json::json!({"op": "gcPreview", "repo": "C:\\R"})).unwrap();
    assert_eq!(
        p.args,
        ["--senha-stdin", "repo", "gc", "--simular", "C:\\R"]
    );
    assert!(p.stdin.is_empty());
    let p = req(serde_json::json!({"op": "gcRun", "repo": "C:\\R"})).unwrap();
    assert_eq!(p.args, ["--senha-stdin", "repo", "gc", "C:\\R"]);
    // Senhas só pela entrada: atual, nova, nova de novo.
    let p = req(serde_json::json!({"op": "passwordChange", "repo": "C:\\R", "current": "velha", "new": "nova-senha"})).unwrap();
    assert_eq!(
        p.args,
        ["--senha-stdin", "repo", "senha", "trocar", "C:\\R"]
    );
    assert_eq!(p.stdin.as_str(), "velha\nnova-senha\nnova-senha\n");
    let p = req(serde_json::json!({"op": "passwordReset", "repo": "C:\\R", "recoveryKey": "AAAA-BBBB", "new": "nova-senha"})).unwrap();
    assert_eq!(
        p.args,
        ["--senha-stdin", "repo", "senha", "redefinir", "C:\\R"]
    );
    assert_eq!(p.stdin.as_str(), "AAAA-BBBB\nnova-senha\nnova-senha\n");
    let p = req(serde_json::json!({"op": "passwordForget", "repo": "C:\\R"})).unwrap();
    assert_eq!(p.args, ["repo", "senha", "esquecer", "C:\\R"]);
    let p = req(serde_json::json!({"op": "vssSet", "on": false})).unwrap();
    assert_eq!(p.args, ["agente", "vss", "desligar"]);
    let p = req(serde_json::json!({"op": "agentAdopt"})).unwrap();
    assert_eq!(p.args, ["agente", "adotar"]);
    for v in [
        serde_json::json!({"op": "passwordChange", "repo": "C:\\R", "current": "a", "new": "b"}),
        serde_json::json!({"op": "passwordReset", "repo": "C:\\R", "recoveryKey": "a", "new": "b"}),
    ] {
        assert!(!format!("{:?}", r(v.clone())).contains('"'), "{v}");
    }
}

#[test]
fn bad_settings_values_are_refused() {
    for v in [
        serde_json::json!({"op": "scheduleSet", "repo": "C:\\R", "task": "send", "every": "6"}),
        serde_json::json!({"op": "scheduleSet", "repo": "C:\\R", "task": "send", "every": "0h"}),
        serde_json::json!({"op": "scheduleSet", "repo": "C:\\R", "task": "send", "every": "-6h"}),
        serde_json::json!({"op": "scheduleSet", "repo": "C:\\R", "task": "send", "every": "6h --x"}),
        serde_json::json!({"op": "scheduleSet", "repo": "C:\\R", "task": "send", "every": "99999999d"}),
        serde_json::json!({"op": "retentionSet", "repo": "C:\\R", "rules": {}}),
        serde_json::json!({"op": "retentionSet", "repo": "C:\\R", "rules": {"keepLast": 0}}),
        serde_json::json!({"op": "retentionSet", "repo": "C:\\R", "rules": {"keepLast": 1, "safetyDays": 99999}}),
        serde_json::json!({"op": "retentionSet", "repo": "C:\\R", "rules": {"keepLast": 1, "safetyDays": 0}}),
        serde_json::json!({"op": "passwordChange", "repo": "C:\\R", "current": "a\nb", "new": "c"}),
        serde_json::json!({"op": "gcRun", "repo": "R"}),
    ] {
        assert!(req(v.clone()).is_err(), "{v}");
    }
    // Campos e tarefas fora da lista: nem chegam a virar pedido.
    for v in [
        serde_json::json!({"op": "retentionSet", "repo": "C:\\R", "rules": {"keepLast": 1, "keepForever": true}}),
        serde_json::json!({"op": "scheduleOff", "repo": "C:\\R", "task": "everything"}),
    ] {
        assert!(
            serde_json::from_value::<CliRequest>(v.clone()).is_err(),
            "{v}"
        );
    }
}

#[test]
fn only_a_closed_list_may_run_as_administrator() {
    for v in [
        serde_json::json!({"op": "retentionApply", "repo": "C:\\R"}),
        serde_json::json!({"op": "gcRun", "repo": "C:\\R"}),
        serde_json::json!({"op": "scheduleOff", "repo": "C:\\R", "task": "send"}),
        serde_json::json!({"op": "agentInstall"}),
        serde_json::json!({"op": "vssSet", "on": true}),
        serde_json::json!({"op": "passwordForget", "repo": "C:\\R"}),
    ] {
        assert!(r(v.clone()).may_elevate(), "{v}");
    }
    // Leitura, backup, restauração e prévias nunca rodam elevados.
    for v in [
        serde_json::json!({"op": "repoList"}),
        serde_json::json!({"op": "gcPreview", "repo": "C:\\R"}),
        serde_json::json!({"op": "retentionPreview", "repo": "C:\\R"}),
        serde_json::json!({"op": "snapshotCreate", "repo": "C:\\R", "dir": "D:\\x"}),
        serde_json::json!({"op": "restore", "repo": "C:\\R", "snapshot": "ab", "to": "E:\\N"}),
        serde_json::json!({"op": "passwordRemember", "repo": "C:\\R"}),
        serde_json::json!({"op": "vssState"}),
    ] {
        assert!(!r(v.clone()).may_elevate(), "{v}");
    }
}

#[test]
fn real_cli_settings_end_to_end() {
    let exe = real_cli();
    let base = tempfile::tempdir().unwrap();
    let pre: Vec<&OsStr> = vec![
        OsStr::new("--data-dir"),
        base.path().as_os_str(),
        OsStr::new("--vss"),
        OsStr::new("nunca"),
    ];
    let go = |v: serde_json::Value| run_with(&exe, &pre, req(v).unwrap(), |_| {});
    go(serde_json::json!({"op": "catalogInit"})).unwrap();
    let repo = base.path().join("repo");
    let src = base.path().join("origem");
    std::fs::create_dir_all(&src).unwrap();
    let repo_s = repo.to_str().unwrap();
    let src_s = src.to_str().unwrap();
    let pw = "senha-config-123";
    go(serde_json::json!({"op": "repoInit", "path": repo_s, "password": pw, "remember": false}))
        .unwrap();
    for n in 0..3 {
        std::fs::write(src.join("a.txt"), format!("versao {n}")).unwrap();
        go(serde_json::json!({"op": "snapshotCreate", "repo": repo_s, "dir": src_s, "password": pw})).unwrap();
    }
    // Agenda: padrão, mudar, desligar.
    let a = go(serde_json::json!({"op": "scheduleShow", "repo": repo_s})).unwrap();
    assert_eq!(a.data["agendas"].as_array().unwrap().len(), 5);
    let s =
        go(serde_json::json!({"op": "scheduleSet", "repo": repo_s, "task": "send", "every": "6h"}))
            .unwrap();
    assert_eq!(s.data["everyMinutes"], 360);
    // Rodar agora: uma linha por execução, devolvida como lista.
    let n = go(serde_json::json!({"op": "scheduleRunNow", "repo": repo_s, "task": "repoCheck", "password": pw})).unwrap();
    assert_eq!(n.data.as_array().unwrap().len(), 1, "{:?}", n.data);
    assert_eq!(n.data[0]["resultado"], "ok");
    for name in ["copia", "copia2"] {
        let d = base.path().join(name);
        go(serde_json::json!({"op": "destAddFolder", "repo": repo_s, "path": d.to_str().unwrap()}))
            .unwrap();
    }
    let n =
        go(serde_json::json!({"op": "scheduleRunNow", "repo": repo_s, "task": "send"})).unwrap();
    assert_eq!(
        n.data.as_array().unwrap().len(),
        2,
        "uma por destino: {:?}",
        n.data
    );
    let s =
        go(serde_json::json!({"op": "scheduleOff", "repo": repo_s, "task": "repoCheck"})).unwrap();
    assert_eq!(s.data["enabled"], false);
    // Retenção: regras, prévia (nada marcado), aplicar (marca), coleta
    // ainda sem nada vencido (período de segurança).
    let r0 = go(serde_json::json!({"op": "retentionShow", "repo": repo_s})).unwrap();
    assert!(r0.data["policy"].is_null());
    go(serde_json::json!({"op": "retentionSet", "repo": repo_s, "rules": {"keepLast": 1, "safetyDays": 1}})).unwrap();
    let p =
        go(serde_json::json!({"op": "retentionPreview", "repo": repo_s, "password": pw})).unwrap();
    assert_eq!(p.data["toMark"].as_array().unwrap().len(), 2);
    let r1 = go(serde_json::json!({"op": "retentionShow", "repo": repo_s})).unwrap();
    assert!(
        r1.data["removals"].as_array().unwrap().is_empty(),
        "prévia não marca"
    );
    go(serde_json::json!({"op": "retentionApply", "repo": repo_s, "password": pw})).unwrap();
    let r2 = go(serde_json::json!({"op": "retentionShow", "repo": repo_s})).unwrap();
    assert_eq!(r2.data["removals"].as_array().unwrap().len(), 2);
    // Desfazer a marca de um: ele sai da lista de remoção.
    let first = r2.data["removals"][0]["snapshotId"]
        .as_str()
        .unwrap()
        .to_owned();
    go(serde_json::json!({"op": "snapshotUnmark", "repo": repo_s, "snapshot": first, "password": pw})).unwrap();
    let r3 = go(serde_json::json!({"op": "retentionShow", "repo": repo_s})).unwrap();
    let still: Vec<_> = r3.data["removals"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["snapshotId"] == first.as_str())
        .collect();
    assert!(still.is_empty(), "{:?}", r3.data);
    go(serde_json::json!({"op": "retentionApply", "repo": repo_s, "password": pw})).unwrap();
    let g = go(serde_json::json!({"op": "gcPreview", "repo": repo_s, "password": pw})).unwrap();
    assert!(g.data["due"].as_array().unwrap().is_empty());
    assert_eq!(g.data["waiting"], 2);
    go(serde_json::json!({"op": "gcRun", "repo": repo_s, "password": pw})).unwrap();
    let list = go(serde_json::json!({"op": "snapshotList", "repo": repo_s})).unwrap();
    assert_eq!(
        list.data.as_array().unwrap().len(),
        3,
        "nada apagado dentro do prazo"
    );
    // Senha: trocar, a velha não abre mais; lembrar e esquecer.
    let novo = "senha-nova-456";
    go(serde_json::json!({"op": "passwordChange", "repo": repo_s, "current": pw, "new": novo}))
        .unwrap();
    let e = go(serde_json::json!({"op": "repoStats", "repo": repo_s, "password": pw})).unwrap_err();
    assert!(e.code.starts_with("repo."), "{e:?}");
    go(serde_json::json!({"op": "passwordRemember", "repo": repo_s, "password": novo})).unwrap();
    go(serde_json::json!({"op": "repoStats", "repo": repo_s})).unwrap();
    go(serde_json::json!({"op": "passwordForget", "repo": repo_s})).unwrap();
    let e = go(serde_json::json!({"op": "repoStats", "repo": repo_s})).unwrap_err();
    assert!(
        e.code.starts_with("cli.") || e.code.starts_with("repo."),
        "{e:?}"
    );
    // Senha nova fraca: recusada com código, sem trocar.
    let e = go(serde_json::json!({"op": "passwordChange", "repo": repo_s, "current": novo, "new": "curta"})).unwrap_err();
    assert!(!e.message.contains("curta"), "{e:?}");
    go(serde_json::json!({"op": "repoStats", "repo": repo_s, "password": novo})).unwrap();
}

#[test]
fn a_cli_refusing_the_arguments_is_an_error_not_problems_found() {
    // Erro de uso sai com o código 2, o mesmo de "problemas encontrados":
    // sem relatório na saída, é erro (antes a tela mostrava sucesso).
    let exe = real_cli();
    let base = tempfile::tempdir().unwrap();
    let pre: Vec<&OsStr> = vec![OsStr::new("--data-dir"), base.path().as_os_str()];
    let e = run_with(
        &exe,
        &pre,
        plan(
            &[
                "repo",
                "retencao",
                "definir",
                "C:\\R",
                "--periodo-seguranca=0",
            ],
            false,
        ),
        |_| {},
    )
    .unwrap_err();
    assert_eq!(e.code, "cli.usage", "{e:?}");
    assert!(e.message.contains("periodo-seguranca"), "{e:?}");
}
