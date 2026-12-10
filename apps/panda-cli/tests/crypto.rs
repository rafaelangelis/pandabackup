//! Fase 7 ponta a ponta: repositório cifrado pela CLI real, com a senha
//! enviada pela entrada padrão (`--senha-stdin`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const PW: &str = "senha-de-teste-123";
const MARK: &[u8] = b"CONTEUDO-SIGILOSO-DA-FASE-7-e1f2";

fn cli(base: &Path, args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"))
        .arg("--data-dir")
        .arg(base)
        // Sem cópia de sombra: com administrador (CI), o modo automático
        // leria arquivos em uso e mudaria o que estes testes conferem. O
        // VSS tem testes próprios (tests/vss.rs).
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

fn all_files(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(b) = std::fs::read(&p) {
                v.push((p.display().to_string(), b));
            }
        }
    }
    v
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn encrypted_repository_end_to_end() {
    let base = tempfile::tempdir().unwrap();
    let b = base.path();
    let repo = b.join("repo");
    let repo_s = repo.to_str().unwrap();
    let src = b.join("origem");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    let mut big = b"texto repetido de um documento qualquer\n".repeat(20_000);
    big.extend_from_slice(MARK);
    std::fs::write(src.join("documento.txt"), &big).unwrap();
    std::fs::write(src.join("sub").join("pequeno.bin"), [7u8; 1000]).unwrap();
    let src_s = src.to_str().unwrap();
    let twice = format!("{PW}\n{PW}\n");

    // Senhas diferentes ou curtas: nada criado.
    let o = cli(
        b,
        &["--senha-stdin", "repo", "init", "--kdf-minimo", repo_s],
        "senha-de-teste-123\noutra-coisa-qualquer\n",
    );
    assert!(!o.status.success());
    assert!(out(&o).contains("não conferem"), "{}", out(&o));
    let o = cli(
        b,
        &["--senha-stdin", "repo", "init", "--kdf-minimo", repo_s],
        "curta\ncurta\n",
    );
    assert!(out(&o).contains("repo.weak_password"), "{}", out(&o));
    assert!(!repo.join("PANDA-REPOSITORY").exists());

    // Criação: chave de recuperação mostrada uma vez.
    let o = cli(
        b,
        &["--senha-stdin", "repo", "init", "--kdf-minimo", repo_s],
        &twice,
    );
    assert!(o.status.success(), "{}", out(&o));
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(text.contains("Formato 3"), "{text}");
    assert!(text.contains("EXPERIMENTAL"), "{text}");
    assert!(text.contains("IRRECUPERÁVEL"), "{text}");
    assert!(!text.contains(PW));
    let lines: Vec<&str> = text.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.contains("CHAVE DE RECUPERAÇÃO"))
        .unwrap();
    let rk = lines[at + 1].trim().to_owned();
    assert_eq!(rk.len(), 69, "{rk}");

    // Sem senha e sem console: recusa clara, nada gravado.
    let o = cli(b, &["snapshot", "list", repo_s], "");
    assert!(!o.status.success());
    assert!(out(&o).contains("cli.no_console"), "{}", out(&o));
    let o = cli(
        b,
        &["--senha-stdin", "snapshot", "list", repo_s],
        "senha-errada-999\n",
    );
    assert!(out(&o).contains("repo.wrong_password"), "{}", out(&o));

    // Backup, verificação completa e restauração byte a byte.
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "snapshot",
            "create",
            repo_s,
            "--dir",
            src_s,
        ],
        &format!("{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let snap = json(&o)["snapshotId"].as_str().unwrap().to_owned();
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "repo",
            "verify",
            "--full",
            repo_s,
        ],
        &format!("{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let v = json(&o);
    assert_eq!(v["formatVersion"], 3);
    assert!(v["noncesChecked"].as_u64().unwrap() > 3);
    assert!(
        v["referencedStoredBytes"].as_u64().unwrap() < v["referencedObjectBytes"].as_u64().unwrap(),
        "{v}"
    );
    let dest = b.join("restaurado");
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "restore",
            repo_s,
            &snap,
            "--to",
            dest.to_str().unwrap(),
        ],
        &format!("{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(std::fs::read(dest.join("documento.txt")).unwrap(), big);
    assert_eq!(
        std::fs::read(dest.join("sub").join("pequeno.bin")).unwrap(),
        [7u8; 1000]
    );

    // Nada em claro no repositório; nem senha nem chave nos logs/catálogo.
    for (p, bytes) in all_files(&repo) {
        assert!(!contains(&bytes, MARK), "conteúdo em claro em {p}");
        assert!(!contains(&bytes, b"documento.txt"), "nome em claro em {p}");
        assert!(!contains(&bytes, PW.as_bytes()), "senha em {p}");
    }
    for (p, bytes) in all_files(&b.join("PandaBackup")) {
        assert!(!contains(&bytes, PW.as_bytes()), "senha em {p}");
        assert!(
            !contains(&bytes, rk.as_bytes()),
            "chave de recuperação em {p}"
        );
        assert!(
            !contains(&bytes, rk.replace('-', "").as_bytes()),
            "chave de recuperação em {p}"
        );
    }

    // Troca de senha: a antiga deixa de abrir, a nova abre.
    let new = "senha-nova-456789";
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "repo",
            "senha",
            "trocar",
            "--kdf-minimo",
            repo_s,
        ],
        &format!("{PW}\n{new}\n{new}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(
        b,
        &["--senha-stdin", "snapshot", "list", repo_s],
        &format!("{PW}\n"),
    );
    assert!(out(&o).contains("repo.wrong_password"), "{}", out(&o));
    let o = cli(
        b,
        &["--senha-stdin", "snapshot", "list", repo_s],
        &format!("{new}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));

    // Esqueceu a senha: chave de recuperação abre e redefine.
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--chave-recuperacao",
            "snapshot",
            "list",
            repo_s,
        ],
        &format!("{}\n", rk.to_lowercase()),
    );
    assert!(o.status.success(), "{}", out(&o));
    let third = "terceira-senha-000";
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "repo",
            "senha",
            "redefinir",
            "--kdf-minimo",
            repo_s,
        ],
        &format!("{rk}\n{third}\n{third}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "repo",
            "senha",
            "redefinir",
            "--kdf-minimo",
            repo_s,
        ],
        &format!("AAAA-{}\n{third}\n{third}\n", &rk[5..]),
    );
    assert!(out(&o).contains("repo.wrong_recovery_key"), "{}", out(&o));

    // Lembrar neste computador: abre sem pedir; esquecer volta a pedir.
    let o = cli(
        b,
        &["--senha-stdin", "repo", "senha", "lembrar", repo_s],
        &format!("{third}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(b, &["snapshot", "list", repo_s], "");
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(b, &["repo", "senha", "esquecer", repo_s], "");
    assert!(o.status.success(), "{}", out(&o));
    let o = cli(b, &["snapshot", "list", repo_s], "");
    assert!(out(&o).contains("cli.no_console"), "{}", out(&o));
    let o = cli(
        b,
        &["--senha-stdin", "repo", "verify", "--full", repo_s],
        &format!("{third}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
}

#[test]
fn json_init_returns_the_recovery_key_once_and_lembrar_works() {
    let base = tempfile::tempdir().unwrap();
    let b = base.path();
    let repo = b.join("repo");
    let repo_s = repo.to_str().unwrap();
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "repo",
            "init",
            "--kdf-minimo",
            "--lembrar",
            repo_s,
        ],
        &format!("{PW}\n{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let v = json(&o);
    assert_eq!(v["header"]["formatVersion"], 3);
    assert_eq!(v["remembered"], true);
    assert_eq!(v["recoveryKey"].as_str().unwrap().len(), 69);
    let o = cli(b, &["repo", "verify", repo_s], "");
    assert!(o.status.success(), "{}", out(&o));
}

#[test]
fn new_recovery_key_replaces_the_old_one() {
    let base = tempfile::tempdir().unwrap();
    let b = base.path();
    let repo = b.join("repo");
    let repo_s = repo.to_str().unwrap();
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--json",
            "repo",
            "init",
            "--kdf-minimo",
            repo_s,
        ],
        &format!("{PW}\n{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let old = json(&o)["recoveryKey"].as_str().unwrap().to_owned();
    let o = cli(
        b,
        &["--senha-stdin", "repo", "senha", "nova-recuperacao", repo_s],
        &format!("{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    let lines: Vec<&str> = text.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.contains("CHAVE DE RECUPERAÇÃO"))
        .unwrap();
    let new = lines[at + 1].trim().to_owned();
    assert_ne!(new, old);
    assert!(text.contains("A anterior não abre mais"), "{text}");
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--chave-recuperacao",
            "snapshot",
            "list",
            repo_s,
        ],
        &format!("{old}\n"),
    );
    assert!(out(&o).contains("repo.wrong_recovery_key"), "{}", out(&o));
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "--chave-recuperacao",
            "snapshot",
            "list",
            repo_s,
        ],
        &format!("{new}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    // Trocar a senha avisa que cópias antigas continuam abrindo.
    let o = cli(
        b,
        &[
            "--senha-stdin",
            "repo",
            "senha",
            "trocar",
            "--kdf-minimo",
            repo_s,
        ],
        &format!("{PW}\noutra-senha-12345\noutra-senha-12345\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("CÓPIA antiga"), "{}", out(&o));
}

/// O PowerShell 5.1 manda um BOM UTF-8 antes do texto do pipe: ele não faz
/// parte da senha (criar e abrir funcionam como sem o BOM).
#[test]
fn a_byte_order_mark_from_powershell_is_not_part_of_the_password() {
    let base = tempfile::tempdir().unwrap();
    let b = base.path();
    let repo = b.join("repo");
    let repo_s = repo.to_str().unwrap();
    let o = cli(
        b,
        &["--senha-stdin", "repo", "init", "--kdf-minimo", repo_s],
        &format!("\u{feff}{PW}\r\n{PW}\r\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    for input in [format!("\u{feff}{PW}\r\n"), format!("{PW}\n")] {
        let o = cli(b, &["--senha-stdin", "snapshot", "list", repo_s], &input);
        assert!(o.status.success(), "{}", out(&o));
    }
}

/// R134: computador novo (catálogo vazio, nenhuma chave lembrada) abre o
/// repositório que já existe, pela senha ou pela chave de recuperação.
#[test]
fn an_existing_repository_opens_on_a_new_computer() {
    let old = tempfile::tempdir().unwrap();
    let repo = old.path().join("repo");
    let repo_s = repo.to_str().unwrap();
    let src = old.path().join("origem");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.txt"), b"conteudo").unwrap();
    let o = cli(
        old.path(),
        &[
            "--senha-stdin",
            "--json",
            "repo",
            "init",
            "--kdf-minimo",
            repo_s,
        ],
        &format!("{PW}\n{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let rk = json(&o)["recoveryKey"].as_str().unwrap().to_owned();
    let o = cli(
        old.path(),
        &[
            "--senha-stdin",
            "snapshot",
            "create",
            repo_s,
            "--dir",
            src.to_str().unwrap(),
        ],
        &format!("{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));

    // Senha errada: nada registrado.
    let new = tempfile::tempdir().unwrap();
    let n = new.path();
    let o = cli(
        n,
        &["--senha-stdin", "repo", "abrir", repo_s],
        "senha-errada-999\n",
    );
    assert!(out(&o).contains("repo.wrong_password"), "{}", out(&o));
    let o = cli(n, &["--json", "repo", "list"], "");
    assert_eq!(json(&o).as_array().map(Vec::len), Some(0), "{}", out(&o));

    // Pela senha, sem lembrar: registrado, a versão aparece, o aviso
    // da criptografia não auditada também.
    let o = cli(
        n,
        &["--senha-stdin", "repo", "abrir", repo_s],
        &format!("{PW}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let text = out(&o);
    assert!(text.contains("1 versão(ões) concluída(s)"), "{text}");
    assert!(text.contains("EXPERIMENTAL"), "{text}");
    let o = cli(n, &["--json", "repo", "list"], "");
    assert_eq!(json(&o).as_array().map(Vec::len), Some(1), "{}", out(&o));
    let o = cli(n, &["repo", "verify", repo_s], "");
    assert!(out(&o).contains("cli.no_console"), "{}", out(&o));

    // Outro computador novo, pela chave de recuperação, lembrando a chave:
    // depois abre sem pedir nada.
    let other = tempfile::tempdir().unwrap();
    let m = other.path();
    let o = cli(
        m,
        &[
            "--json",
            "--chave-recuperacao",
            "--senha-stdin",
            "repo",
            "abrir",
            "--lembrar",
            repo_s,
        ],
        &format!("{rk}\n"),
    );
    assert!(o.status.success(), "{}", out(&o));
    let v = json(&o);
    assert_eq!(v["versions"], 1, "{v}");
    assert_eq!(v["remembered"], true, "{v}");
    assert_eq!(v["formatVersion"], 3, "{v}");
    assert!(!out(&o).contains(&rk));
    let o = cli(m, &["repo", "verify", repo_s], "");
    assert!(o.status.success(), "{}", out(&o));
}
