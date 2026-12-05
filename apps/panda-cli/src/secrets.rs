//! Senha e chave de recuperação na linha de comando (Fase 7).
//!
//! Segredos **nunca** chegam por argumento nem por variável de ambiente
//! (ficariam na lista de processos, no histórico do terminal ou em logs):
//! são digitados no console sem eco ou, com `--senha-stdin`, lidos linha a
//! linha da entrada padrão (scripts e testes). Os prompts vão para a saída
//! de erro, para não misturar com a saída JSON.

use panda_repository::{Credentials, RecoveryKey, Repository, SecretKey};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use zeroize::Zeroizing;

type Err = (&'static str, String);

#[derive(Debug, Clone, Default)]
pub(crate) struct SecretOpts {
    /// Ler segredos da entrada padrão (uma linha cada).
    pub stdin: bool,
    /// Abrir com a chave de recuperação em vez da senha.
    pub recovery: bool,
    /// Pasta das chaves lembradas neste computador.
    pub keys_dir: PathBuf,
}

static OPTS: OnceLock<SecretOpts> = OnceLock::new();

pub(crate) fn configure(o: SecretOpts) {
    let _ = OPTS.set(o);
}

fn opts() -> SecretOpts {
    OPTS.get().cloned().unwrap_or_default()
}

pub(crate) fn uses_stdin() -> bool {
    opts().stdin
}

pub(crate) fn uses_recovery() -> bool {
    opts().recovery
}

/// Lê um segredo: console sem eco ou próxima linha da entrada padrão.
pub(crate) fn read_secret(prompt: &str) -> Result<Zeroizing<String>, Err> {
    if opts().stdin {
        let mut line = Zeroizing::new(String::with_capacity(1024));
        let n = std::io::stdin()
            .read_line(&mut line)
            .map_err(|e| ("cli.stdin", e.to_string()))?;
        if n == 0 {
            return Err((
                "cli.secret_missing",
                "faltou uma linha na entrada padrão (--senha-stdin)".into(),
            ));
        }
        while line.ends_with('\n') || line.ends_with('\r') {
            line.pop();
        }
        // O PowerShell 5.1 põe um BOM UTF-8 no começo do que manda pelo
        // pipe (`"senha" | pandabackup-cli --senha-stdin ...`): ele não faz
        // parte da senha.
        if line.starts_with('\u{feff}') {
            line.drain(..'\u{feff}'.len_utf8());
        }
        return Ok(line);
    }
    eprint!("{prompt}");
    let _ = std::io::stderr().flush();
    match panda_fs_windows::console::read_line_no_echo() {
        Ok(Some(l)) => {
            eprintln!();
            Ok(Zeroizing::new(l))
        }
        Ok(None) => Err((
            "cli.no_console",
            "não há console para pedir a senha; use --senha-stdin e envie a senha pela entrada padrão"
                .into(),
        )),
        Err(e) => Err(("cli.console", e.to_string())),
    }
}

/// Pede uma senha nova duas vezes e confere a regra mínima.
pub(crate) fn new_password() -> Result<Zeroizing<String>, Err> {
    let p1 = read_secret(&format!(
        "Nova senha (mínimo {} caracteres): ",
        panda_repository::MIN_PASSWORD_CHARS
    ))?;
    panda_repository::check_password(p1.as_bytes()).map_err(|e| (e.code(), e.to_string()))?;
    let p2 = read_secret("Repita a senha: ")?;
    if p1 != p2 {
        return Err((
            "cli.password_mismatch",
            "as senhas não conferem; nada foi alterado".into(),
        ));
    }
    Ok(p1)
}

/// Arquivo da chave lembrada de um repositório.
pub(crate) fn remembered_path(repository_id: &str) -> PathBuf {
    opts().keys_dir.join(format!("{repository_id}.key"))
}

pub(crate) fn read_recovery_key() -> Result<RecoveryKey, Err> {
    let t = read_secret("Chave de recuperação: ")?;
    RecoveryKey::parse(&t).map_err(|e| ("repo.wrong_recovery_key", e.to_string()))
}

/// Credenciais para abrir `path`: nenhuma (formatos 1 e 2), a chave de
/// recuperação (`--chave-recuperacao`), a chave lembrada neste computador
/// ou a senha digitada.
pub(crate) fn credentials_for(path: &Path) -> Result<Credentials, Err> {
    let Ok(h) = Repository::probe(path) else {
        // O erro real aparece ao abrir.
        return Ok(Credentials::None);
    };
    if !h.is_encrypted() {
        return Ok(Credentials::None);
    }
    if opts().recovery {
        return read_recovery_key().map(Credentials::Recovery);
    }
    let remembered = remembered_path(&h.repository_id);
    if remembered.exists() {
        match panda_keystore::load_repo_key(&remembered, &h.repository_id) {
            Ok(k) => {
                if let Some(key) = SecretKey::from_bytes(k.as_slice()) {
                    return Ok(Credentials::Master(key));
                }
            }
            Err(e) => {
                eprintln!(
                    "A chave lembrada neste computador não pôde ser lida ({e}); pedindo a senha."
                );
            }
        }
    }
    let pw = read_secret(&format!("Senha do repositório {}: ", path.display()))?;
    Ok(Credentials::Password(Zeroizing::new(
        pw.as_bytes().to_vec(),
    )))
}
