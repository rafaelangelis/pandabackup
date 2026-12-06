//! Fase 10 ponta a ponta: regras, prévia, marca, desfazer e coleta pela CLI
//! real. O período de segurança não tem atalho: para a coleta remover algo,
//! o teste cria pelo motor uma marca feita "há 8 dias" (o que o tempo faria).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use panda_catalog::{Catalog, CatalogPaths};
use panda_fs_windows::AppDirs;
use panda_repository::Credentials;
use std::io::Write;
use std::path::Path;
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

/// Dados que não se comprimem (xorshift), diferentes por semente.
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

#[test]
fn retention_from_rules_to_collection() {
    let base = tempfile::tempdir().unwrap();
    let b = base.path();
    let repo = b.join("repo");
    let repo_s = repo.to_str().unwrap();
    let src = b.join("origem");
    std::fs::create_dir_all(&src).unwrap();
    let pw = format!("{PW}\n");
    let o = cli(
        b,
        &["--senha-stdin", "repo", "init", "--kdf-minimo", repo_s],
        &format!("{PW}\n{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let mut snaps = Vec::new();
    for i in 0..4 {
        std::fs::write(src.join("muda.bin"), noise(i as u64 + 1, 200_000)).unwrap();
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
        snaps.push(json(&o)["snapshotId"].as_str().unwrap().to_owned());
    }

    // Sem regras: aplicar recusa e nada é marcado.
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
    assert_eq!(err_code(&o), "retention.no_rules", "{}", out(&o));
    // Definir sem nada: recusado.
    let o = cli(b, &["--json", "repo", "retencao", "definir", repo_s], "");
    assert_eq!(err_code(&o), "cli.args");
    let o = cli(
        b,
        &[
            "--json",
            "repo",
            "retencao",
            "definir",
            repo_s,
            "--manter-ultimos",
            "2",
        ],
        "",
    );
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(json(&o)["keepLast"], 2);
    assert_eq!(json(&o)["safetyDays"], 7);
    // Período fora do limite: recusado pelos argumentos.
    let o = cli(
        b,
        &[
            "repo",
            "retencao",
            "definir",
            repo_s,
            "--periodo-seguranca",
            "0",
        ],
        "",
    );
    assert!(!o.status.success());

    // Prévia em texto: diz que nada foi marcado e mostra o que sai.
    let o = cli(
        b,
        &["--senha-stdin", "repo", "retencao", "previa", repo_s],
        &pw,
    );
    assert!(o.status.success(), "{}", out(&o));
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(text.contains("PRÉVIA: nada foi marcado"), "{text}");
    assert_eq!(text.matches("SAI").count(), 2, "{text}");
    assert!(text.contains("mais recente"), "{text}");
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "repo",
            "retencao",
            "previa",
            repo_s,
        ],
        &pw,
    );
    let p = json(&o);
    assert_eq!(p["toMark"].as_array().unwrap().len(), 2);
    assert!(p["effect"]["objectBytes"].as_u64().unwrap() > 300_000);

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
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(json(&o)["marked"].as_array().unwrap().len(), 2);
    let o = cli(b, &["--json", "repo", "retencao", "mostrar", repo_s], "");
    let shown = json(&o);
    assert_eq!(shown["removals"].as_array().unwrap().len(), 2);

    // O mais recente não sai por engano; desfazer abre o repositório.
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "repo",
            "esquecer",
            repo_s,
            &snaps[3],
        ],
        &pw,
    );
    assert_eq!(err_code(&o), "retention.newest_of_folder");
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "repo",
            "esquecer",
            repo_s,
            &snaps[0],
            "--desfazer",
        ],
        &pw,
    );
    assert!(o.status.success(), "{}", out(&o));

    // Dentro do prazo: a coleta não remove nenhum snapshot.
    let o = cli(b, &["--senha-stdin", "--json", "repo", "gc", repo_s], &pw);
    assert!(o.status.success(), "{}", out(&o));
    let r = json(&o);
    assert!(r["run"]["removedSnapshots"].as_array().unwrap().is_empty());
    assert_eq!(r["waiting"], 1);

    // "Oito dias depois": uma marca feita há 8 dias (snaps[0]).
    {
        let dirs = AppDirs::under(b);
        let (cat, _) =
            Catalog::open_or_create(&CatalogPaths::in_dir(&dirs.catalog), "teste").unwrap();
        let o =
            panda_engine::open_repository_with(&cat, &repo, &Credentials::password(PW)).unwrap();
        let past = time::OffsetDateTime::now_utc() - time::Duration::days(8);
        panda_engine::retention::forget(&cat, &o.repo, &snaps[0], false, past).unwrap();
    }
    let o = cli(
        b,
        &["--senha-stdin", "--json", "repo", "gc", repo_s, "--simular"],
        &pw,
    );
    let sim = json(&o);
    assert_eq!(sim["due"], serde_json::json!([snaps[0]]));
    assert_eq!(sim["waiting"], 1);
    let o = cli(b, &["--senha-stdin", "repo", "gc", repo_s], &pw);
    assert!(o.status.success(), "{}", out(&o));
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(
        text.contains("1 snapshot(s) removido(s), 3 restante(s)"),
        "{text}"
    );
    assert!(
        text.contains("As cópias (destinos) não foram alteradas"),
        "{text}"
    );

    // O que ficou continua restaurável e íntegro.
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "repo",
            "verify",
            repo_s,
            "--full",
        ],
        &pw,
    );
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(
        b,
        &["--senha-stdin", "--json", "snapshot", "list", repo_s],
        &pw,
    );
    let list = json(&o);
    let ids: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 3);
    assert!(!ids.contains(&snaps[0].as_str()));
    let to = b.join("restaurado");
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "restore",
            repo_s,
            &snaps[1],
            "--to",
            to.to_str().unwrap(),
        ],
        &pw,
    );
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(
        std::fs::read(to.join("muda.bin")).unwrap(),
        noise(2, 200_000)
    );
    // Restaurar o que saiu: erro claro.
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "restore",
            repo_s,
            &snaps[0],
            "--to",
            b.join("x").to_str().unwrap(),
        ],
        &pw,
    );
    assert!(!o.status.success());
}

/// Ferramenta manual (rollback, REPOSITORY_FORMAT §14.6): marca um snapshot
/// como esquecido há 8 dias, como o tempo faria. Não roda nos testes.
/// `PANDA_RB_BASE` (pasta de dados), `PANDA_RB_REPO`, `PANDA_RB_SNAP`;
/// senha `senha-de-teste-123`.
#[test]
#[ignore = "ferramenta manual de rollback"]
fn mark_in_the_past_for_rollback() {
    let (Ok(base), Ok(repo), Ok(snap)) = (
        std::env::var("PANDA_RB_BASE"),
        std::env::var("PANDA_RB_REPO"),
        std::env::var("PANDA_RB_SNAP"),
    ) else {
        return;
    };
    let dirs = AppDirs::under(base);
    let (cat, _) = Catalog::open_or_create(&CatalogPaths::in_dir(&dirs.catalog), "teste").unwrap();
    let o = panda_engine::open_repository_with(&cat, Path::new(&repo), &Credentials::password(PW))
        .unwrap();
    let past = time::OffsetDateTime::now_utc() - time::Duration::days(8);
    panda_engine::retention::forget(&cat, &o.repo, &snap, false, past).unwrap();
}
