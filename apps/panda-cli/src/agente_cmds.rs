//! `agente`: serviço do Windows (fase Agente, ADR-025).
//!
//! - `instalar` / `desinstalar` / `status`: o serviço em si;
//! - `adotar`: entrega ao serviço o catálogo, as chaves lembradas e os
//!   repositórios do usuário (o original fica intacto); daí em diante a CLI
//!   manda os comandos para o serviço (`--local` usa o modo antigo);
//! - `devolver`: desfaz a entrega (os repositórios voltam a ser do usuário).
//!
//! Subcomandos ocultos: `servico` (o Windows chama), `receber-adocao` e
//! `recarregar` (rodam dentro do serviço, a pedido de um administrador).

use crate::{CmdResult, print_json};
use clap::Subcommand;
use panda_agent::{DEFAULT_SERVICE, State, UserMarker};
use panda_catalog::{Catalog, CatalogPaths};
use panda_fs_windows::AppDirs;
use panda_fs_windows::token::Sid;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;
use zeroize::{Zeroize, Zeroizing};

type Err = (&'static str, String);

#[derive(Subcommand, Debug)]
pub enum AgenteCmd {
    /// Instala e inicia o serviço (terminal de administrador). Ele roda
    /// numa conta própria, sem ser administrador.
    Instalar {
        #[arg(long, default_value = DEFAULT_SERVICE)]
        nome: String,
    },
    /// Para e remove o serviço. Nada é apagado: catálogo, chaves e
    /// repositórios ficam. Exige `agente devolver` antes, se houve adoção.
    Desinstalar {
        #[arg(long, default_value = DEFAULT_SERVICE)]
        nome: String,
    },
    /// Atualiza o serviço para esta versão (terminal de administrador):
    /// para o serviço, troca o executável e o ícone da bandeja da pasta
    /// dele e o inicia de novo; se ele não voltar, a versão anterior é
    /// devolvida. O instalador faz isso sozinho. Nada de dados muda.
    Atualizar {
        #[arg(long, default_value = DEFAULT_SERVICE)]
        nome: String,
    },
    /// (Interno) Passo do instalador depois de copiar os arquivos: atualiza
    /// o serviço se ele existe; senão, instala se `--instalar-servico`.
    #[command(hide = true)]
    PosInstalacao {
        #[arg(long)]
        instalar_servico: bool,
        /// Erros numa janela (instalador com interface).
        #[arg(long)]
        janela: bool,
        #[arg(long, default_value = DEFAULT_SERVICE)]
        nome: String,
    },
    /// (Interno) Passo do desinstalador antes de apagar os arquivos: remove
    /// o serviço (recusa se ele ainda guarda repositórios). Falhar cancela
    /// a desinstalação.
    #[command(hide = true)]
    PreDesinstalacao {
        /// Erros numa janela (desinstalador com interface).
        #[arg(long)]
        janela: bool,
        #[arg(long, default_value = DEFAULT_SERVICE)]
        nome: String,
    },
    /// Estado do serviço e da adoção.
    Status {
        #[arg(long, default_value = DEFAULT_SERVICE)]
        nome: String,
    },
    /// Entrega ao serviço seus repositórios, catálogo e chaves lembradas
    /// (terminal de administrador, com o seu usuário). Depois disso só o
    /// serviço grava nos repositórios: um programa malicioso rodando como
    /// você não consegue apagá-los. O catálogo original fica intacto.
    Adotar {
        #[arg(long, default_value = DEFAULT_SERVICE)]
        nome: String,
    },
    /// Desfaz a adoção: os repositórios voltam a ser seus (terminal de
    /// administrador). Os snapshots feitos pelo serviço continuam no
    /// repositório; `catalog sync <repo>` os traz para o catálogo local.
    Devolver {
        #[arg(long, default_value = DEFAULT_SERVICE)]
        nome: String,
    },
    /// Cópia de sombra (VSS) pelo serviço: lê arquivos em uso (Outlook,
    /// bancos de dados). Desligada até um administrador ligar. Ligar põe a
    /// conta do serviço no grupo Operadores de Backup (só o que o VSS
    /// exige; o serviço continua sem poder restaurar ou gravar por cima) e
    /// reinicia o serviço.
    Vss {
        /// ligar, desligar ou estado.
        #[arg(value_parser = ["ligar", "desligar", "estado"])]
        acao: String,
        #[arg(long, default_value = DEFAULT_SERVICE)]
        nome: String,
    },
    /// (Interno) Entrada do serviço do Windows.
    #[command(hide = true)]
    Servico {
        #[arg(long)]
        nome: String,
    },
    /// (Interno) Recebe a adoção dentro do serviço.
    #[command(hide = true)]
    ReceberAdocao {
        #[arg(long)]
        pasta: PathBuf,
    },
    /// (Interno) Reinicia o monitor do serviço.
    #[command(hide = true)]
    Recarregar,
    /// (Interno) Uma rodada das tarefas automáticas, dentro do serviço.
    #[command(hide = true)]
    Tarefas,
    /// (Interno) Estado e avisos em JSON, para o ícone da bandeja.
    #[command(hide = true)]
    Resumo,
}

fn svc_err(e: &panda_agent::install::InstallError) -> Err {
    (e.code(), e.to_string())
}

fn client_err(e: panda_agent::client::ClientError) -> Err {
    use panda_agent::client::ClientError as C;
    let code = match &e {
        C::NotInstalled(_) => "agent.not_installed",
        C::NotRunning(_) => "agent.not_running",
        C::Untrusted(..) => "agent.untrusted_server",
        C::Refused { codigo, mensagem } => {
            return ("agent.refused", format!("{mensagem} [{codigo}]"));
        }
        C::Answer(_) => "agent.answer",
        C::Fs(_) | C::Proto(_) | C::Unexpected => "agent.connection",
    };
    (code, e.to_string())
}

fn needs_admin() -> Result<(), Err> {
    if panda_fs_windows::token::current_is_admin() {
        Ok(())
    } else {
        Err((
            "agent.needs_admin",
            "abra o terminal como administrador (UAC) para este comando".into(),
        ))
    }
}

fn now() -> String {
    panda_repository::now_utc()
}

fn stamp() -> String {
    now().replace([':', '-'], "")
}

// ------------------------------------------------------------ repasse

/// Resposta a uma pergunta do comando que roda no serviço: senha sem eco
/// (ou da entrada padrão com `--senha-stdin`); confirmação, uma linha.
fn answer(prompt: &str, secret: bool) -> Result<Zeroizing<String>, String> {
    if secret {
        return crate::secrets::read_secret(prompt).map_err(|(_, m)| m);
    }
    eprint!("{prompt}");
    let _ = std::io::stderr().flush();
    let mut line = Zeroizing::new(String::new());
    match std::io::stdin().read_line(&mut line) {
        Ok(n) if n > 0 => {
            while line.ends_with('\n') || line.ends_with('\r') {
                line.pop();
            }
            Ok(line)
        }
        _ => Ok(Zeroizing::new(String::new())),
    }
}

fn output(err: bool, text: &str) {
    if err {
        eprint!("{text}");
        let _ = std::io::stderr().flush();
    } else {
        print!("{text}");
        let _ = std::io::stdout().flush();
    }
}

fn exit_code(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// Manda este comando (os argumentos como vieram) para o serviço.
pub(crate) fn forward(service: &str) -> CmdResult {
    let args = std::env::args_os()
        .skip(1)
        .map(std::ffi::OsString::into_string)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| {
            (
                "cli.args",
                "argumento com caracteres que o serviço não aceita; use --local".to_owned(),
            )
        })?;
    let dir = std::env::current_dir()
        .ok()
        .map(|d| d.display().to_string());
    let code = panda_agent::client::run(service, args, dir, &mut answer, &mut output)
        .map_err(client_err)?;
    Ok(exit_code(code))
}

/// Pedido interno ao serviço (adoção, recarregar), respondendo às
/// perguntas com `reply`.
fn request(
    service: &str,
    args: &[&str],
    reply: &mut panda_agent::client::Answer<'_>,
) -> Result<i32, Err> {
    panda_agent::client::run(
        service,
        args.iter().map(|s| (*s).to_owned()).collect(),
        None,
        reply,
        &mut output,
    )
    .map_err(client_err)
}

// ------------------------------------------------------------ comandos

pub(crate) fn run(json: bool, dirs: &AppDirs, cmd: &AgenteCmd) -> CmdResult {
    match cmd {
        AgenteCmd::Instalar { nome } => install(json, nome),
        AgenteCmd::Desinstalar { nome } => uninstall(json, nome),
        AgenteCmd::Atualizar { nome } => update(json, nome),
        AgenteCmd::PosInstalacao {
            instalar_servico,
            janela,
            nome,
        } => post_install(json, nome, *instalar_servico, *janela),
        AgenteCmd::PreDesinstalacao { janela, nome } => pre_uninstall(json, nome, *janela),
        AgenteCmd::Status { nome } => status(json, dirs, nome),
        AgenteCmd::Adotar { nome } => adopt(json, dirs, nome),
        AgenteCmd::Devolver { nome } => give_back(json, dirs, nome),
        AgenteCmd::Vss { acao, nome } => vss(json, acao, nome),
        AgenteCmd::Servico { nome } => {
            panda_agent::service::run(nome).map_err(|m| ("agent.service", m))?;
            Ok(ExitCode::SUCCESS)
        }
        AgenteCmd::ReceberAdocao { pasta } => receive(json, dirs, pasta),
        AgenteCmd::Recarregar => {
            if !json {
                println!("O monitor do serviço será reiniciado.");
            }
            Ok(ExitCode::SUCCESS)
        }
        AgenteCmd::Tarefas => crate::agenda_cmds::run_due(dirs),
        AgenteCmd::Resumo => crate::agenda_cmds::run_summary(dirs),
    }
}

fn install(json: bool, name: &str) -> CmdResult {
    let exe = std::env::current_exe().map_err(|e| ("agent.exe", e.to_string()))?;
    let r = panda_agent::install::install(name, &exe).map_err(|e| svc_err(&e))?;
    if json {
        print_json(&r);
    } else {
        println!("Serviço {} instalado e rodando.", r.service);
        println!("  Conta:       {} (sem ser administrador)", r.account);
        println!("  Executável:  {}", r.executable.display());
        println!("  Dados:       {}", r.data.display());
        if let Some(t) = &r.tray {
            println!("  Bandeja:     {} (abre no login)", t.display());
        }
        for w in &r.warnings {
            println!("ATENÇÃO: {w}");
        }
        println!(
            "Próximo passo: `pandabackup-cli agente adotar` (terminal de administrador, com o seu usuário)."
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn update(json: bool, name: &str) -> CmdResult {
    needs_admin()?;
    let exe = std::env::current_exe().map_err(|e| ("agent.exe", e.to_string()))?;
    let u = panda_agent::install::update(name, &exe, env!("CARGO_PKG_VERSION"))
        .map_err(|e| svc_err(&e))?;
    if json {
        print_json(&u);
    } else {
        if u.replaced.is_empty() {
            println!(
                "Serviço {} já está na versão {}; nada a trocar.",
                u.service, u.version
            );
        } else {
            println!(
                "Serviço {} atualizado: {} -> {}.",
                u.service,
                u.previous_version
                    .as_deref()
                    .unwrap_or("versão desconhecida"),
                u.version
            );
            for p in &u.replaced {
                println!("  Trocado: {}", p.display());
            }
        }
        for w in &u.warnings {
            println!("ATENÇÃO: {w}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Passo do instalador (Fase 13b). Com `window`, um erro também aparece
/// numa janela: a saída de texto do instalador não chega ao usuário.
fn post_install(json: bool, name: &str, install_service: bool, window: bool) -> CmdResult {
    let exists = panda_fs_windows::svc::service_exists(name)
        .map_err(|e| ("agent.install_failed", format!("consultar serviço: {e}")));
    let existed = matches!(exists, Ok(true));
    let r = match exists {
        Err(e) => Err(e),
        Ok(true) => update(json, name),
        Ok(false) if install_service => needs_admin().and_then(|()| install(json, name)),
        Ok(false) => {
            if json {
                print_json(&serde_json::json!({ "service": name, "installed": false }));
            } else {
                println!(
                    "Serviço {name} não instalado (dá para instalar depois em Configurações > Serviço)."
                );
            }
            Ok(ExitCode::SUCCESS)
        }
    };
    if window && let Err((_, m)) = &r {
        let what = if existed {
            "atualizado; ele continua na versão anterior"
        } else {
            "instalado"
        };
        panda_fs_windows::console::message_box(
            "PANDA BACKUP",
            &format!(
                "O PANDA BACKUP foi instalado, mas o serviço de backup em segundo plano não foi {what}.\n\n{m}\n\nO aplicativo funciona sem o serviço; dá para tentar de novo em Configurações > Serviço."
            ),
            true,
        );
    }
    r
}

/// Passo do desinstalador (Fase 13b): sem serviço, nada a fazer; com ele,
/// a remoção normal (que recusa se ainda guarda repositórios). Falhar
/// cancela a desinstalação: nada é removido.
fn pre_uninstall(json: bool, name: &str, window: bool) -> CmdResult {
    let r = match panda_fs_windows::svc::service_exists(name) {
        Err(e) => Err(("agent.install_failed", format!("consultar serviço: {e}"))),
        Ok(false) => Ok(ExitCode::SUCCESS),
        Ok(true) => uninstall(json, name),
    };
    if window && let Err((code, m)) = &r {
        let why = if *code == "agent.adopted" {
            "O serviço do PANDA BACKUP guarda os seus backups (proteção contra programas maliciosos). Antes de desinstalar, abra o PANDA BACKUP e use Configurações > Serviço > Devolver ao meu usuário.".to_owned()
        } else {
            format!("Não foi possível remover o serviço de backup: {m}")
        };
        panda_fs_windows::console::message_box(
            "PANDA BACKUP",
            &format!("A desinstalação foi cancelada e nada foi removido.\n\n{why}"),
            true,
        );
    }
    r
}

fn vss(json: bool, action: &str, name: &str) -> CmdResult {
    if action == "estado" {
        let on = panda_agent::install::vss_enabled(name).map_err(|e| svc_err(&e))?;
        if json {
            print_json(&serde_json::json!({ "service": name, "vss": on }));
        } else if on {
            println!("Cópia de sombra pelo serviço {name}: LIGADA.");
        } else {
            println!(
                "Cópia de sombra pelo serviço {name}: desligada (arquivos em uso ficam de fora; ligue com `agente vss ligar` num terminal de administrador)."
            );
        }
        return Ok(ExitCode::SUCCESS);
    }
    let on = action == "ligar";
    let changed = panda_agent::install::set_vss(name, on).map_err(|e| svc_err(&e))?;
    if json {
        print_json(&serde_json::json!({ "service": name, "vss": on, "changed": changed }));
    } else {
        match (on, changed) {
            (true, true) => {
                println!("Cópia de sombra LIGADA no serviço {name} (serviço reiniciado).");
                println!(
                    "A conta do serviço entrou no grupo Operadores de Backup: só para pedir cópias de sombra; ela continua sem poder restaurar nem gravar por cima de arquivos."
                );
                println!(
                    "Antes de cada cópia o espaço livre para cópias de sombra é conferido (mínimo 1 GiB), para não levar o Windows a apagar pontos de restauração."
                );
            }
            (true, false) => println!("A cópia de sombra já estava ligada no serviço {name}."),
            (false, true) => println!(
                "Cópia de sombra DESLIGADA no serviço {name} (serviço reiniciado); arquivos em uso ficam de fora dos backups."
            ),
            (false, false) => println!("A cópia de sombra já estava desligada no serviço {name}."),
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn uninstall(json: bool, name: &str) -> CmdResult {
    needs_admin()?;
    let base = panda_agent::service_base(name).map_err(|e| ("agent.paths", e.to_string()))?;
    if State::load(&base)
        .map_err(|m| ("agent.state", m))?
        .is_some()
    {
        return Err((
            "agent.adopted",
            "o serviço ainda guarda repositórios: rode `agente devolver` antes (senão eles ficariam sem dono que grave neles)".into(),
        ));
    }
    let u = panda_agent::install::uninstall(name).map_err(|e| svc_err(&e))?;
    if json {
        print_json(
            &serde_json::json!({ "service": name, "dataKept": u.data, "warnings": u.warnings }),
        );
    } else {
        println!(
            "Serviço {name} removido. Nada foi apagado; os dados do serviço ficaram em {}.",
            u.data.display()
        );
        for w in &u.warnings {
            println!("ATENÇÃO: {w}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn status(json: bool, dirs: &AppDirs, name: &str) -> CmdResult {
    let s = panda_agent::install::status(name).map_err(|e| svc_err(&e))?;
    let marker = UserMarker::load(&dirs.root);
    if json {
        print_json(&serde_json::json!({ "service": s, "thisUserRoutesToService": marker }));
    } else {
        println!(
            "Serviço {}: {}",
            s.service,
            match (s.installed, s.running) {
                (false, _) => "não instalado",
                (true, false) => "instalado, PARADO",
                (true, true) => "rodando",
            }
        );
        match (&s.owner, &s.adopted_at) {
            (Some(o), Some(t)) => println!("Adotado em {t} pelo usuário {o}"),
            _ => println!("Adoção: nenhuma (ou só visível num terminal de administrador)"),
        }
        match marker {
            Some(m) => println!(
                "Este usuário: comandos vão para o serviço {} (use --local para o modo antigo)",
                m.servico
            ),
            None => println!("Este usuário: comandos rodam localmente"),
        }
    }
    Ok(ExitCode::SUCCESS)
}

// ------------------------------------------------------------ adoção

const PACKAGE_AAD: &[u8] = b"PANDA BACKUP / agente / adocao / v1";
const CATALOG_FILE: &str = "catalogo.db";
const PACKAGE_FILE: &str = "segredos.bin";
const PACKAGE_MAX: u64 = 4 * 1024 * 1024;

/// Chaves e segredos lembrados pelo usuário, a caminho do serviço.
#[derive(Serialize, Deserialize, Default)]
struct Package {
    versao: u32,
    repos: Vec<(String, String)>,
    destinos: Vec<(String, String)>,
}

impl Drop for Package {
    fn drop(&mut self) {
        for (_, v) in self.repos.iter_mut().chain(self.destinos.iter_mut()) {
            v.zeroize();
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn hex(b: &[u8]) -> Zeroizing<String> {
    let mut s = Zeroizing::new(String::with_capacity(b.len() * 2));
    for x in b {
        s.push(char::from(b"0123456789abcdef"[usize::from(x >> 4)]));
        s.push(char::from(b"0123456789abcdef"[usize::from(x & 15)]));
    }
    s
}

fn unhex(s: &str) -> Option<Zeroizing<Vec<u8>>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Zeroizing::new(Vec::with_capacity(s.len() / 2));
    for pair in s.as_bytes().chunks(2) {
        let d = |c: u8| char::from(c).to_digit(16);
        out.push(u8::try_from(d(pair[0])? * 16 + d(pair[1])?).ok()?);
    }
    Some(out)
}

/// Chave do catálogo em trânsito e chave do pacote, derivadas da chave de
/// transporte (nunca gravada; só passa pelo pipe).
fn transport_keys(
    k: &panda_repository::SecretKey,
) -> Result<(panda_keystore::CatalogKey, panda_repository::SecretKey), Err> {
    let cat = k.subkey(b"panda-agente/adocao/catalogo");
    let cat = panda_keystore::CatalogKey::from_secret_bytes(cat.bytes())
        .ok_or(("agent.adopt", "chave de transporte inválida".to_owned()))?;
    Ok((cat, k.subkey(b"panda-agente/adocao/segredos")))
}

/// Lê as chaves lembradas do usuário (`<id>.key`, `destino-<id>.segredo`).
fn collect_secrets(keys_dir: &Path) -> Result<Package, Err> {
    let mut pkg = Package {
        versao: 1,
        repos: Vec::new(),
        destinos: Vec::new(),
    };
    let rd = match std::fs::read_dir(keys_dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(pkg),
        Err(e) => return Err(("agent.adopt", format!("pasta de chaves: {e}"))),
    };
    for entry in rd {
        let entry = entry.map_err(|e| ("agent.adopt", format!("pasta de chaves: {e}")))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let bad = |e: panda_keystore::KeyStoreError| {
            (
                "agent.adopt",
                format!("{name}: não foi possível ler ({e}); nada foi entregue"),
            )
        };
        if let Some(id) = name
            .strip_prefix("destino-")
            .and_then(|n| n.strip_suffix(".segredo"))
            && valid_id(id)
        {
            let s = panda_keystore::load_destination_secret(&path, id).map_err(bad)?;
            pkg.destinos.push((id.to_owned(), s.as_str().to_owned()));
        } else if let Some(id) = name.strip_suffix(".key")
            && valid_id(id)
        {
            let k = panda_keystore::load_repo_key(&path, id).map_err(bad)?;
            pkg.repos
                .push((id.to_owned(), hex(k.as_slice()).as_str().to_owned()));
        } else {
            eprintln!(
                "Aviso: {name} na pasta de chaves não é uma chave conhecida; não foi entregue."
            );
        }
    }
    Ok(pkg)
}

/// Avisa (na saída de erro, sem quebrar o JSON) o que a troca de
/// permissões deixou de fora de propósito: links dentro do repositório
/// (nunca seguidos) e arquivos com mais de um nome (não tocados).
fn warn_tree(repo: &Path, r: &panda_fs_windows::tree_acl::TreeReport) {
    for l in &r.links {
        eprintln!(
            "ATENÇÃO: {}: link dentro do repositório ({}); só o link mudou, o destino dele não.",
            repo.display(),
            l.display()
        );
    }
    for h in &r.hard_links {
        eprintln!(
            "ATENÇÃO: {}: arquivo com mais de um nome ({}); as permissões dele não foram trocadas.",
            repo.display(),
            h.display()
        );
    }
}

fn user_repo_sddl(user: &str) -> String {
    format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{user})")
}

fn enable_admin_privileges() -> Result<(), Err> {
    for p in [
        "SeBackupPrivilege",
        "SeRestorePrivilege",
        "SeTakeOwnershipPrivilege",
    ] {
        match panda_fs_windows::token::enable_privilege(p) {
            Ok(true) => {}
            Ok(false) => {
                return Err((
                    "agent.needs_admin",
                    format!("o terminal não tem o privilégio {p}; abra como administrador"),
                ));
            }
            Err(e) => return Err(("agent.privilege", e.to_string())),
        }
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AdoptOut {
    service: String,
    repositories: Vec<PathBuf>,
    remembered_keys: usize,
    destination_secrets: usize,
}

fn adopt(json: bool, dirs: &AppDirs, name: &str) -> CmdResult {
    needs_admin()?;
    let st = panda_agent::install::status(name).map_err(|e| svc_err(&e))?;
    if !st.running {
        return Err((
            "agent.not_running",
            format!("o serviço {name} não está instalado ou não está rodando"),
        ));
    }
    let base = panda_agent::service_base(name).map_err(|e| ("agent.paths", e.to_string()))?;
    if let Some(s) = State::load(&base).map_err(|m| ("agent.state", m))? {
        return Err((
            "agent.already_adopted",
            format!("o serviço já recebeu os repositórios do usuário {}", s.dono),
        ));
    }
    let user =
        panda_fs_windows::acl::current_user_sid().map_err(|e| ("agent.identity", e.to_string()))?;
    // Nenhum monitor local enquanto o catálogo é copiado.
    let _monitor = panda_fs_windows::lock::acquire(
        &dirs.root.join(crate::monitor_cmds::MONITOR_LOCK),
        Duration::from_millis(300),
    )
    .map_err(|_| {
        (
            "agent.local_monitor",
            "um `monitor run` local está rodando; pare-o (Ctrl+C) antes da adoção".to_owned(),
        )
    })?;
    // O que vai ser entregue.
    let cat = crate::repo_cmds::open_catalog(dirs)?;
    let repos = cat.repositories().map_err(crate::cat_err)?;
    let monitored: std::collections::HashSet<String> = cat
        .monitored_folders()
        .map_err(crate::cat_err)?
        .into_iter()
        .map(|f| f.repository_id)
        .collect();
    drop(cat);
    let mut problems = Vec::new();
    let mut repo_paths = Vec::new();
    let system = panda_fs_windows::dirs::system_folders();
    let profiles = panda_fs_windows::dirs::user_profiles().ok();
    for r in &repos {
        let p = PathBuf::from(&r.location);
        if !p.is_dir() {
            problems.push(format!(
                "{}: repositório não encontrado (disco desconectado?)",
                r.location
            ));
            continue;
        }
        if panda_fs_windows::medium::is_network(&p) {
            problems.push(format!(
                "{}: repositório em pasta de rede não pode ser entregue ao serviço",
                r.location
            ));
            continue;
        }
        // Revisão R45: o catálogo é do usuário (um programa dele pode
        // acrescentar linhas). Antes de trocar permissões, a pasta tem de
        // ser um repositório PANDA de verdade, o mesmo do catálogo (sem
        // junção, que o probe recusa) e fora das pastas do sistema.
        let abs = std::path::absolute(&p).unwrap_or_else(|_| p.clone());
        if is_system_folder(&abs, &system, profiles.as_deref()) {
            problems.push(format!(
                "{}: pasta do sistema ou raiz de disco/perfil; as permissões dela não podem ser trocadas",
                r.location
            ));
            continue;
        }
        let header = match panda_repository::Repository::probe(&p) {
            Ok(h) => h,
            Err(e) => {
                problems.push(format!(
                    "{}: não é um repositório PANDA BACKUP ({e})",
                    r.location
                ));
                continue;
            }
        };
        if !header.repository_id.eq_ignore_ascii_case(&r.id) {
            problems.push(format!(
                "{}: o repositório nesta pasta não é o registrado no catálogo",
                r.location
            ));
            continue;
        }
        let encrypted = header.is_encrypted();
        if encrypted
            && monitored.contains(&r.id)
            && !crate::secrets::remembered_path(&r.id).exists()
        {
            problems.push(format!(
                "{}: monitorado e cifrado, mas sem chave lembrada; o serviço não teria como abri-lo sozinho. Rode `repo senha lembrar {}` antes",
                r.location, r.location
            ));
            continue;
        }
        repo_paths.push(abs);
    }
    if !problems.is_empty() {
        return Err((
            "agent.adopt_blocked",
            format!("nada foi entregue:\n  {}", problems.join("\n  ")),
        ));
    }
    let pkg = collect_secrets(&dirs.keys)?;
    let (n_keys, n_dest) = (pkg.repos.len(), pkg.destinos.len());

    // 1. Pasta de transferência dentro dos dados do serviço (só SYSTEM,
    //    Administradores e o serviço), com o catálogo e as chaves
    //    cifrados por uma chave de transporte de uso único.
    let staging = base.join(format!("adocao-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir(&staging)
        .map_err(|e| ("agent.adopt", format!("pasta de transferência: {e}")))?;
    let result = (|| -> Result<(), Err> {
        let k =
            panda_repository::SecretKey::generate().map_err(|e| ("agent.adopt", e.to_string()))?;
        let (cat_key, pkg_key) = transport_keys(&k)?;
        panda_catalog::export_rekeyed(
            &CatalogPaths::in_dir(&dirs.catalog),
            &staging.join(CATALOG_FILE),
            &cat_key,
        )
        .map_err(crate::cat_err)?;
        let plain =
            Zeroizing::new(serde_json::to_vec(&pkg).map_err(|e| ("agent.adopt", e.to_string()))?);
        let sealed = panda_crypto::seal(&pkg_key, PACKAGE_AAD, &plain)
            .map_err(|e| ("agent.adopt", e.to_string()))?;
        panda_fs_windows::atomic::write_new(&staging.join(PACKAGE_FILE), &sealed)
            .map_err(|e| ("agent.adopt", e.to_string()))?;
        // 2. O serviço importa (com uma chave dele, DPAPI da conta dele).
        let staging_text = staging.display().to_string();
        let mut asked = false;
        let code = request(
            name,
            &["agente", "receber-adocao", "--pasta", &staging_text],
            &mut |_, _| {
                if asked {
                    return Err("o serviço pediu a chave de transporte duas vezes".into());
                }
                asked = true;
                Ok(hex(k.bytes()))
            },
        )?;
        if code != 0 {
            return Err((
                "agent.adopt",
                "o serviço não importou a adoção; nada mudou nos repositórios".into(),
            ));
        }
        Ok(())
    })();
    // A pasta de transferência só tem o que esta função criou, cifrado com
    // uma chave que já não existe.
    for f in [CATALOG_FILE, PACKAGE_FILE] {
        let _ = std::fs::remove_file(staging.join(f));
    }
    let _ = std::fs::remove_dir(&staging);
    result?;

    // 3. Repositórios passam a ser do serviço (dono: Administradores).
    enable_admin_privileges()?;
    let service_sid =
        panda_fs_windows::svc::lookup_account(&panda_fs_windows::svc::virtual_account(name))
            .map_err(|e| ("agent.identity", e.to_string()))?;
    let admins = Sid::administrators().map_err(|e| ("agent.identity", e.to_string()))?;
    let owner = Sid::parse(&user).map_err(|e| ("agent.identity", e.to_string()))?;
    let sddl = panda_fs_windows::svc::service_data_sddl(&service_sid);
    let mut done: Vec<&PathBuf> = Vec::new();
    for p in &repo_paths {
        let applied = panda_fs_windows::svc::reset_tree_security(p, &sddl, Some(&admins));
        if let Ok(r) = &applied {
            warn_tree(p, r);
        }
        if let Err(e) = applied {
            // Desfaz o que já mudou: ninguém fica sem acesso ao próprio
            // repositório por uma adoção pela metade.
            let mut undo_fail = Vec::new();
            for q in done.iter().chain(std::iter::once(&p)) {
                if let Err(u) = panda_fs_windows::svc::reset_tree_security(
                    q,
                    &user_repo_sddl(&user),
                    Some(&owner),
                ) {
                    undo_fail.push(format!("{}: {u}", q.display()));
                }
            }
            return Err((
                "agent.adopt_acl",
                format!(
                    "{}: permissões não puderam ser trocadas ({e}); adoção desfeita{}. O catálogo importado pelo serviço ficou sem uso.",
                    p.display(),
                    if undo_fail.is_empty() {
                        String::new()
                    } else {
                        format!(" — ATENÇÃO, não desfeito em: {}", undo_fail.join("; "))
                    }
                ),
            ));
        }
        done.push(p);
    }
    // 4. Estado do serviço e marca do usuário.
    State {
        dono: user.clone(),
        adotado_em: now(),
        repositorios: repo_paths.clone(),
    }
    .save(&base)
    .map_err(|m| ("agent.state", m))?;
    let marker = UserMarker {
        servico: name.to_owned(),
        adotado_em: now(),
    };
    let body = serde_json::to_vec_pretty(&marker).map_err(|e| ("agent.marker", e.to_string()))?;
    panda_fs_windows::atomic::write_replace(&UserMarker::path(&dirs.root), &body)
        .map_err(|e| ("agent.marker", e.to_string()))?;
    // 5. O monitor do serviço começa.
    let _ = request(name, &["agente", "recarregar"], &mut |_, _| {
        Err("sem perguntas".into())
    });
    if json {
        print_json(&AdoptOut {
            service: name.into(),
            repositories: repo_paths,
            remembered_keys: n_keys,
            destination_secrets: n_dest,
        });
    } else {
        println!("Adoção concluída. O serviço {name} agora guarda:");
        for p in &repo_paths {
            println!("  {}", p.display());
        }
        println!(
            "{n_keys} chave(s) lembrada(s) e {n_dest} senha(s) de destino foram para o serviço (protegidas pela conta dele)."
        );
        println!(
            "Só o serviço grava nesses repositórios. Seus comandos vão para ele; `--local` usa o catálogo antigo, que ficou intacto."
        );
        println!("{BITLOCKER_ADVICE}");
    }
    Ok(ExitCode::SUCCESS)
}

/// R139: depois da adoção as chaves ficam com o DPAPI da conta do serviço,
/// que depende só de segredos da máquina. O estado do BitLocker não é
/// conferido (exigiria WMI); a recomendação vale sempre.
pub(crate) const BITLOCKER_ADVICE: &str = "RECOMENDADO: ligue o BitLocker no disco do Windows. As chaves lembradas e as senhas dos destinos agora ficam protegidas só por este computador: sem BitLocker, quem levar o disco consegue abrir os backups sem a senha.";

/// Dentro do serviço: importa o que a adoção deixou em `pasta`.
fn receive(json: bool, dirs: &AppDirs, pasta: &Path) -> CmdResult {
    let Some(ctx) = crate::agent_mode::ctx() else {
        return Err(("agent.internal", "comando interno do serviço".into()));
    };
    // Só a pasta de transferência dentro dos dados do serviço.
    let base = std::fs::canonicalize(&ctx.base).map_err(|e| ("agent.adopt", e.to_string()))?;
    let dir = std::fs::canonicalize(pasta).map_err(|e| ("agent.adopt", e.to_string()))?;
    let ok_name = dir
        .file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with("adocao-"));
    if dir.parent() != Some(base.as_path()) || !ok_name {
        return Err(("agent.adopt", "pasta de transferência inválida".into()));
    }
    let k_hex = ctx
        .ask("Chave de transporte da adoção: ", true)
        .map_err(|e| ("agent.adopt", e.to_string()))?;
    let k = unhex(k_hex.trim())
        .and_then(|b| panda_repository::SecretKey::from_bytes(&b))
        .ok_or(("agent.adopt", "chave de transporte inválida".to_owned()))?;
    let (cat_key, pkg_key) = transport_keys(&k)?;
    // Pacote conferido antes de tocar em qualquer coisa.
    let sealed = panda_fs_windows::atomic::read_limited(&dir.join(PACKAGE_FILE), PACKAGE_MAX)
        .map_err(|e| ("agent.adopt", e.to_string()))?;
    let plain = panda_crypto::open(&pkg_key, PACKAGE_AAD, &sealed)
        .map_err(|_| ("agent.adopt", "pacote da adoção não confere".to_owned()))?;
    let pkg: Package =
        serde_json::from_slice(&plain).map_err(|e| ("agent.adopt", e.to_string()))?;
    if pkg.versao != 1 {
        return Err((
            "agent.adopt",
            format!("versão do pacote {} desconhecida", pkg.versao),
        ));
    }
    let mut keys = Vec::new();
    for (id, h) in &pkg.repos {
        let b = unhex(h).filter(|b| b.len() == panda_keystore::KEY_LEN);
        match b {
            Some(b) if valid_id(id) => {
                let mut arr = Zeroizing::new([0u8; panda_keystore::KEY_LEN]);
                arr.copy_from_slice(&b);
                keys.push((id.clone(), arr));
            }
            _ => return Err(("agent.adopt", format!("chave do repositório {id} inválida"))),
        }
    }
    if pkg.destinos.iter().any(|(id, _)| !valid_id(id)) {
        return Err(("agent.adopt", "identificador de destino inválido".into()));
    }
    let paths = CatalogPaths::in_dir(&dirs.catalog);
    panda_catalog::import_rekeyed(&dir.join(CATALOG_FILE), &cat_key, &paths)
        .map_err(crate::cat_err)?;
    let stored = (|| -> Result<(), Err> {
        for (id, key) in &keys {
            panda_keystore::remember_repo_key(&crate::secrets::remembered_path(id), id, key)
                .map_err(|e| ("agent.adopt", format!("chave {id}: {e}")))?;
        }
        for (id, s) in &pkg.destinos {
            crate::secrets::remember_destination_secret(id, s)?;
        }
        let (cat, _) =
            Catalog::open_or_create(&paths, crate::APP_VERSION).map_err(crate::cat_err)?;
        let report = cat.verify().map_err(crate::cat_err)?;
        if !report.is_ok() {
            return Err((
                "agent.adopt",
                "o catálogo importado não passou na verificação".into(),
            ));
        }
        let detail = format!("{} chave(s), {} segredo(s)", keys.len(), pkg.destinos.len());
        cat.record_audit("agent.adopted", true, Some(&detail))
            .map_err(crate::cat_err)?;
        Ok(())
    })();
    if let Err(e) = stored {
        // Afasta o catálogo importado (não apaga) para uma nova tentativa.
        let tag = format!("adocao-incompleta-{}", stamp());
        for f in [&paths.db, &paths.key] {
            let aside = f.with_extension(format!(
                "{}.{tag}",
                f.extension().and_then(|x| x.to_str()).unwrap_or("")
            ));
            let _ = panda_fs_windows::atomic::rename_no_replace(f, &aside);
        }
        return Err(e);
    }
    if json {
        print_json(
            &serde_json::json!({ "imported": true, "rememberedKeys": keys.len(), "destinationSecrets": pkg.destinos.len() }),
        );
    } else {
        println!(
            "Catálogo importado pelo serviço; {} chave(s) e {} senha(s) de destino guardadas.",
            keys.len(),
            pkg.destinos.len()
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn give_back(json: bool, dirs: &AppDirs, name: &str) -> CmdResult {
    needs_admin()?;
    let base = panda_agent::service_base(name).map_err(|e| ("agent.paths", e.to_string()))?;
    let Some(state) = State::load(&base).map_err(|m| ("agent.state", m))? else {
        return Err((
            "agent.not_adopted",
            "o serviço não guarda repositórios".into(),
        ));
    };
    let user =
        panda_fs_windows::acl::current_user_sid().map_err(|e| ("agent.identity", e.to_string()))?;
    if state.dono != user {
        return Err((
            "agent.not_owner",
            format!("só o dono ({}) devolve; você é {user}", state.dono),
        ));
    }
    enable_admin_privileges()?;
    let owner = Sid::parse(&user).map_err(|e| ("agent.identity", e.to_string()))?;
    let mut failed = Vec::new();
    for p in &state.repositorios {
        match panda_fs_windows::svc::reset_tree_security(p, &user_repo_sddl(&user), Some(&owner)) {
            Ok(r) => warn_tree(p, &r),
            Err(e) => failed.push(format!("{}: {e}", p.display())),
        }
    }
    if !failed.is_empty() {
        return Err((
            "agent.give_back_acl",
            format!(
                "permissões não puderam ser devolvidas (rode de novo; o serviço continua com a adoção): {}",
                failed.join("; ")
            ),
        ));
    }
    let aside = base.join(format!("estado-devolvido-{}.json", stamp()));
    panda_fs_windows::atomic::rename_no_replace(&State::path(&base), &aside)
        .map_err(|e| ("agent.state", e.to_string()))?;
    match std::fs::remove_file(UserMarker::path(&dirs.root)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(("agent.marker", e.to_string())),
    }
    let _ = request(name, &["agente", "recarregar"], &mut |_, _| {
        Err("sem perguntas".into())
    });
    if json {
        print_json(&serde_json::json!({ "returned": state.repositorios }));
    } else {
        println!("Repositórios devolvidos (só você, SYSTEM e Administradores):");
        for p in &state.repositorios {
            println!("  {}", p.display());
        }
        println!(
            "O catálogo local não conhece os snapshots feitos pelo serviço: rode `catalog sync <repo>` em cada um."
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// Pasta de um repositório criado pelo serviço (Agente B, R99).
#[derive(Debug)]
pub(crate) struct ServiceRepoDir {
    pub path: PathBuf,
    /// A pasta foi criada agora (desfeita se a criação do repositório
    /// falhar e ela continuar vazia).
    created: bool,
}

/// `repo init` dentro do serviço: a pasta é criada **como o administrador**
/// que pediu e já fica só do serviço (SYSTEM, Administradores e a conta do
/// serviço; dono Administradores), como um repositório adotado. Pasta de
/// rede é recusada (o serviço não autentica na rede).
pub(crate) fn service_repo_prepare(repo: &Path) -> Result<ServiceRepoDir, Err> {
    let ctx = crate::agent_mode::ctx()
        .ok_or(("agent.not_allowed", "só dentro do serviço".to_string()))?;
    if State::load(&ctx.base)
        .map_err(|m| ("agent.state", m))?
        .is_none()
    {
        return Err((
            "agent.not_adopted",
            "o serviço ainda não recebeu repositórios (`agente adotar`); crie este com --local e adote".into(),
        ));
    }
    let path = std::path::absolute(repo).map_err(|e| ("cli.args", e.to_string()))?;
    if panda_fs_windows::medium::is_network(&path) {
        return Err((
            "agent.network_folder",
            "repositório em pasta de rede não pode ser criado pelo serviço".into(),
        ));
    }
    let sddl = service_repo_sddl(&ctx.service)?;
    let admins = Sid::administrators().map_err(|e| ("agent.identity", e.to_string()))?;
    let created = panda_fs_windows::token::as_client_io(|| match std::fs::create_dir(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    })
    .map_err(|e| ("repo.create_dir", format!("{}: {e}", path.display())))?;
    if !created {
        // Já existe: só serve vazia (a criação confere de novo).
        let empty = panda_fs_windows::token::as_client_io(|| {
            Ok(std::fs::read_dir(&path)?.next().is_none())
        })
        .map_err(|e| ("repo.create_dir", format!("{}: {e}", path.display())))?;
        if !empty {
            return Err((
                "repo.not_empty",
                format!("{}: a pasta precisa estar vazia", path.display()),
            ));
        }
    }
    let protect = panda_fs_windows::token::as_client(
        |source| panda_fs_windows::FsError::Io {
            op: "agir como o administrador",
            source,
        },
        || panda_fs_windows::svc::reset_tree_security(&path, &sddl, Some(&admins)),
    );
    if let Err(e) = protect {
        if created {
            let _ = panda_fs_windows::token::as_client_io(|| std::fs::remove_dir(&path));
        }
        return Err((
            "agent.adopt_acl",
            format!(
                "{}: permissões não puderam ser aplicadas ({e}); nada foi criado",
                path.display()
            ),
        ));
    }
    Ok(ServiceRepoDir { path, created })
}

/// Depois de `repo init` dentro do serviço: com sucesso, devolve o acesso
/// dos Administradores (a criação deixa só o serviço e o SYSTEM) e põe o
/// repositório na lista da adoção (a devolução o entrega ao dono); com
/// falha, apaga a pasta criada agora se ela continuar vazia.
pub(crate) fn service_repo_finish(json: bool, d: &ServiceRepoDir, ok: bool) -> Result<(), Err> {
    let ctx = crate::agent_mode::ctx()
        .ok_or(("agent.not_allowed", "só dentro do serviço".to_string()))?;
    if !ok {
        if d.created {
            // Só apaga se vazia (remove_dir recusa pasta com conteúdo).
            let _ = std::fs::remove_dir(&d.path);
        }
        return Ok(());
    }
    let sddl = service_repo_sddl(&ctx.service)?;
    if let Err(e) = panda_fs_windows::svc::reset_tree_security(&d.path, &sddl, None) {
        // O repositório existe e funciona (o serviço tem acesso); só os
        // Administradores ficaram sem acesso direto.
        println!(
            "ATENÇÃO: o acesso dos Administradores à pasta não foi aplicado ({e}); o serviço continua com acesso."
        );
    }
    let mut state = State::load(&ctx.base)
        .map_err(|m| ("agent.state", m))?
        .ok_or(("agent.not_adopted", "estado do serviço sumiu".to_string()))?;
    if !state.repositorios.iter().any(|p| p == &d.path) {
        state.repositorios.push(d.path.clone());
        state.save(&ctx.base).map_err(|m| ("agent.state", m))?;
    }
    if !json {
        println!(
            "Repositório entregue ao serviço (só ele grava; `agente devolver` o entrega a você)."
        );
    }
    Ok(())
}

fn service_repo_sddl(service: &str) -> Result<String, Err> {
    let sid =
        panda_fs_windows::svc::lookup_account(&panda_fs_windows::svc::virtual_account(service))
            .map_err(|e| ("agent.identity", e.to_string()))?;
    Ok(panda_fs_windows::svc::service_data_sddl(&sid))
}

/// Pasta do sistema (ou dentro dela), raiz de disco, a pasta dos perfis ou
/// a raiz de um perfil: a adoção nunca troca as permissões delas.
fn is_system_folder(
    p: &std::path::Path,
    system: &[PathBuf],
    profiles: Option<&std::path::Path>,
) -> bool {
    let norm = |x: &std::path::Path| {
        let s = x.to_string_lossy().replace('/', "\\").to_lowercase();
        format!("{}\\", s.trim_end_matches('\\'))
    };
    let path = norm(p);
    if p.parent().is_none_or(|q| q.as_os_str().is_empty()) {
        return true;
    }
    if system.iter().any(|s| path.starts_with(&norm(s))) {
        return true;
    }
    // `C:\Users`: só ela e a raiz de cada perfil; pastas dentro de um
    // perfil (Documentos, etc.) são do usuário.
    profiles.is_some_and(|u| {
        let u = norm(u);
        path.starts_with(&u) && !path[u.len()..].trim_end_matches('\\').contains('\\')
    })
}

#[cfg(test)]
mod system_folder_tests {
    use super::is_system_folder;
    use std::path::{Path, PathBuf};

    #[test]
    fn system_folders_and_roots_are_refused_but_user_folders_are_not() {
        let sys: Vec<PathBuf> = [
            r"C:\Windows",
            r"C:\Program Files",
            r"C:\Program Files (x86)",
            r"C:\ProgramData",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        for refused in [
            r"C:\",
            r"D:\",
            r"C:\Windows",
            r"c:\windows\System32",
            r"C:\Program Files\PandaBackup",
            r"C:\PROGRAMDATA\PandaBackup\x",
            r"C:\Users",
            r"C:\Users\Outra",
            r"C:\Users\Outra\",
        ] {
            assert!(
                is_system_folder(Path::new(refused), &sys, Some(Path::new(r"C:\Users"))),
                "{refused}"
            );
        }
        for ok in [
            r"C:\Users\Ana\Documents\Backup",
            r"D:\Backups\repo",
            r"C:\WindowsBackup",
            r"E:\PANDA",
        ] {
            assert!(
                !is_system_folder(Path::new(ok), &sys, Some(Path::new(r"C:\Users"))),
                "{ok}"
            );
        }
    }
}
