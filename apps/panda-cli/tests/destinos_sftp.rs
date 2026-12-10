//! Fase 9b ponta a ponta: destino SFTP pela CLI real, contra um servidor
//! OpenSSH de verdade (ver `scripts/sftp-teste/`). Sem as variáveis
//! `PANDA_SFTP_TEST_*` os testes avisam e passam, exceto com
//! `PANDA_REQUIRE_SFTP_TESTS=1` (CI).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const PW: &str = "senha-do-repositorio-123";

struct Server {
    host: String,
    port: String,
    user: String,
    key: String,
    password: String,
    dir: String,
}

fn server() -> Option<Server> {
    let var = |k: &str| std::env::var(format!("PANDA_SFTP_TEST_{k}")).ok();
    let (Some(host), Some(port), Some(user), Some(key), Some(pw), Some(dir)) = (
        var("HOST"),
        var("PORT"),
        var("USER"),
        var("KEY"),
        var("PASSWORD_FILE"),
        var("DIR"),
    ) else {
        assert!(
            std::env::var("PANDA_REQUIRE_SFTP_TESTS").as_deref() != Ok("1"),
            "PANDA_REQUIRE_SFTP_TESTS=1 mas o servidor SFTP de teste não foi configurado"
        );
        eprintln!("AVISO: servidor SFTP de teste não configurado; teste pulado");
        return None;
    };
    Some(Server {
        host,
        port,
        user,
        key,
        password: std::fs::read_to_string(pw).unwrap().trim().to_owned(),
        dir,
    })
}

impl Server {
    /// Pasta nova no servidor, como a CLI recebe.
    fn fresh(&self, tag: &str) -> String {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!(
            "{}@{}:{}{}/cli-{tag}-{}-{unique}",
            self.user,
            self.host,
            self.port,
            self.dir,
            std::process::id()
        )
    }

    fn fingerprint(&self) -> String {
        let t = panda_storage::SftpTarget::new(
            &self.user,
            &self.host,
            self.port.parse().unwrap(),
            &self.dir,
        )
        .unwrap();
        panda_storage::sftp::probe_host_key(&t).unwrap().fingerprint
    }
}

fn cli(base: &Path, args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"))
        .arg("--data-dir")
        .arg(base)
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

/// Código do erro em JSON (na saída de erro, depois dos prompts).
fn err_code(o: &Output) -> String {
    let e = String::from_utf8_lossy(&o.stderr);
    let at = e
        .rfind("{\"error\"")
        .unwrap_or_else(|| panic!("sem erro JSON: {}", out(o)));
    let v: serde_json::Value =
        serde_json::from_str(e[at..].trim()).unwrap_or_else(|_| panic!("{}", out(o)));
    v["error"].as_str().unwrap().to_owned()
}

/// Repositório cifrado com um snapshot; devolve (repo, id do snapshot).
fn repo_with_snapshot(b: &Path) -> (PathBuf, String) {
    let repo = b.join("repo");
    let src = b.join("origem");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::write(src.join("doc.txt"), b"documento importante").unwrap();
    std::fs::write(src.join("sub").join("dados.bin"), vec![9u8; 300_000]).unwrap();
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "repo",
            "init",
            "--kdf-minimo",
            repo.to_str().unwrap(),
        ],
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
            repo.to_str().unwrap(),
            "--dir",
            src.to_str().unwrap(),
        ],
        &format!("{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    (repo, json(&o)["snapshotId"].as_str().unwrap().to_owned())
}

/// Algum arquivo debaixo de `dir` contém `needle`?
fn any_file_contains(dir: &Path, needle: &[u8]) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else if std::fs::read(e.path())
                .unwrap()
                .windows(needle.len())
                .any(|w| w == needle)
            {
                return Some(e.path());
            }
        }
    }
    None
}

#[test]
fn password_destination_from_registration_to_restore() {
    let Some(srv) = server() else { return };
    let base = tempfile::tempdir().unwrap();
    let b = base.path();
    let (repo, snap) = repo_with_snapshot(b);
    let repo_s = repo.to_str().unwrap();
    let loc = srv.fresh("senha");
    let fp = srv.fingerprint();
    let server_pw = format!("{}\n", srv.password);

    // Com --senha-stdin, a impressão digital é obrigatória.
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "destino",
            "adicionar",
            repo_s,
            "--sftp",
            &loc,
        ],
        &server_pw,
    );
    assert_eq!(err_code(&o), "cli.fingerprint_required", "{}", out(&o));
    // Impressão errada: nada cadastrado, e a verdadeira aparece.
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "destino",
            "adicionar",
            repo_s,
            "--sftp",
            &loc,
            "--impressao",
            "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        ],
        &server_pw,
    );
    assert_eq!(
        err_code(&o),
        "destination.host_key_not_confirmed",
        "{}",
        out(&o)
    );
    assert!(out(&o).contains(&fp), "{}", out(&o));
    let o = cli(b, &["--json", "destino", "listar"], "");
    assert_eq!(json(&o), serde_json::json!([]));
    // Senha do servidor errada: nada cadastrado.
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "destino",
            "adicionar",
            repo_s,
            "--sftp",
            &loc,
            "--impressao",
            &fp,
        ],
        "senha-errada-do-servidor\n",
    );
    assert_eq!(err_code(&o), "destination.auth_failed", "{}", out(&o));
    assert!(!out(&o).contains("senha-errada-do-servidor"));

    // Certo.
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "destino",
            "adicionar",
            repo_s,
            "--sftp",
            &loc,
            "--impressao",
            &fp,
        ],
        &server_pw,
    );
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("Nada foi enviado ainda"), "{}", out(&o));
    let o = cli(b, &["--json", "destino", "listar"], "");
    let list = json(&o);
    let id = list[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(list[0]["kind"], "sftp");
    assert_eq!(list[0]["sftp"]["hostKeyFingerprint"], fp.as_str());
    assert_eq!(list[0]["sftp"]["auth"], "password");
    assert_eq!(list[0]["secretSaved"], true);
    let o = cli(b, &["destino", "listar"], "");
    assert!(out(&o).contains("guardada neste computador"), "{}", out(&o));

    // Envio e conferência sem digitar nada.
    let o = cli(b, &["destino", "enviar", &id[..8]], "");
    assert!(o.status.success(), "{}", out(&o));
    assert!(
        out(&o).contains("Cópia completa: 1 snapshot(s)"),
        "{}",
        out(&o)
    );
    let o = cli(b, &["destino", "verificar", &id], "");
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("cópia íntegra"), "{}", out(&o));
    // Completa: só baixando.
    let pw = format!("{PW}\n");
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "destino",
            "verificar",
            &id,
            "--completo",
        ],
        &pw,
    );
    assert_eq!(err_code(&o), "destination.download_required", "{}", out(&o));
    let conf = b.join("conferencia");
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "destino",
            "verificar",
            &id,
            "--completo",
            "--baixar-em",
            conf.to_str().unwrap(),
        ],
        &pw,
    );
    assert!(o.status.success(), "{}", out(&o));
    assert!(
        out(&o).contains("1 snapshot(s) relidos e decifrados, 0 com problema"),
        "{}",
        out(&o)
    );

    // A senha do servidor não aparece em nenhum arquivo do aplicativo
    // (catálogo, logs, configuração, arquivo do segredo).
    assert_eq!(any_file_contains(b, srv.password.as_bytes()), None);

    // Senha nova errada: recusada e a guardada continua valendo.
    let o = cli(
        b,
        &["--senha-stdin", "--json", "destino", "senha", &id],
        "outra-senha-errada\n",
    );
    assert_eq!(err_code(&o), "destination.auth_failed", "{}", out(&o));
    let o = cli(b, &["destino", "enviar", &id], "");
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(b, &["--senha-stdin", "destino", "senha", &id], &server_pw);
    assert!(o.status.success(), "{}", out(&o));

    // O original se perde: restauração baixando a cópia.
    std::fs::rename(&repo, b.join("repo-perdido")).unwrap();
    let to = b.join("restaurado");
    let dl = b.join("resgate");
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
            "--baixar-em",
            dl.to_str().unwrap(),
        ],
        &pw,
    );
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("Cópia baixada e conferida"), "{}", out(&o));
    assert_eq!(
        std::fs::read(to.join("doc.txt")).unwrap(),
        b"documento importante"
    );
    assert_eq!(
        std::fs::read(to.join("sub").join("dados.bin")).unwrap(),
        vec![9u8; 300_000]
    );

    // Remover apaga a senha guardada (não a cópia).
    let secret = b
        .join("PandaBackup")
        .join("keys")
        .join(format!("destino-{id}.segredo"));
    assert!(secret.is_file(), "{}", secret.display());
    let o = cli(b, &["destino", "remover", &id], "");
    assert!(o.status.success(), "{}", out(&o));
    assert!(!secret.exists());
}

#[test]
fn key_destination_asks_to_confirm_the_server_key() {
    let Some(srv) = server() else { return };
    let base = tempfile::tempdir().unwrap();
    let b = base.path();
    let (repo, _) = repo_with_snapshot(b);
    let repo_s = repo.to_str().unwrap();
    let loc = srv.fresh("chave");
    let fp = srv.fingerprint();
    let add = |answer: &str| {
        cli(
            b,
            &[
                "--json",
                "destino",
                "adicionar",
                repo_s,
                "--sftp",
                &loc,
                "--chave",
                &srv.key,
            ],
            answer,
        )
    };
    // A impressão é mostrada; qualquer coisa que não seja "sim" recusa.
    let o = add("nao\n");
    assert_eq!(
        err_code(&o),
        "destination.host_key_not_confirmed",
        "{}",
        out(&o)
    );
    assert!(out(&o).contains(&fp), "{}", out(&o));
    let o = add("");
    assert_eq!(
        err_code(&o),
        "destination.host_key_not_confirmed",
        "{}",
        out(&o)
    );
    let o = add("sim\n");
    assert!(o.status.success(), "{}", out(&o));
    let id = json(&o)["id"].as_str().unwrap().to_owned();
    let o = cli(b, &["--json", "destino", "listar"], "");
    let l = json(&o);
    assert_eq!(l[0]["sftp"]["auth"], "key");
    assert_eq!(l[0]["secretSaved"], false);
    // Chave sem frase: não há senha para guardar.
    let o = cli(b, &["--json", "destino", "senha", &id], "");
    assert_eq!(err_code(&o), "destination.no_secret", "{}", out(&o));
    let o = cli(b, &["destino", "enviar", &id], "");
    assert!(o.status.success(), "{}", out(&o));
    // Confiar sem troca: nada muda, nada perguntado.
    let o = cli(b, &["destino", "confiar", &id], "");
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("continua a mesma"), "{}", out(&o));
    // Pela localização também se acha o destino.
    let o = cli(b, &["destino", "verificar", &loc], "");
    assert!(o.status.success(), "{}", out(&o));
    // --baixar-em é só para SFTP; pasta local não aceita.
    let local = b.join("copia-local");
    let o = cli(
        b,
        &[
            "destino",
            "adicionar",
            repo_s,
            "--pasta",
            local.to_str().unwrap(),
        ],
        "",
    );
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "destino",
            "verificar",
            local.to_str().unwrap(),
            "--completo",
            "--baixar-em",
            b.join("x").to_str().unwrap(),
        ],
        &format!("{PW}\n"),
    );
    assert_eq!(err_code(&o), "cli.args", "{}", out(&o));
}

/// R135: computador novo, sem cadastro, só com a cópia no servidor SFTP.
#[test]
fn a_new_computer_recovers_from_the_server_copy_alone() {
    let Some(srv) = server() else { return };
    let old = tempfile::tempdir().unwrap();
    let b = old.path();
    let (repo, snap) = repo_with_snapshot(b);
    let loc = srv.fresh("recuperar");
    let fp = srv.fingerprint();
    let server_pw = format!("{}\n", srv.password);
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "destino",
            "adicionar",
            repo.to_str().unwrap(),
            "--sftp",
            &loc,
            "--impressao",
            &fp,
        ],
        &server_pw,
    );
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(b, &["--json", "destino", "listar"], "");
    let id = json(&o)[0]["id"].as_str().unwrap().to_owned();
    let o = cli(b, &["destino", "enviar", &id], "");
    assert!(o.status.success(), "{}", out(&o));

    let new = tempfile::tempdir().unwrap();
    let n = new.path();
    let to = n.join("baixada");
    let to_s = to.to_str().unwrap();
    let recover = |extra: &[&str], input: &str| {
        let mut args = vec![
            "--senha-stdin",
            "--json",
            "destino",
            "recuperar",
            to_s,
            "--sftp",
            &loc,
        ];
        args.extend_from_slice(extra);
        cli(n, &args, input)
    };
    // Sem a impressão digital (entrada padrão), com a errada, com a senha
    // do servidor errada: nada baixado.
    let o = recover(&[], &server_pw);
    assert_eq!(err_code(&o), "cli.fingerprint_required", "{}", out(&o));
    let o = recover(
        &[
            "--impressao",
            "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        ],
        &server_pw,
    );
    assert_eq!(
        err_code(&o),
        "destination.host_key_not_confirmed",
        "{}",
        out(&o)
    );
    let o = recover(&["--impressao", &fp], "senha-errada-do-servidor\n");
    assert_eq!(err_code(&o), "destination.auth_failed", "{}", out(&o));
    assert!(!out(&o).contains("senha-errada-do-servidor"));
    assert!(!to.join("PANDA-REPOSITORY").exists());

    // Certo; de novo, retomado sem baixar nada.
    let o = recover(&["--impressao", &fp], &server_pw);
    assert!(o.status.success(), "{}", out(&o));
    let v = json(&o);
    assert_eq!(v["complete"], true, "{v}");
    assert_eq!(v["snapshots"], 1, "{v}");
    assert!(!out(&o).contains(&srv.password));
    let o = recover(&["--impressao", &fp], &server_pw);
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(json(&o)["filesDownloaded"], 0, "{}", out(&o));

    // Abrir e restaurar: igual ao original.
    let o = cli(
        n,
        &["--senha-stdin", "repo", "abrir", to_s],
        &format!("{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("1 versão(ões)"), "{}", out(&o));
    let back = n.join("restaurado");
    let o = cli(
        n,
        &[
            "--senha-stdin",
            "restore",
            to_s,
            &snap,
            "--to",
            back.to_str().unwrap(),
        ],
        &format!("{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(
        std::fs::read(back.join("doc.txt")).unwrap(),
        b"documento importante"
    );

    // Nunca por cima de um repositório registrado.
    let o = cli(
        n,
        &[
            "--senha-stdin",
            "--json",
            "destino",
            "recuperar",
            to.join("dentro").to_str().unwrap(),
            "--sftp",
            &loc,
            "--impressao",
            &fp,
        ],
        &server_pw,
    );
    assert_eq!(err_code(&o), "destination.download_overlaps", "{}", out(&o));
}
