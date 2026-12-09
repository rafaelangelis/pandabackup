#![allow(clippy::unwrap_used, clippy::expect_used)]
//! O canal inteiro (pipes, PID, usuário, entrada/saídas) com a CLI de
//! verdade iniciada SEM elevação: o mesmo caminho, só sem o UAC. A
//! elevação real roda no CI (terminal de administrador: sem pergunta).
use super::*;
use crate::bridge::CliRequest;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

fn real_cli() -> std::path::PathBuf {
    let me = std::env::current_exe().unwrap();
    me.ancestors()
        .map(|a| a.join(crate::bridge::CLI_EXE))
        .find(|p| p.is_file())
        .expect("compile a CLI (cargo build -p panda-cli)")
}

struct Plain(Mutex<Child>);

impl Launched for Plain {
    fn pid(&self) -> u32 {
        self.0.lock().unwrap().id()
    }

    fn wait(&self, limit: Option<Duration>) -> Result<Option<i32>, BridgeError> {
        let end = limit.map(|d| Instant::now() + d);
        loop {
            if let Some(s) = self.0.lock().unwrap().try_wait().unwrap() {
                return Ok(Some(s.code().unwrap_or(-1)));
            }
            if end.is_some_and(|e| Instant::now() >= e) {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn spawn(exe: &Path, args: &[String]) -> Box<dyn Launched> {
    // Como o UAC: nada herdado da janela.
    let c = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    Box::new(Plain(Mutex::new(c)))
}

fn req(v: serde_json::Value) -> Plan {
    serde_json::from_value::<CliRequest>(v)
        .unwrap()
        .plan()
        .unwrap()
}

fn prefix(base: &Path) -> Vec<String> {
    vec![
        "--data-dir".into(),
        base.display().to_string(),
        "--vss".into(),
        "nunca".into(),
    ]
}

#[test]
fn secrets_results_progress_and_errors_cross_the_channel() {
    let exe = real_cli();
    let base = tempfile::tempdir().unwrap();
    let pre = prefix(base.path());
    let go = |v: serde_json::Value, prog: &mut Vec<Value>| {
        run_via_channel(&pre, req(v), |p| prog.push(p), |a| Ok(spawn(&exe, a)))
    };
    let mut prog = Vec::new();
    go(serde_json::json!({"op": "catalogInit"}), &mut prog).unwrap();
    let repo = base.path().join("repo");
    let src = base.path().join("origem");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.txt"), b"conteudo").unwrap();
    let (repo_s, src_s) = (repo.to_str().unwrap(), src.to_str().unwrap());
    // Senha pela entrada (pipe), duas vezes: nada na linha de comando.
    let out = go(
        serde_json::json!({"op": "repoInit", "path": repo_s, "password": "senha-canal-123", "remember": false}),
        &mut prog,
    )
    .unwrap();
    assert!(out.data["recoveryKey"].as_str().unwrap().len() > 20);
    // Progresso pela saída de erro.
    go(
        serde_json::json!({"op": "snapshotCreate", "repo": repo_s, "dir": src_s, "password": "senha-canal-123"}),
        &mut prog,
    )
    .unwrap();
    assert!(!prog.is_empty(), "o progresso chegou pelo canal");
    // Erro com código, sem a senha na mensagem.
    let e = go(
        serde_json::json!({"op": "repoStats", "repo": repo_s, "password": "senha-errada-456"}),
        &mut prog,
    )
    .unwrap_err();
    assert!(e.code.starts_with("repo."), "{e:?}");
    assert!(!e.message.contains("senha-errada-456"));
    // Sem a linha da senha: a CLI recebe o fim da entrada e responde.
    let e = go(
        serde_json::json!({"op": "repoStats", "repo": repo_s}),
        &mut prog,
    )
    .unwrap_err();
    assert!(
        e.code.starts_with("cli.") || e.code.starts_with("repo."),
        "{e:?}"
    );
}

fn swap(args: &[String], key: &str, value: &str) -> Vec<String> {
    args.iter()
        .map(|a| {
            if a.starts_with(&format!("{key}=")) {
                format!("{key}={value}")
            } else {
                a.clone()
            }
        })
        .collect()
}

#[test]
fn another_windows_user_is_refused_with_its_reason() {
    let exe = real_cli();
    let base = tempfile::tempdir().unwrap();
    let e = run_via_channel(
        &prefix(base.path()),
        req(serde_json::json!({"op": "catalogStatus"})),
        |_| {},
        |a| {
            Ok(spawn(
                &exe,
                &swap(a, "--canal-usuario", "S-1-5-21-1-2-3-4242"),
            ))
        },
    )
    .unwrap_err();
    assert_eq!(e.code, "ui.admin_other_user", "{e:?}");
}

#[test]
fn the_cli_refuses_pipes_from_another_process() {
    // PID combinado diferente de quem criou os pipes: a CLI não liga.
    let exe = real_cli();
    let base = tempfile::tempdir().unwrap();
    let t = Instant::now();
    let e = run_via_channel(
        &prefix(base.path()),
        req(serde_json::json!({"op": "catalogStatus"})),
        |_| {},
        |a| Ok(spawn(&exe, &swap(a, "--canal-pid", "4"))),
    )
    .unwrap_err();
    assert_eq!(e.code, "ui.admin_failed", "{e:?}");
    assert!(t.elapsed() < Duration::from_secs(30));
}

#[test]
fn an_intruder_on_the_pipes_cancels_the_request() {
    // O "processo do Windows" não conecta; outro (este teste) conecta no
    // lugar dele: o pedido é abandonado.
    let base = tempfile::tempdir().unwrap();
    let held = Mutex::new(Vec::new());
    let e = run_via_channel(
        &prefix(base.path()),
        req(serde_json::json!({"op": "catalogStatus"})),
        |_| {},
        |a| {
            let name = a
                .iter()
                .find_map(|x| x.strip_prefix("--canal="))
                .unwrap()
                .to_owned();
            for s in SUFFIXES {
                held.lock().unwrap().push(
                    PipeConn::connect_identify(&format!("{name}-{s}"), Duration::from_secs(5))
                        .unwrap(),
                );
            }
            let other = Command::new("cmd.exe")
                .args(["/c", "ping -n 3 127.0.0.1 >nul"])
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            Ok(Box::new(Plain(Mutex::new(other))) as Box<dyn Launched>)
        },
    )
    .unwrap_err();
    assert_eq!(e.code, "ui.admin_channel", "{e:?}");
}

#[test]
fn a_process_that_ends_without_connecting_or_a_refused_launch_does_not_hang() {
    let base = tempfile::tempdir().unwrap();
    let t = Instant::now();
    let e = run_via_channel(
        &prefix(base.path()),
        req(serde_json::json!({"op": "catalogStatus"})),
        |_| {},
        |_| {
            let c = Command::new("cmd.exe")
                .args(["/c", "exit 3"])
                .spawn()
                .unwrap();
            Ok(Box::new(Plain(Mutex::new(c))) as Box<dyn Launched>)
        },
    )
    .unwrap_err();
    assert_eq!(e.code, "ui.admin_failed");
    assert!(e.message.contains('3'), "{e:?}");
    let e = run_via_channel(
        &prefix(base.path()),
        req(serde_json::json!({"op": "catalogStatus"})),
        |_| {},
        |_| {
            Err(BridgeError {
                code: "ui.admin_cancelled".into(),
                message: "recusado".into(),
            })
        },
    )
    .unwrap_err();
    assert_eq!(e.code, "ui.admin_cancelled");
    assert!(t.elapsed() < Duration::from_secs(20));
}

#[test]
fn real_elevation_runs_the_cli_as_administrator() {
    // Com UAC (máquina comum), o Windows mostraria a pergunta: só roda num
    // processo já administrador (CI), onde o `runas` não pergunta.
    if !panda_fs_windows::token::current_is_admin() {
        assert!(
            std::env::var_os("PANDA_REQUIRE_ADMIN_TESTS").is_none(),
            "exige administrador e PANDA_REQUIRE_ADMIN_TESTS está definida"
        );
        eprintln!("sem administrador: elevação real não testada aqui (roda no CI)");
        return;
    }
    let exe = real_cli();
    let base = tempfile::tempdir().unwrap();
    let pre = prefix(base.path());
    run_admin(
        &exe,
        &pre,
        req(serde_json::json!({"op": "catalogInit"})),
        |_| {},
    )
    .unwrap();
    let out = run_admin(
        &exe,
        &pre,
        req(serde_json::json!({"op": "catalogStatus"})),
        |_| {},
    )
    .unwrap();
    assert!(out.data.is_object(), "{:?}", out.data);
    // O catálogo foi criado na pasta pedida (mesmo usuário, elevado).
    assert!(base.path().join("PandaBackup").is_dir());
}
