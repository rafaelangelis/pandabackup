//! Agente B ponta a ponta no modo local: `agenda` e `agente resumo` pela
//! CLI real. (As tarefas rodando sozinhas dentro do serviço são conferidas
//! pela aceitação na CI, `scripts/agente-teste`.)
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const PW: &str = "senha-de-teste-123";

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

fn err_code(o: &Output) -> String {
    let v: serde_json::Value =
        serde_json::from_slice(&o.stderr).unwrap_or_else(|_| panic!("{}", out(o)));
    v["error"].as_str().unwrap().to_owned()
}

/// Linhas JSON (uma por execução) de `--json agenda executar-agora`.
fn runs(o: &Output) -> Vec<serde_json::Value> {
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|_| panic!("{}", out(o))))
        .collect()
}

struct Setup {
    _dir: tempfile::TempDir,
    base: PathBuf,
    repo: String,
    copy: PathBuf,
    src: PathBuf,
}

fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().to_path_buf();
    let repo = base.join("repo").to_str().unwrap().to_owned();
    let copy = base.join("copia");
    let src = base.join("origem");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("doc.txt"), vec![7u8; 200_000]).unwrap();
    let o = cli(
        &base,
        &[
            "--senha-stdin",
            "repo",
            "init",
            "--kdf-minimo",
            "--lembrar",
            &repo,
        ],
        &format!("{PW}\n{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(
        &base,
        &["snapshot", "create", &repo, "--dir", src.to_str().unwrap()],
        "",
    );
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(
        &base,
        &[
            "destino",
            "adicionar",
            &repo,
            "--pasta",
            copy.to_str().unwrap(),
        ],
        "",
    );
    assert!(o.status.success(), "{}", out(&o));
    Setup {
        _dir: dir,
        base,
        repo,
        copy,
        src,
    }
}

fn largest_file(dir: &Path) -> PathBuf {
    let mut best: Option<(u64, PathBuf)> = None;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            let m = e.metadata().unwrap();
            if m.is_dir() {
                stack.push(e.path());
            } else if best.as_ref().is_none_or(|(n, _)| m.len() > *n) {
                best = Some((m.len(), e.path()));
            }
        }
    }
    best.unwrap().1
}

#[test]
fn schedules_are_shown_set_and_turned_off_with_defaults_marked() {
    let s = setup();
    let b = &s.base;
    let o = cli(b, &["--json", "agenda", "mostrar"], "");
    assert!(o.status.success(), "{}", out(&o));
    let v = json(&o);
    let ag = v["agendas"].as_array().unwrap();
    assert_eq!(ag.len(), 5);
    let retention = ag.iter().find(|a| a["task"] == "retention").unwrap();
    assert_eq!(
        retention["enabled"], false,
        "retenção automática nasce desligada"
    );
    assert!(retention["updatedAt"].is_null());
    let send = ag.iter().find(|a| a["task"] == "send").unwrap();
    assert_eq!(send["enabled"], true);
    assert_eq!(send["everyMinutes"], 1440);

    let o = cli(
        b,
        &["agenda", "definir", &s.repo, "envio", "--a-cada", "6h"],
        "",
    );
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("a cada 6h"), "{}", out(&o));
    // Fora do serviço, nada roda sozinho: o comando avisa.
    assert!(
        out(&o).contains("só rodam sozinhas pelo serviço"),
        "{}",
        out(&o)
    );
    let o = cli(
        b,
        &["agenda", "definir", &s.repo, "retencao", "--a-cada", "1d"],
        "",
    );
    assert!(out(&o).contains("PRÉVIA"), "{}", out(&o));
    for bad in ["30s", "0m", "400d", "sempre"] {
        let o = cli(
            b,
            &[
                "--json", "agenda", "definir", &s.repo, "envio", "--a-cada", bad,
            ],
            "",
        );
        assert!(!o.status.success(), "{bad}");
        assert_eq!(err_code(&o), "cli.args", "{bad}");
    }
    let o = cli(b, &["agenda", "desligar", &s.repo, "conferencia"], "");
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(b, &["agenda", "mostrar"], "");
    let text = out(&o);
    assert!(text.contains("conferencia"), "{text}");
    assert!(text.contains("DESLIGADA"), "{text}");
    assert!(text.contains("6h"), "{text}");
    assert!(text.contains("(padrão)"), "{text}");
    // Auditoria das mudanças.
    let o = cli(b, &["auditoria", "listar"], "");
    assert!(out(&o).contains("schedule.set"), "{}", out(&o));
    assert!(out(&o).contains("schedule.disabled"), "{}", out(&o));
}

#[test]
fn running_now_sends_checks_and_reports_a_corrupt_copy() {
    let s = setup();
    let b = &s.base;
    let o = cli(
        b,
        &["--json", "agenda", "executar-agora", &s.repo, "envio"],
        "",
    );
    assert!(o.status.success(), "{}", out(&o));
    let r = runs(&o);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0]["resultado"], "ok");
    assert_eq!(r[0]["automatica"], false);
    assert!(std::fs::read_dir(&s.copy).unwrap().next().is_some());

    let o = cli(b, &["agenda", "executar-agora", &s.repo, "conferencia"], "");
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("conferencia"), "{}", out(&o));
    // Completa: usa a chave lembrada (sem pedir senha).
    let o = cli(
        b,
        &[
            "--json",
            "agenda",
            "executar-agora",
            &s.repo,
            "conferencia-completa",
        ],
        "",
    );
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(runs(&o)[0]["resultado"], "ok");
    let o = cli(
        b,
        &["--json", "agenda", "executar-agora", &s.repo, "verificacao"],
        "",
    );
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(runs(&o)[0]["resultado"], "ok");

    // Resumo sem problemas.
    let o = cli(b, &["agente", "resumo"], "");
    assert!(o.status.success(), "{}", out(&o));
    let v = json(&o);
    assert_eq!(v["nivel"], "ok", "{v}");
    assert!(v["avisos"].as_array().unwrap().is_empty(), "{v}");

    // Um byte trocado num pedaço de conteúdo da cópia (mesmo tamanho): a
    // conferência acha.
    let f = largest_file(&s.copy.join("objects"));
    let mut bytes = std::fs::read(&f).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xff;
    std::fs::write(&f, &bytes).unwrap();
    let o = cli(
        b,
        &["--json", "agenda", "executar-agora", &s.repo, "conferencia"],
        "",
    );
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
    let r = runs(&o);
    assert_eq!(r[0]["resultado"], "problems", "{}", out(&o));
    assert_eq!(r[0]["codigo"], "destination.verify_failed");

    let o = cli(b, &["agente", "resumo"], "");
    let v = json(&o);
    assert_eq!(v["nivel"], "alerta", "{v}");
    let avisos = v["avisos"].as_array().unwrap();
    assert!(
        avisos
            .iter()
            .any(|a| a["id"].as_str().unwrap().starts_with("problema:")),
        "{v}"
    );
    // Avisos podem aparecer na tela de bloqueio: sem caminhos.
    let base_text = b.to_str().unwrap();
    for a in avisos {
        for k in ["titulo", "texto"] {
            let t = a[k].as_str().unwrap();
            assert!(!t.contains('\\') && !t.contains(base_text), "{t}");
        }
    }
    // As linhas do Status podem ter caminhos (só o dono vê).
    assert!(v["linhas"].to_string().contains("copia"), "{v}");

    // Estado e auditoria registrados.
    let o = cli(b, &["--json", "agenda", "mostrar"], "");
    let v = json(&o);
    let st = v["estados"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["task"] == "copyCheck")
        .unwrap()
        .clone();
    assert_eq!(st["lastOutcome"], "problems", "{v}");
    let o = cli(b, &["auditoria", "listar"], "");
    assert!(out(&o).contains("task.copy_check"), "{}", out(&o));
}

#[test]
fn retention_waits_without_rules_and_while_frozen() {
    let s = setup();
    let b = &s.base;
    let o = cli(
        b,
        &["--json", "agenda", "executar-agora", &s.repo, "retencao"],
        "",
    );
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
    let r = runs(&o);
    assert_eq!(r[0]["resultado"], "skipped");
    assert_eq!(r[0]["codigo"], "retention.no_policy");

    let o = cli(
        b,
        &[
            "repo",
            "retencao",
            "definir",
            &s.repo,
            "--manter-ultimos",
            "1",
        ],
        "",
    );
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(b, &["seguranca", "congelar", &s.repo], "");
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(
        b,
        &["--json", "agenda", "executar-agora", &s.repo, "retencao"],
        "",
    );
    let r = runs(&o);
    assert_eq!(r[0]["resultado"], "skipped", "{}", out(&o));
    assert_eq!(r[0]["codigo"], "security.frozen");

    let o = cli(b, &["seguranca", "descongelar", &s.repo], "");
    assert!(o.status.success(), "{}", out(&o));
    // Um segundo snapshot para a regra ter o que marcar.
    std::fs::write(s.src.join("novo.txt"), b"mais um").unwrap();
    let o = cli(
        b,
        &[
            "snapshot",
            "create",
            &s.repo,
            "--dir",
            s.src.to_str().unwrap(),
        ],
        "",
    );
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(
        b,
        &["--json", "agenda", "executar-agora", &s.repo, "retencao"],
        "",
    );
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(runs(&o)[0]["resultado"], "ok");
    // Marcado com período de segurança: continua no repositório.
    let o = cli(b, &["--json", "repo", "retencao", "mostrar", &s.repo], "");
    let v = json(&o);
    assert_eq!(v["removals"].as_array().unwrap().len(), 1, "{v}");
    assert!(v["removals"][0]["removedAt"].is_null(), "{v}");
}

#[test]
fn the_tasks_round_only_runs_inside_the_service() {
    let s = setup();
    let o = cli(&s.base, &["--json", "agente", "tarefas"], "");
    assert!(!o.status.success());
    assert_eq!(err_code(&o), "agent.not_allowed");
}

/// Rodar à mão sem a senha (ou com a errada) é erro de quem pediu: código
/// de senha, nada registrado como execução da tarefa; com a senha, roda.
#[test]
fn running_by_hand_without_the_password_is_an_error_not_a_failed_run() {
    let s = setup();
    let b = &s.base;
    let o = cli(b, &["repo", "senha", "esquecer", &s.repo], "");
    assert!(o.status.success(), "{}", out(&o));
    let state = |b: &Path| {
        let o = cli(b, &["--json", "agenda", "mostrar", "--repo", &s.repo], "");
        assert!(o.status.success(), "{}", out(&o));
        json(&o)["estados"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["task"] == "repoCheck" && !e["lastAttemptAt"].is_null())
            .count()
    };
    let before = state(b);
    for input in [String::new(), "senha-errada-999\n".to_owned()] {
        let o = cli(
            b,
            &[
                "--json",
                "--senha-stdin",
                "agenda",
                "executar-agora",
                &s.repo,
                "verificacao",
            ],
            &input,
        );
        assert!(!o.status.success(), "{}", out(&o));
        let code = err_code(&o);
        assert!(
            code == "cli.secret_missing" || code == "repo.wrong_password",
            "{code}"
        );
        assert!(runs(&o).is_empty(), "{}", out(&o));
        assert_eq!(state(b), before, "nada registrado");
    }
    let o = cli(
        b,
        &[
            "--json",
            "--senha-stdin",
            "agenda",
            "executar-agora",
            &s.repo,
            "verificacao",
        ],
        &format!("{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(runs(&o)[0]["resultado"], "ok");
    assert_eq!(state(b), before + 1);
}
