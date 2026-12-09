//! Fase 9 ponta a ponta: cópia do repositório pela CLI real.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const PW: &str = "senha-de-teste-123";

fn cli(base: &Path, args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"))
        .arg("--data-dir")
        .arg(base)
        // Sem cópia de sombra (o VSS tem testes próprios).
        .args(["--vss", "nunca"])
        .args(args)
        .env_remove("PANDA_LOG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn out(o: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn json(o: &Output) -> serde_json::Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{}", out(o)))
}

fn err_json(o: &Output) -> serde_json::Value {
    serde_json::from_slice(&o.stderr).unwrap_or_else(|_| panic!("{}", out(o)))
}

#[test]
fn copy_send_verify_and_restore_from_the_copy() {
    let base = tempfile::tempdir().unwrap();
    let b = base.path();
    let repo = b.join("repo");
    let repo_s = repo.to_str().unwrap();
    let copy = b.join("copia");
    let copy_s = copy.to_str().unwrap();
    let src = b.join("origem");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::write(src.join("doc.txt"), b"documento importante").unwrap();
    std::fs::write(src.join("sub").join("dados.bin"), vec![9u8; 300_000]).unwrap();
    let pw = format!("{PW}\n");

    let o = cli(
        b,
        &["--senha-stdin", "repo", "init", "--kdf-minimo", repo_s],
        &format!("{PW}\n{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "snapshot",
            "create",
            repo_s,
            "--dir",
            src.to_str().unwrap(),
        ],
        &pw,
    );
    assert!(o.status.success(), "{}", out(&o));
    let snap = json(&o)["snapshotId"].as_str().unwrap().to_owned();

    // Cadastro: nada enviado, nenhuma senha pedida.
    let o = cli(b, &["destino", "adicionar", repo_s, "--pasta", copy_s], "");
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("Nada foi enviado ainda"), "{}", out(&o));
    assert!(std::fs::read_dir(&copy).unwrap().next().is_none());
    let o = cli(b, &["--json", "destino", "listar"], "");
    let list = json(&o);
    let id = list[0]["id"].as_str().unwrap().to_owned();
    assert!(list[0]["lastResult"].is_null());

    // Envio sem senha (entrada vazia), pelo começo do identificador.
    let o = cli(b, &["destino", "enviar", &id[..8]], "");
    assert!(o.status.success(), "{}", out(&o));
    assert!(
        out(&o).contains("Cópia completa: 1 snapshot(s)"),
        "{}",
        out(&o)
    );
    let o = cli(b, &["--json", "destino", "enviar", copy_s], "");
    let r = json(&o);
    assert_eq!(r["filesSent"], 0);
    assert_eq!(r["result"], "ok");

    // Conferência rápida (sem senha) e completa (com senha).
    let o = cli(b, &["destino", "verificar", &id], "");
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("cópia íntegra"));
    let o = cli(
        b,
        &["--senha-stdin", "destino", "verificar", &id, "--completo"],
        &pw,
    );
    assert!(o.status.success(), "{}", out(&o));
    assert!(
        out(&o).contains("1 snapshot(s) relidos e decifrados, 0 com problema"),
        "{}",
        out(&o)
    );

    // A cópia não pode ser aberta como se fosse o repositório.
    let o = cli(
        b,
        &["--senha-stdin", "--json", "snapshot", "list", copy_s],
        &pw,
    );
    assert!(!o.status.success());
    assert_eq!(err_json(&o)["error"], "engine.repository_is_a_copy");

    // O original "se perde": restauração da cópia.
    std::fs::rename(&repo, b.join("repo-perdido")).unwrap();
    let to = b.join("restaurado");
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "restore",
            repo_s,
            &snap,
            "--to",
            to.to_str().unwrap(),
            "--copia",
            &id,
        ],
        &pw,
    );
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("Restaurando da cópia"));
    assert_eq!(
        std::fs::read(to.join("doc.txt")).unwrap(),
        b"documento importante"
    );
    assert_eq!(
        std::fs::read(to.join("sub").join("dados.bin")).unwrap(),
        vec![9u8; 300_000]
    );

    // Remover o cadastro não apaga a cópia.
    let o = cli(b, &["destino", "remover", &id], "");
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("NÃO foi apagada"));
    assert!(copy.join("PANDA-REPOSITORY").is_file());
}

#[test]
fn a_disconnected_destination_says_so_and_the_next_send_continues() {
    let base = tempfile::tempdir().unwrap();
    let b = base.path();
    let repo = b.join("repo");
    let repo_s = repo.to_str().unwrap();
    let o = cli(
        b,
        &["--senha-stdin", "repo", "init", "--kdf-minimo", repo_s],
        &format!("{PW}\n{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let copy = b.join("disco").join("copia");
    std::fs::create_dir(b.join("disco")).unwrap();
    let o = cli(
        b,
        &[
            "destino",
            "adicionar",
            repo_s,
            "--pasta",
            copy.to_str().unwrap(),
        ],
        "",
    );
    assert!(o.status.success(), "{}", out(&o));
    // "Disco" tirado: a pasta some.
    std::fs::rename(b.join("disco"), b.join("disco-fora")).unwrap();
    let o = cli(
        b,
        &["--json", "destino", "enviar", copy.to_str().unwrap()],
        "",
    );
    assert!(!o.status.success());
    assert_eq!(
        err_json(&o)["error"],
        "destination.root_missing",
        "{}",
        out(&o)
    );
    let o = cli(b, &["destino", "listar"], "");
    assert!(
        out(&o).contains("PROBLEMA (destination.root_missing)"),
        "{}",
        out(&o)
    );
    std::fs::rename(b.join("disco-fora"), b.join("disco")).unwrap();
    let o = cli(b, &["destino", "enviar", copy.to_str().unwrap()], "");
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(b, &["destino", "listar"], "");
    assert!(out(&o).contains("último envio completo"), "{}", out(&o));
}

#[test]
fn unknown_or_ambiguous_destinations_are_refused() {
    let base = tempfile::tempdir().unwrap();
    let o = cli(base.path(), &["--json", "destino", "enviar", "abcdef"], "");
    assert!(!o.status.success());
    assert_eq!(err_json(&o)["error"], "destination.unknown");
}

/// Agente B2: `--usuario-rede` só vale pelo serviço (no usuário, o Windows
/// já usa a conexão dele) e nunca cadastra nada fora dele.
#[test]
fn network_user_is_refused_outside_the_service() {
    let base = tempfile::tempdir().unwrap();
    let b = base.path();
    let repo = b.join("repo");
    let repo_s = repo.to_str().unwrap();
    let o = cli(b, &["catalog", "init"], "");
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(
        b,
        &["--senha-stdin", "repo", "init", "--kdf-minimo", repo_s],
        &format!("{PW}\n{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(
        b,
        &[
            "--json",
            "--senha-stdin",
            "destino",
            "adicionar",
            repo_s,
            "--pasta",
            r"\servidor-inexistente\pasta\copia",
            "--usuario-rede",
            r"SERVIDOR\usuario",
        ],
        "senha-da-rede\n",
    );
    assert!(!o.status.success());
    let e = err_json(&o);
    assert_eq!(e["error"], "cli.args", "{}", out(&o));
    assert!(!out(&o).contains("senha-da-rede"));
    let o = cli(b, &["--json", "destino", "listar"], "");
    assert_eq!(json(&o).as_array().unwrap().len(), 0, "nada cadastrado");
    // Sem --pasta a opção nem é aceita.
    let o = cli(
        b,
        &[
            "destino",
            "adicionar",
            repo_s,
            "--sftp",
            "u@h/x",
            "--usuario-rede",
            "u",
        ],
        "",
    );
    assert!(!o.status.success());
}
