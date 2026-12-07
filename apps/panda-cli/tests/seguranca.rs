//! Fase 11 pela CLI real, com repositório cifrado: configuração da
//! detecção, alerta no `monitor run`, `seguranca status` (com o snapshot de
//! antes do alerta), recusa da coleta congelada, decisão com senha,
//! retomada, congelamento manual, pausa manual e auditoria exportada.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, Write};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};

const PW: &str = "senha-de-teste-123";

fn cmd(base: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"));
    c.arg("--data-dir")
        .arg(base)
        .args(["--vss", "nunca"])
        .args(args)
        .env_remove("PANDA_LOG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

fn cli(base: &Path, args: &[&str], input: &str) -> Output {
    let mut child = cmd(base, args).spawn().unwrap();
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

fn err_code(o: &Output) -> String {
    let v: serde_json::Value =
        serde_json::from_slice(&o.stderr).unwrap_or_else(|_| panic!("{}", out(o)));
    v["error"].as_str().unwrap().to_owned()
}

/// Dados que não se comprimem (xorshift).
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn spawn_monitor(base: &Path) -> Child {
    let mut child = cmd(base, &["--senha-stdin", "monitor", "run"])
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{PW}\n").as_bytes())
        .unwrap();
    child
}

fn read_until(lines: &mut impl Iterator<Item = std::io::Result<String>>, want: &str) -> String {
    let mut seen = String::new();
    for line in lines {
        let line = line.unwrap();
        seen.push_str(&line);
        seen.push('\n');
        if line.contains(want) {
            return seen;
        }
    }
    panic!("saída terminou sem \"{want}\":\n{seen}");
}

#[test]
fn alert_status_decision_freeze_pause_and_audit_end_to_end() {
    let base = tempfile::tempdir().unwrap();
    let b = base.path();
    let repo = b.join("repo");
    let repo_s = repo.to_str().unwrap();
    let src = b.join("Documentos");
    std::fs::create_dir(&src).unwrap();
    for i in 0..40 {
        std::fs::write(
            src.join(format!("nota {i:02}.txt")),
            format!("Reunião {i} com o cliente sobre o contrato e o pagamento.\r\n").repeat(60),
        )
        .unwrap();
    }
    let src_s = src.to_str().unwrap();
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
            "monitor",
            "add",
            repo_s,
            "--dir",
            src_s,
            "--estabilidade",
            "300ms",
        ],
        &pw,
    );
    assert!(o.status.success(), "{}", out(&o));

    // Configuração da detecção (pelo caminho da pasta).
    let o = cli(
        b,
        &[
            "--json",
            "seguranca",
            "config",
            src_s,
            "--sensibilidade",
            "alta",
            "--excluir-extensao",
            ".HC",
            "--excluir-subpasta",
            "Cofre\\",
        ],
        "",
    );
    let v = json(&o);
    assert_eq!(v["sensitivity"], "high", "{v}");
    assert_eq!(v["excludedExtensions"], serde_json::json!(["hc"]));
    assert_eq!(v["excludedSubfolders"], serde_json::json!(["Cofre"]));
    let o = cli(
        b,
        &[
            "--json",
            "seguranca",
            "config",
            src_s,
            "--sensibilidade",
            "media",
            "--remover-extensao",
            "hc",
        ],
        "",
    );
    let v = json(&o);
    assert_eq!(v["sensitivity"], "medium");
    assert_eq!(v["excludedExtensions"], serde_json::json!([]));

    // Monitor: primeiro backup, depois o "ataque" (40 textos viram ruído).
    let mut child = spawn_monitor(b);
    let stdout = child.stdout.take().unwrap();
    let mut lines = std::io::BufReader::new(stdout).lines();
    read_until(&mut lines, "Backup gravado");
    let list = json(&cli(
        b,
        &["--senha-stdin", "--json", "snapshot", "list", repo_s],
        &pw,
    ));
    let first = list[0]["id"].as_str().unwrap().to_owned();
    for i in 0..40 {
        std::fs::write(src.join(format!("nota {i:02}.txt")), noise(i + 1, 3000)).unwrap();
    }
    let seen = read_until(&mut lines, "ATIVIDADE SUSPEITA");
    assert!(seen.contains("PAUSADA"), "{seen}");
    read_until(&mut lines, "está PAUSADA por um alerta");
    child.kill().unwrap();
    child.wait().unwrap();

    // Status: alerta aberto (código de saída 2), evidências e o snapshot de
    // antes do alerta com o comando de restauração.
    let o = cli(b, &["seguranca", "status"], "");
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(text.contains("ATIVIDADE SUSPEITA"), "{text}");
    assert!(text.contains("texto aleatório"), "{text}");
    assert!(
        text.contains(&format!("Último backup antes do alerta: {first}")),
        "{text}"
    );
    assert!(text.contains("pandabackup-cli restore"), "{text}");
    assert!(text.contains("congeladas"), "{text}");
    let o = cli(b, &["--json", "seguranca", "status"], "");
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
    let v = json(&o);
    let alert = v["alerts"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(v["alerts"][0]["lastBefore"], first.as_str());
    assert_eq!(v["alerts"][0]["status"], "open");
    assert_eq!(v["pauses"][0]["reason"], "alert");
    // Tirar a pasta do monitor desfaria a pausa sem senha: recusado.
    let folder_id = v["pauses"][0]["folderId"].as_str().unwrap().to_owned();
    let o = cli(b, &["--json", "monitor", "remove", &folder_id], "");
    assert_eq!(err_code(&o), "security.alert_pause", "{}", out(&o));
    let o = cli(b, &["monitor", "status"], "");
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("PAUSADA por alerta"),
        "{}",
        out(&o)
    );

    // Congelado: coleta, regras e marca recusadas; prévia avisa.
    let o = cli(b, &["--senha-stdin", "--json", "repo", "gc", repo_s], &pw);
    assert_eq!(err_code(&o), "security.frozen", "{}", out(&o));
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "repo",
            "retencao",
            "aplicar",
            repo_s,
        ],
        &pw,
    );
    assert_eq!(err_code(&o), "security.frozen", "{}", out(&o));
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "repo",
            "esquecer",
            repo_s,
            &first,
        ],
        &pw,
    );
    assert_eq!(err_code(&o), "security.frozen", "{}", out(&o));
    let o = cli(
        b,
        &["--senha-stdin", "repo", "gc", repo_s, "--simular"],
        &pw,
    );
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("CONGELADAS"),
        "{}",
        out(&o)
    );

    // Retomar com o alerta aberto: recusado antes de pedir senha.
    let o = cli(b, &["--json", "monitor", "retomar", src_s], "");
    assert_eq!(err_code(&o), "security.alert_open", "{}", out(&o));
    // Decidir exige a senha certa.
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "seguranca",
            "resolver",
            &alert,
            "--ataque",
        ],
        "senha-errada\n",
    );
    assert!(!o.status.success(), "{}", out(&o));
    let v = json(&cli(b, &["--json", "seguranca", "status"], ""));
    assert_eq!(v["alerts"][0]["status"], "open");
    let o = cli(
        b,
        &["--senha-stdin", "seguranca", "resolver", &alert, "--ataque"],
        &pw,
    );
    assert!(o.status.success(), "{}", out(&o));
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("ataque confirmado"),
        "{}",
        out(&o)
    );
    let o = cli(b, &["seguranca", "status"], "");
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    let v = json(&cli(b, &["--json", "seguranca", "status", "--todos"], ""));
    assert_eq!(v["alerts"][0]["status"], "confirmed");
    // Confirmado: segue pausada até retomar (com senha).
    let o = cli(b, &["--senha-stdin", "monitor", "retomar", src_s], &pw);
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("retomada"),
        "{}",
        out(&o)
    );
    let o = cli(b, &["monitor", "status"], "");
    assert!(
        !String::from_utf8_lossy(&o.stdout).contains("PAUSADA"),
        "{}",
        out(&o)
    );

    // Pausa manual (sem senha) e retomada.
    let o = cli(b, &["monitor", "pausar", src_s], "");
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("pausada"),
        "{}",
        out(&o)
    );
    let o = cli(b, &["monitor", "status"], "");
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("PAUSADA (manual)"),
        "{}",
        out(&o)
    );
    let o = cli(b, &["monitor", "retomar", src_s], "");
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("retomada"),
        "{}",
        out(&o)
    );

    // Congelamento manual: sem senha para ligar, com senha para desligar.
    let o = cli(b, &["seguranca", "congelar", repo_s], "");
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(b, &["--senha-stdin", "--json", "repo", "gc", repo_s], &pw);
    assert_eq!(err_code(&o), "security.frozen", "{}", out(&o));
    let o = cli(
        b,
        &["--senha-stdin", "seguranca", "descongelar", repo_s],
        "errada\n",
    );
    assert!(!o.status.success(), "{}", out(&o));
    let o = cli(
        b,
        &["--senha-stdin", "seguranca", "descongelar", repo_s],
        &pw,
    );
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("desfeito"),
        "{}",
        out(&o)
    );
    let o = cli(b, &["--senha-stdin", "--json", "repo", "gc", repo_s], &pw);
    assert!(o.status.success(), "{}", out(&o));

    // Auditoria: os eventos da fase aparecem; a exportação não sobrescreve
    // e troca caminhos por marcadores.
    let v = json(&cli(
        b,
        &["--json", "auditoria", "listar", "--limite", "500"],
        "",
    ));
    let kinds: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    for k in [
        "security.alert_opened",
        "security.alert_resolved",
        "security.settings_changed",
        "security.frozen",
        "security.unfrozen",
        "monitor.paused",
        "monitor.resumed",
    ] {
        assert!(kinds.contains(&k), "{k}: {kinds:?}");
    }
    let file = b.join("auditoria.jsonl");
    let o = cli(b, &["auditoria", "exportar", file.to_str().unwrap()], "");
    assert!(o.status.success(), "{}", out(&o));
    let text = std::fs::read_to_string(&file).unwrap();
    let mut lines = text.lines();
    let header: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    assert_eq!(header["pathsRedacted"], true);
    assert_eq!(lines.count() as u64, header["events"].as_u64().unwrap());
    assert!(!text.contains(b.to_str().unwrap()), "{text}");
    let o = cli(
        b,
        &["--json", "auditoria", "exportar", file.to_str().unwrap()],
        "",
    );
    assert_eq!(err_code(&o), "audit.export", "{}", out(&o));
}
