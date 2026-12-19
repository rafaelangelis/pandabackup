//! Formatos com pacotes pela linha de comando: o 4 (Fase 14b), com a opção
//! escondida, e o 5 (R140), o padrão sem opção. Criar, backup, restauração igual à origem, índice perdido refeito
//! com `repo indice --refazer` e cópia para uma pasta (Fase 14c).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const PW: &str = "senha-dos-pacotes-123";

fn cli(base: &Path, args: &[&str]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"))
        .arg("--data-dir")
        .arg(base)
        .args(["--vss", "nunca", "--senha-stdin"])
        .args(args)
        .env_remove("PANDA_LOG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let _ = stdin.write_all(format!("{PW}\n{PW}\n").as_bytes());
    drop(stdin);
    child.wait_with_output().unwrap()
}

fn out(o: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let rel = p.strip_prefix(dir).unwrap().to_string_lossy().into_owned();
                v.push((rel, std::fs::read(&p).unwrap()));
            }
        }
    }
    v.sort();
    v
}

#[test]
fn format_4_from_the_command_line() {
    packed_from_the_command_line(4);
}

#[test]
fn format_5_is_the_default_of_the_command_line() {
    packed_from_the_command_line(5);
}

fn packed_from_the_command_line(format: u16) {
    let dir = tempfile::tempdir().unwrap();
    let b = dir.path();
    let repo = b.join("repo");
    let src = b.join("origem");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    for i in 0..200 {
        let body = format!("arquivo {i} ").repeat(1 + i % 50);
        std::fs::write(src.join("sub").join(format!("a{i}.txt")), body).unwrap();
    }
    std::fs::write(src.join("grande.bin"), vec![7u8; 3_000_000]).unwrap();
    let (repo_s, src_s) = (repo.to_str().unwrap(), src.to_str().unwrap());

    // Só 2, 3, 4 ou 5 na opção escondida.
    let o = cli(
        b,
        &["repo", "init", "--kdf-minimo", "--formato", "6", repo_s],
    );
    assert!(!o.status.success(), "{}", out(&o));
    let o = if format == 4 {
        cli(
            b,
            &["repo", "init", "--kdf-minimo", "--formato", "4", repo_s],
        )
    } else {
        cli(b, &["repo", "init", "--kdf-minimo", repo_s])
    };
    assert!(o.status.success(), "{}", out(&o));
    assert!(
        out(&o).contains(&format!("pacotes de ~16 MiB (formato {format})")),
        "{}",
        out(&o)
    );
    assert_eq!(out(&o).contains("Padmé"), format == 5, "{}", out(&o));
    assert!(repo.join("packs").is_dir() && repo.join("index").is_dir());

    let o = cli(b, &["snapshot", "create", repo_s, "--dir", src_s]);
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(b, &["--json", "snapshot", "list", repo_s]);
    let list: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let snap = list[0]["id"].as_str().unwrap().to_owned();

    let dest = b.join("restaurado");
    let o = cli(
        b,
        &["restore", repo_s, &snap, "--to", dest.to_str().unwrap()],
    );
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(files(&dest), files(&src));

    let o = cli(b, &["--json", "repo", "indice", repo_s]);
    assert!(o.status.success(), "{}", out(&o));
    let st: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(st["packs"].as_u64().unwrap() >= 1, "{st}");

    // Índice perdido: verificação acusa; refazer devolve tudo.
    for e in std::fs::read_dir(repo.join("index")).unwrap() {
        std::fs::remove_file(e.unwrap().path()).unwrap();
    }
    let o = cli(b, &["repo", "verify", repo_s]);
    assert!(!o.status.success(), "{}", out(&o));
    let o = cli(b, &["repo", "indice", repo_s, "--refazer"]);
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(b, &["repo", "verify", repo_s, "--full"]);
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("Pacotes:"), "{}", out(&o));

    // Cópia numa pasta (Fase 14c): pacotes e índice vão; a cópia confere
    // com a senha.
    let copy = b.join("copia");
    let copy_s = copy.to_str().unwrap();
    let o = cli(b, &["destino", "adicionar", repo_s, "--pasta", copy_s]);
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(b, &["--json", "destino", "enviar", copy_s]);
    assert!(o.status.success(), "{}", out(&o));
    let r: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(r["result"], "ok", "{r}");
    assert!(copy.join("packs").is_dir() && copy.join("index").is_dir());
    let o = cli(b, &["destino", "verificar", copy_s, "--completo"]);
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("0 com problema"), "{}", out(&o));
}
