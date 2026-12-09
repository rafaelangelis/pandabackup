//! O que a interface (Fases 12a e 12b) usa da CLI: `--progresso`,
//! `repo estatisticas`, `snapshot explorar` e o histórico pelo catálogo.
#![allow(clippy::unwrap_used, clippy::expect_used)]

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
    assert!(o.status.success(), "{}", out(o));
    serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{}", out(o)))
}

/// Linhas de progresso da saída de erro.
fn progress(o: &Output) -> Vec<serde_json::Value> {
    String::from_utf8_lossy(&o.stderr)
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| v.get("progress").cloned())
        .collect()
}

struct Setup {
    base: tempfile::TempDir,
    repo: String,
    src: std::path::PathBuf,
}

/// Catálogo, repositório cifrado (sem chave lembrada) e uma pasta com dois
/// arquivos iguais (deduplicação) e um comprimível.
fn setup() -> Setup {
    let base = tempfile::tempdir().unwrap();
    let repo = base.path().join("repo").to_str().unwrap().to_owned();
    let src = base.path().join("origem");
    std::fs::create_dir(&src).unwrap();
    let noise: Vec<u8> = (0..300_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    std::fs::write(src.join("a.bin"), &noise).unwrap();
    std::fs::write(src.join("b.bin"), &noise).unwrap();
    std::fs::write(src.join("texto.txt"), "linha repetida\n".repeat(20_000)).unwrap();
    json(&cli(base.path(), &["--json", "catalog", "init"], ""));
    json(&cli(
        base.path(),
        &[
            "--json",
            "--senha-stdin",
            "repo",
            "init",
            "--kdf-minimo",
            &repo,
        ],
        &format!("{PW}\n{PW}\n"),
    ));
    Setup { base, repo, src }
}

#[test]
fn progress_lines_are_counts_only_and_end_finished() {
    let s = setup();
    let src = s.src.to_str().unwrap();
    let o = cli(
        s.base.path(),
        &[
            "--json",
            "--progresso",
            "--senha-stdin",
            "snapshot",
            "create",
            &s.repo,
            "--dir",
            src,
        ],
        &format!("{PW}\n"),
    );
    let snap = json(&o);
    assert!(snap["snapshotId"].is_string());
    let p = progress(&o);
    let last = p
        .last()
        .unwrap_or_else(|| panic!("sem progresso: {}", out(&o)));
    assert_eq!(last["stage"], "backup");
    assert_eq!(last["finished"], true);
    assert_eq!(last["done"], 3);
    assert_eq!(last["bytes"], 300_000 * 2 + 15 * 20_000);
    // Nunca caminhos ou nomes de arquivo na saída de progresso.
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!err.contains("origem") && !err.contains("a.bin") && !err.contains("texto"));
    for v in &p {
        let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            ["bytes", "done", "finished", "stage", "total", "totalBytes"]
        );
    }

    // Verificação: total conhecido (snapshots).
    let o = cli(
        s.base.path(),
        &[
            "--json",
            "--progresso",
            "--senha-stdin",
            "repo",
            "verify",
            &s.repo,
        ],
        &format!("{PW}\n"),
    );
    json(&o);
    let last = progress(&o).pop().unwrap();
    assert_eq!(
        (
            last["stage"].as_str(),
            last["done"].as_u64(),
            last["total"].as_u64()
        ),
        (Some("verify"), Some(1), Some(1))
    );

    // Envio e conferência: done termina igual ao total.
    let copy = s.base.path().join("copia");
    let d = json(&cli(
        s.base.path(),
        &[
            "--json",
            "destino",
            "adicionar",
            &s.repo,
            "--pasta",
            copy.to_str().unwrap(),
        ],
        "",
    ));
    let id = d["id"].as_str().unwrap().to_owned();
    for (args, stage) in [
        (vec!["destino", "enviar", id.as_str()], "send"),
        (vec!["destino", "verificar", id.as_str()], "copyCheck"),
    ] {
        let mut all = vec!["--json", "--progresso"];
        all.extend(args);
        let o = cli(s.base.path(), &all, "");
        json(&o);
        let last = progress(&o).pop().unwrap_or_else(|| panic!("{}", out(&o)));
        assert_eq!(last["stage"], stage);
        assert_eq!(last["finished"], true);
        assert_eq!(last["done"], last["total"], "{last}");
    }

    // Sem a opção: nenhuma linha de progresso.
    let o = cli(
        s.base.path(),
        &[
            "--json",
            "--senha-stdin",
            "snapshot",
            "create",
            &s.repo,
            "--dir",
            src,
        ],
        &format!("{PW}\n"),
    );
    json(&o);
    assert!(progress(&o).is_empty());
}

#[test]
fn stats_separate_dedup_and_compression_and_need_the_password() {
    let s = setup();
    let src = s.src.to_str().unwrap();
    // Sem senha (não lembrada): erro com código, nada medido.
    let o = cli(
        s.base.path(),
        &["--json", "--senha-stdin", "repo", "estatisticas", &s.repo],
        "",
    );
    assert!(!o.status.success());
    let e: serde_json::Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(e["error"], "cli.secret_missing");
    let o = cli(
        s.base.path(),
        &["--json", "--senha-stdin", "repo", "estatisticas", &s.repo],
        "senha-errada-xyz\n",
    );
    let e: serde_json::Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(e["error"], "repo.wrong_password");

    // Repositório vazio: tudo zero.
    let st = json(&cli(
        s.base.path(),
        &["--json", "--senha-stdin", "repo", "estatisticas", &s.repo],
        &format!("{PW}\n"),
    ));
    assert_eq!(st["snapshots"], 0);
    assert_eq!(st["logicalBytes"], 0);

    // Dois snapshots da mesma pasta: a soma das versões dobra, o conteúdo
    // único não.
    for _ in 0..2 {
        json(&cli(
            s.base.path(),
            &[
                "--json",
                "--senha-stdin",
                "snapshot",
                "create",
                &s.repo,
                "--dir",
                src,
            ],
            &format!("{PW}\n"),
        ));
    }
    let st = json(&cli(
        s.base.path(),
        &["--json", "--senha-stdin", "repo", "estatisticas", &s.repo],
        &format!("{PW}\n"),
    ));
    let total = 300_000 * 2 + 15 * 20_000;
    assert_eq!(st["snapshots"], 2);
    assert_eq!(st["logicalBytes"], 2 * total);
    let unique = st["uniqueBytes"].as_u64().unwrap();
    // a.bin == b.bin: guardado uma vez só.
    assert_eq!(unique, 300_000 + 15 * 20_000);
    assert_eq!(st["dedupSavedBytes"], 2 * total - unique);
    let stored = st["storedBytes"].as_u64().unwrap();
    assert_eq!(
        st["compressionSavedBytes"].as_i64().unwrap(),
        i64::try_from(unique).unwrap() - i64::try_from(stored).unwrap()
    );
    // O texto repetido comprime muito: gravado bem menor que o único.
    assert!(stored < unique, "{st}");
    assert!(st["diskObjectBytes"].as_u64().unwrap() >= stored);
    assert_eq!(st["problems"], 0);

    // Texto: as duas economias aparecem separadas.
    let o = cli(
        s.base.path(),
        &["--senha-stdin", "repo", "estatisticas", &s.repo],
        &format!("{PW}\n"),
    );
    let t = out(&o);
    assert!(t.contains("deduplicação economizou"), "{t}");
    assert!(t.contains("compressão economizou"), "{t}");
}

#[test]
fn snapshot_list_from_catalog_needs_no_password() {
    let s = setup();
    let src = s.src.to_str().unwrap();
    json(&cli(
        s.base.path(),
        &[
            "--json",
            "--senha-stdin",
            "snapshot",
            "create",
            &s.repo,
            "--dir",
            src,
        ],
        &format!("{PW}\n"),
    ));
    // Sem --catalogo: abre o repositório e precisa da senha.
    let o = cli(
        s.base.path(),
        &["--json", "--senha-stdin", "snapshot", "list", &s.repo],
        "",
    );
    assert!(!o.status.success(), "{}", out(&o));
    // Com --catalogo: só o cadastro, sem senha; barras e maiúsculas tanto faz.
    let other = s.repo.replace('/', "\\").to_uppercase();
    for path in [s.repo.as_str(), other.as_str()] {
        let l = json(&cli(
            s.base.path(),
            &["--json", "snapshot", "list", "--catalogo", path],
            "",
        ));
        assert_eq!(l.as_array().unwrap().len(), 1, "{path}");
    }
    let o = cli(
        s.base.path(),
        &[
            "--json",
            "snapshot",
            "list",
            "--catalogo",
            s.base.path().join("outro").to_str().unwrap(),
        ],
        "",
    );
    let e: serde_json::Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(e["error"], "cli.repo_not_registered");
}

/// Fase 12b: explorador por pasta e histórico só pelo catálogo.
#[test]
fn explore_a_folder_and_read_history_from_the_catalog() {
    let s = setup();
    let src = s.src.to_str().unwrap();
    std::fs::create_dir(s.src.join("Sub")).unwrap();
    std::fs::write(s.src.join("Sub").join("dentro.txt"), "12345").unwrap();
    let snap = |s: &Setup| {
        json(&cli(
            s.base.path(),
            &[
                "--json",
                "--senha-stdin",
                "snapshot",
                "create",
                &s.repo,
                "--dir",
                src,
            ],
            &format!("{PW}\n"),
        ))
    };
    snap(&s);
    std::fs::remove_file(s.src.join("texto.txt")).unwrap();
    snap(&s);
    let list = json(&cli(
        s.base.path(),
        &["--json", "snapshot", "list", "--catalogo", &s.repo],
        "",
    ));
    // A lista vem da mais nova para a mais antiga.
    let first = list[1]["id"].as_str().unwrap().to_owned();

    // Explorar abre o repositório: sem senha não lista.
    let o = cli(
        s.base.path(),
        &[
            "--json",
            "--senha-stdin",
            "snapshot",
            "explorar",
            &s.repo,
            &first,
        ],
        "",
    );
    assert!(!o.status.success(), "{}", out(&o));
    let root = json(&cli(
        s.base.path(),
        &[
            "--json",
            "--senha-stdin",
            "snapshot",
            "explorar",
            &s.repo,
            &first,
        ],
        &format!("{PW}\n"),
    ));
    let names: Vec<&str> = root["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Sub", "a.bin", "b.bin", "texto.txt"]);
    assert_eq!(root["entries"][0]["files"], 1);
    assert_eq!(root["entries"][0]["bytes"], 5);
    let sub = json(&cli(
        s.base.path(),
        &[
            "--json",
            "--senha-stdin",
            "snapshot",
            "explorar",
            &s.repo,
            &first,
            "--pasta",
            "sub",
        ],
        &format!("{PW}\n"),
    ));
    assert_eq!(sub["path"][0], "Sub");
    assert_eq!(sub["entries"][0]["name"], "dentro.txt");

    // Histórico pelo catálogo: sem senha.
    let deleted = json(&cli(
        s.base.path(),
        &["--json", "history", "deleted", "--catalogo", &s.repo],
        "",
    ));
    assert_eq!(deleted[0]["deleted"][0]["path"], "texto.txt");
    let file = s.src.join("texto.txt");
    let versions = json(&cli(
        s.base.path(),
        &[
            "--json",
            "history",
            "versions",
            "--catalogo",
            &s.repo,
            file.to_str().unwrap(),
        ],
        "",
    ));
    assert_eq!(versions["entries"][0]["number"], 1);
    assert_eq!(versions["entries"][0]["restorable"], true);
    let timeline = json(&cli(
        s.base.path(),
        &["--json", "history", "timeline", "--catalogo", &s.repo, src],
        "",
    ));
    assert!(timeline["changes"].as_array().unwrap().len() >= 5);
}
