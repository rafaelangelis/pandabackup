//! Tempo por etapa (Fase 13e, R124): a linha `{"perfil": ...}` só sai com
//! `PANDA_PERFIL=1` e só traz nomes de etapa, contagens e tempos — nenhum
//! caminho, nome de arquivo ou conteúdo.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::{Command, Output, Stdio};

fn cli(base: &Path, args: &[&str], perfil: bool) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"));
    c.arg("--data-dir")
        .arg(base)
        .args(["--vss", "nunca"])
        .args(args)
        .env_remove("PANDA_LOG")
        .env_remove("PANDA_PERFIL")
        .stdin(Stdio::null());
    if perfil {
        c.env("PANDA_PERFIL", "1");
    }
    c.output().unwrap()
}

fn perfil_line(o: &Output) -> Option<String> {
    String::from_utf8_lossy(&o.stderr)
        .lines()
        .find(|l| l.starts_with("{\"perfil\""))
        .map(str::to_owned)
}

#[test]
fn stage_times_only_with_the_variable_and_without_paths() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let repo = base.join("repo");
    let src = base.join("origem-secreta");
    std::fs::create_dir_all(src.join("pasta-intima")).unwrap();
    std::fs::write(
        src.join("pasta-intima").join("diario.txt"),
        b"conteudo-marcado",
    )
    .unwrap();
    std::fs::write(src.join("outro.txt"), b"mais um").unwrap();
    let (repo_s, src_s) = (repo.to_str().unwrap(), src.to_str().unwrap());
    let o = cli(base, &["repo", "init", "--formato", "2", repo_s], false);
    assert!(o.status.success(), "{o:?}");

    // Sem a variável: nenhuma linha de perfil.
    let o = cli(base, &["snapshot", "create", repo_s, "--dir", src_s], false);
    assert!(o.status.success(), "{o:?}");
    assert_eq!(perfil_line(&o), None);

    // Com a variável: etapas do backup, só números.
    let o = cli(base, &["snapshot", "create", repo_s, "--dir", src_s], true);
    assert!(o.status.success(), "{o:?}");
    let line = perfil_line(&o).expect("linha do perfil");
    for secret in [
        "origem-secreta",
        "pasta-intima",
        "diario",
        "conteudo-marcado",
        "repo",
    ] {
        assert!(!line.contains(secret), "{secret} na linha: {line}");
    }
    let v: serde_json::Value = serde_json::from_str(&line).unwrap();
    let stages = v["perfil"].as_array().unwrap();
    let get = |name: &str| stages.iter().find(|s| s["etapa"] == name);
    assert_eq!(get("backup.abrir_origem").unwrap()["vezes"], 2);
    assert_eq!(get("backup.commit").unwrap()["vezes"], 1);
    for s in stages {
        let mut keys: Vec<_> = s.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["etapa", "ms", "vezes"], "{s}");
        assert!(s["ms"].as_f64().unwrap() >= 0.0);
    }

    // Restauração: etapas próprias.
    let o = cli(base, &["--json", "snapshot", "list", repo_s], false);
    let list: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let id = list[0]["id"].as_str().unwrap().to_owned();
    let dest = base.join("restaurado");
    let o = cli(
        base,
        &["restore", repo_s, &id, "--to", dest.to_str().unwrap()],
        true,
    );
    assert!(o.status.success(), "{o:?}");
    let line = perfil_line(&o).expect("linha do perfil");
    let v: serde_json::Value = serde_json::from_str(&line).unwrap();
    let stages = v["perfil"].as_array().unwrap();
    let reread = stages
        .iter()
        .find(|s| s["etapa"] == "restauracao.reler_conferir")
        .unwrap();
    assert_eq!(reread["vezes"], 2);
    assert_eq!(
        std::fs::read(dest.join("pasta-intima").join("diario.txt")).unwrap(),
        b"conteudo-marcado"
    );
}
