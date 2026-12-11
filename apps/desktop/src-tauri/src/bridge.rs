//! Ponte da interface com o motor (Fases 12a e 12b): roda o `pandabackup-cli` que
//! está **na mesma pasta** deste executável, com `--json`, e devolve o JSON.
//!
//! Por quê: a CLI é o único caminho que funciona igual antes e depois da
//! adoção pelo serviço (ela encaminha ao serviço pelo pipe, ADR-025), e
//! cada comando dela já é testado. Regras:
//! - lista fechada de pedidos ([`CliRequest`]); cada um vira argumentos
//!   fixos aqui, sem shell e sem texto livre vindo da tela;
//! - caminhos precisam ser absolutos; identificadores, só hexadecimal e
//!   hífen; nenhum valor pode começar com `-` (viraria opção);
//! - senhas só pela entrada padrão (`--senha-stdin`), zeradas depois de
//!   escritas; nunca em argumentos nem em logs;
//! - o executável é procurado só ao lado do app (nunca no PATH).

use serde::Deserialize;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use ts_rs::TS;
use zeroize::Zeroizing;

/// Nome do executável da CLI (o mesmo que o serviço instala).
pub const CLI_EXE: &str = "pandabackup-cli.exe";

/// O que a interface pode pedir. Nada fora desta lista roda. Sem `Debug`
/// automático: vários pedidos levam senha ([`CliRequest::name`] para logs).
#[derive(Deserialize, TS)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum CliRequest {
    CatalogStatus,
    CatalogInit,
    ServiceStatus,
    Summary,
    RepoList,
    RepoInit {
        path: String,
        password: String,
        remember: bool,
    },
    /// Repositório que já existe (computador novo): `secret` é a senha
    /// ou, com `recovery`, a chave de recuperação.
    RepoOpen {
        path: String,
        secret: String,
        recovery: bool,
        remember: bool,
    },
    RepoStats {
        repo: String,
        password: Option<String>,
    },
    SnapshotList {
        repo: String,
    },
    SnapshotCreate {
        repo: String,
        dir: String,
        password: Option<String>,
    },
    MonitorStatus,
    MonitorAdd {
        repo: String,
        dir: String,
    },
    MonitorPause {
        folder: String,
    },
    MonitorResume {
        folder: String,
        password: Option<String>,
    },
    MonitorRemove {
        folder: String,
    },
    SecurityStatus,
    DestList,
    DestAddFolder {
        repo: String,
        path: String,
    },
    DestAddSftp {
        repo: String,
        target: String,
        fingerprint: String,
        key_file: Option<String>,
        secret: Option<String>,
    },
    DestAddS3 {
        repo: String,
        url: String,
        region: String,
        access_key: String,
        addressing: Option<String>,
        immutable_days: Option<u32>,
        secret: String,
    },
    /// Computador novo: baixa sem cadastro a cópia de um servidor SFTP
    /// (R135). Depois, `repoOpen` na pasta baixada.
    CopyRecoverSftp {
        to: String,
        target: String,
        fingerprint: String,
        key_file: Option<String>,
        secret: Option<String>,
    },
    /// Como [`CliRequest::CopyRecoverSftp`], de um bucket S3; `at` =
    /// como a cópia era nesta data ("AAAA-MM-DD HH:MM").
    CopyRecoverS3 {
        to: String,
        url: String,
        region: String,
        access_key: String,
        addressing: Option<String>,
        at: Option<String>,
        secret: String,
    },
    DestSend {
        id: String,
    },
    DestVerify {
        id: String,
        full: bool,
        password: Option<String>,
        /// Conferência completa de cópia num servidor (SFTP, S3): pasta
        /// local vazia onde ela é baixada antes de abrir.
        download_to: Option<String>,
    },
    DestRemove {
        id: String,
    },
    // Fase 12b: linha do tempo, explorador e restauração.
    HistoryTimeline {
        repo: String,
        folder: String,
    },
    HistoryVersions {
        repo: String,
        file: String,
    },
    HistoryDeleted {
        repo: String,
    },
    SnapshotExplore {
        repo: String,
        snapshot: String,
        /// Pasta dentro do snapshot, por partes (vazio = a raiz).
        folder: Vec<String>,
        password: Option<String>,
    },
    Restore {
        repo: String,
        snapshot: String,
        /// Pasta nova (não pode existir).
        to: String,
        /// Só este arquivo ou pasta do snapshot, por partes.
        path: Option<Vec<String>>,
        /// Restaurar da cópia (destino) em vez do repositório original.
        copy: Option<String>,
        /// Cópia SFTP: pasta local onde baixar antes de restaurar.
        download_to: Option<String>,
        /// Aplicar também as permissões gravadas (`--permissoes`, ADR-032).
        /// Ausente = não aplicar.
        #[serde(default)]
        permissions: bool,
        password: Option<String>,
    },
    RestoreVersion {
        repo: String,
        file: String,
        version: u32,
        to: String,
        password: Option<String>,
    },
    // --- Fase 12c1: configurações e ações de administrador ---
    /// Agendas do repositório e como foi a última execução.
    ScheduleShow {
        repo: String,
    },
    /// Liga uma tarefa com um intervalo (ex.: `6h`, `7d`, `30m`).
    ScheduleSet {
        repo: String,
        task: TaskArg,
        every: String,
    },
    ScheduleOff {
        repo: String,
        task: TaskArg,
    },
    ScheduleRunNow {
        repo: String,
        task: TaskArg,
        password: Option<String>,
    },
    RetentionShow {
        repo: String,
    },
    RetentionSet {
        repo: String,
        rules: RetentionRules,
    },
    RetentionPreview {
        repo: String,
        password: Option<String>,
    },
    RetentionApply {
        repo: String,
        password: Option<String>,
    },
    /// Tira a marca de remoção de um backup (ele fica).
    SnapshotUnmark {
        repo: String,
        snapshot: String,
        password: Option<String>,
    },
    /// O que a coleta apagaria agora (nada é apagado).
    GcPreview {
        repo: String,
        password: Option<String>,
    },
    /// Coleta: só o que já passou do período de segurança.
    GcRun {
        repo: String,
        password: Option<String>,
    },
    /// Formato 4: refaz o índice do repositório lendo cada pacote (a
    /// coleta fica bloqueada enquanto um arquivo do índice não confere).
    RepoIndexRebuild {
        repo: String,
        password: Option<String>,
    },
    PasswordChange {
        repo: String,
        current: String,
        new: String,
    },
    /// Esqueceu a senha: chave de recuperação e senha nova.
    PasswordReset {
        repo: String,
        recovery_key: String,
        new: String,
    },
    PasswordRemember {
        repo: String,
        password: Option<String>,
    },
    PasswordForget {
        repo: String,
    },
    AgentInstall,
    AgentUninstall,
    AgentAdopt,
    AgentReturn,
    VssState,
    VssSet {
        on: bool,
    },
    // --- Fase 12c2: segurança e atividade ---
    /// Alertas (abertos e já resolvidos), pausas e congelamentos.
    SecurityStatusAll,
    /// Decide um alerta: `attack` = ataque confirmado; senão, "fui eu".
    SecurityResolve {
        alert: String,
        attack: bool,
        password: Option<String>,
    },
    SecurityFreeze {
        repo: String,
    },
    SecurityUnfreeze {
        repo: String,
        password: Option<String>,
    },
    /// Sensibilidade e exceções da detecção de uma pasta (só lê).
    SecurityConfigShow {
        folder: String,
    },
    SecurityConfigSet {
        folder: String,
        sensitivity: Option<SensitivityArg>,
        add_extensions: Vec<String>,
        add_subfolders: Vec<String>,
        remove_extensions: Vec<String>,
        remove_subfolders: Vec<String>,
    },
    /// Últimos eventos da auditoria (o mais novo primeiro).
    AuditList {
        limit: u32,
    },
    /// Exporta para um arquivo novo; sem `with_paths`, caminhos e endereços
    /// saem trocados por marcadores.
    AuditExport {
        file: String,
        with_paths: bool,
    },
}

/// Sensibilidade da detecção.
#[derive(Deserialize, TS, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SensitivityArg {
    Low,
    Medium,
    High,
}

impl SensitivityArg {
    const fn cli(self) -> &'static str {
        match self {
            Self::Low => "baixa",
            Self::Medium => "media",
            Self::High => "alta",
        }
    }
}

/// Exceções da detecção por pedido, no máximo.
const MAX_EXCEPTIONS: usize = 50;

/// Extensão sem o ponto: letras, números, `-`, `_` e `.` no meio (`tar.gz`).
fn extension(v: &str) -> Result<String, BridgeError> {
    let e = v.trim().trim_start_matches('.').to_lowercase();
    let ok = !e.is_empty()
        && e.chars().count() <= 32
        && !e.starts_with('-')
        && !e.ends_with('.')
        && e.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !ok {
        return Err(bad(format!("extensão inválida: {v}")));
    }
    Ok(e)
}

/// Subpasta relativa à pasta monitorada (nunca absoluta, nunca `..`).
fn subfolder(v: &str) -> Result<String, BridgeError> {
    let t = v.trim().replace('/', "\\");
    // Só a barra do fim sai: `\\servidor` ou `\\pasta` seriam caminhos fora.
    let t = t.trim_end_matches('\\');
    let ok = !t.is_empty()
        && !t.starts_with('\\')
        && t.chars().count() <= 260
        && !t.starts_with('-')
        && !t.contains(':')
        && !t.chars().any(char::is_control)
        && t.split('\\').all(|p| {
            !p.is_empty() && p != "." && p != ".." && !p.contains(['<', '>', '"', '|', '?', '*'])
        });
    if !ok {
        return Err(bad(format!(
            "subpasta inválida: {v} (use o caminho dentro da pasta monitorada, ex.: Cache\\Temp)"
        )));
    }
    Ok(t.to_owned())
}

/// Tarefas automáticas (os mesmos nomes do JSON de `agenda mostrar`).
#[derive(Deserialize, TS, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum TaskArg {
    Send,
    CopyCheck,
    CopyCheckFull,
    RepoCheck,
    Retention,
}

impl TaskArg {
    const fn cli(self) -> &'static str {
        match self {
            Self::Send => "envio",
            Self::CopyCheck => "conferencia",
            Self::CopyCheckFull => "conferencia-completa",
            Self::RepoCheck => "verificacao",
            Self::Retention => "retencao",
        }
    }
}

/// Regras de retenção (as mesmas da CLI; ausente = regra não usada).
#[derive(Deserialize, TS, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct RetentionRules {
    pub keep_last: Option<u32>,
    pub keep_daily: Option<u32>,
    pub keep_weekly: Option<u32>,
    pub keep_monthly: Option<u32>,
    pub keep_yearly: Option<u32>,
    pub keep_within_days: Option<u32>,
    pub safety_days: Option<u32>,
}

impl CliRequest {
    /// Nome da operação (o mesmo `op` da interface), sem os campos.
    pub fn name(&self) -> &'static str {
        use CliRequest as R;
        match self {
            R::CatalogStatus => "catalogStatus",
            R::CatalogInit => "catalogInit",
            R::ServiceStatus => "serviceStatus",
            R::Summary => "summary",
            R::RepoList => "repoList",
            R::RepoInit { .. } => "repoInit",
            R::RepoOpen { .. } => "repoOpen",
            R::RepoStats { .. } => "repoStats",
            R::SnapshotList { .. } => "snapshotList",
            R::SnapshotCreate { .. } => "snapshotCreate",
            R::MonitorStatus => "monitorStatus",
            R::MonitorAdd { .. } => "monitorAdd",
            R::MonitorPause { .. } => "monitorPause",
            R::MonitorResume { .. } => "monitorResume",
            R::MonitorRemove { .. } => "monitorRemove",
            R::SecurityStatus => "securityStatus",
            R::DestList => "destList",
            R::DestAddFolder { .. } => "destAddFolder",
            R::DestAddSftp { .. } => "destAddSftp",
            R::DestAddS3 { .. } => "destAddS3",
            R::CopyRecoverSftp { .. } => "copyRecoverSftp",
            R::CopyRecoverS3 { .. } => "copyRecoverS3",
            R::DestSend { .. } => "destSend",
            R::DestVerify { .. } => "destVerify",
            R::DestRemove { .. } => "destRemove",
            R::HistoryTimeline { .. } => "historyTimeline",
            R::HistoryVersions { .. } => "historyVersions",
            R::HistoryDeleted { .. } => "historyDeleted",
            R::SnapshotExplore { .. } => "snapshotExplore",
            R::Restore { .. } => "restore",
            R::RestoreVersion { .. } => "restoreVersion",
            R::ScheduleShow { .. } => "scheduleShow",
            R::ScheduleSet { .. } => "scheduleSet",
            R::ScheduleOff { .. } => "scheduleOff",
            R::ScheduleRunNow { .. } => "scheduleRunNow",
            R::RetentionShow { .. } => "retentionShow",
            R::RetentionSet { .. } => "retentionSet",
            R::RetentionPreview { .. } => "retentionPreview",
            R::RetentionApply { .. } => "retentionApply",
            R::SnapshotUnmark { .. } => "snapshotUnmark",
            R::GcPreview { .. } => "gcPreview",
            R::GcRun { .. } => "gcRun",
            R::RepoIndexRebuild { .. } => "repoIndexRebuild",
            R::PasswordChange { .. } => "passwordChange",
            R::PasswordReset { .. } => "passwordReset",
            R::PasswordRemember { .. } => "passwordRemember",
            R::PasswordForget { .. } => "passwordForget",
            R::AgentInstall => "agentInstall",
            R::AgentUninstall => "agentUninstall",
            R::AgentAdopt => "agentAdopt",
            R::AgentReturn => "agentReturn",
            R::VssState => "vssState",
            R::VssSet { .. } => "vssSet",
            R::SecurityStatusAll => "securityStatusAll",
            R::SecurityResolve { .. } => "securityResolve",
            R::SecurityFreeze { .. } => "securityFreeze",
            R::SecurityUnfreeze { .. } => "securityUnfreeze",
            R::SecurityConfigShow { .. } => "securityConfigShow",
            R::SecurityConfigSet { .. } => "securityConfigSet",
            R::AuditList { .. } => "auditList",
            R::AuditExport { .. } => "auditExport",
        }
    }

    /// Pedidos que podem rodar como administrador (UAC), lista fechada:
    /// os que a CLI ou o serviço podem recusar com `agent.needs_admin`.
    /// Nenhum outro é elevado, nem a pedido da tela.
    pub const fn may_elevate(&self) -> bool {
        use CliRequest as R;
        matches!(
            self,
            R::ScheduleSet { .. }
                | R::ScheduleOff { .. }
                | R::ScheduleRunNow { .. }
                | R::RetentionSet { .. }
                | R::RetentionApply { .. }
                | R::GcRun { .. }
                | R::RepoIndexRebuild { .. }
                | R::PasswordChange { .. }
                | R::PasswordReset { .. }
                | R::PasswordForget { .. }
                | R::AgentInstall
                | R::AgentUninstall
                | R::AgentAdopt
                | R::AgentReturn
                | R::VssSet { .. }
                | R::MonitorPause { .. }
                | R::MonitorResume { .. }
                | R::MonitorRemove { .. }
                | R::DestRemove { .. }
                | R::SecurityResolve { .. }
                | R::SecurityUnfreeze { .. }
                | R::SecurityConfigSet { .. }
        )
    }
}

impl std::fmt::Debug for CliRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CliRequest({})", self.name())
    }
}

/// Erro com código estável e mensagem em português (sem segredos).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeError {
    pub code: String,
    pub message: String,
}

fn bad(message: impl Into<String>) -> BridgeError {
    BridgeError {
        code: "ui.bad_request".into(),
        message: message.into(),
    }
}

/// Resultado de um comando: o JSON da saída e se ele terminou com
/// "problemas encontrados" (código 2: verificação, conferência).
#[derive(Debug, Clone, PartialEq)]
pub struct CliOutput {
    pub data: Value,
    pub problems: bool,
}

fn no_dash(v: &str, what: &str) -> Result<(), BridgeError> {
    if v.is_empty() || v.starts_with('-') || v.chars().any(char::is_control) {
        return Err(bad(format!("{what} inválido")));
    }
    Ok(())
}

fn abs_path(v: &str, what: &str) -> Result<String, BridgeError> {
    no_dash(v, what)?;
    if !Path::new(v).is_absolute() {
        return Err(bad(format!(
            "{what}: use o caminho completo (ex.: C:\\Pasta)"
        )));
    }
    Ok(v.to_owned())
}

fn ident(v: &str) -> Result<String, BridgeError> {
    if v.is_empty()
        || v.len() > 64
        || !v.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        || v.starts_with('-')
    {
        return Err(bad("identificador inválido"));
    }
    Ok(v.to_owned())
}

/// Caminho dentro de um snapshot, por partes: cada parte é um nome (sem
/// barras, sem `.`/`..`, sem controle); volta unido por barra invertida.
fn inner_path(parts: &[String]) -> Result<String, BridgeError> {
    for part in parts {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.contains(['\\', '/'])
            || part.chars().any(char::is_control)
        {
            return Err(bad("caminho dentro do backup inválido"));
        }
    }
    Ok(parts.join("\\"))
}

fn secret_line(s: &str) -> Result<(), BridgeError> {
    if s.contains(['\n', '\r']) {
        return Err(bad("a senha não pode ter quebra de linha"));
    }
    Ok(())
}

/// Argumentos (sem `--json`), entrada padrão e se mostra progresso.
pub struct Plan {
    pub args: Vec<String>,
    pub stdin: Zeroizing<String>,
    pub progress: bool,
    /// A saída é uma linha JSON por item (`agenda executar-agora`): volta
    /// como lista.
    pub json_lines: bool,
}

fn plan(args: &[&str], progress: bool) -> Plan {
    Plan {
        args: args.iter().map(|s| (*s).to_owned()).collect(),
        stdin: Zeroizing::new(String::new()),
        progress,
        json_lines: false,
    }
}

fn opt(p: Option<&Zeroizing<String>>) -> Vec<&str> {
    p.map(|s| s.as_str()).into_iter().collect()
}

/// Intervalo da agenda: número e unidade (`m`, `h`, `d`), como a CLI lê.
fn every(v: &str) -> Result<String, BridgeError> {
    let ok = v.len() >= 2
        && v.len() <= 7
        && v.ends_with(['m', 'h', 'd'])
        && v[..v.len() - 1].chars().all(|c| c.is_ascii_digit())
        && !v.starts_with('0');
    if !ok {
        return Err(bad("intervalo inválido (ex.: 30m, 6h, 7d)"));
    }
    Ok(v.to_owned())
}

/// Senhas opcionais: sem ela, a CLI usa a chave lembrada; se precisar e não
/// tiver, responde com o erro de senha e a tela pede.
/// Servidor SFTP: endereço, impressão digital conferida e chave SSH.
fn sftp_args(
    target: String,
    fingerprint: String,
    key_file: Option<String>,
) -> Result<Vec<String>, BridgeError> {
    no_dash(&target, "endereço SFTP")?;
    if !fingerprint.starts_with("SHA256:") {
        return Err(bad("impressão digital: use o formato SHA256:..."));
    }
    no_dash(&fingerprint, "impressão digital")?;
    let mut a = vec!["--sftp".into(), target, "--impressao".into(), fingerprint];
    if let Some(k) = key_file {
        a.push("--chave".into());
        a.push(abs_path(&k, "arquivo da chave SSH")?);
    }
    Ok(a)
}

/// Bucket S3: endereço, região, chave de acesso e endereçamento.
fn s3_args(
    url: String,
    region: String,
    access_key: String,
    addressing: Option<String>,
) -> Result<Vec<String>, BridgeError> {
    if !url.starts_with("https://") && !url.starts_with("http://127.0.0.1") {
        return Err(bad("endereço do bucket: use https://"));
    }
    no_dash(&region, "região")?;
    no_dash(&access_key, "chave de acesso")?;
    let mut a = vec![
        "--s3".into(),
        url,
        "--regiao".into(),
        region,
        "--chave-acesso".into(),
        access_key,
    ];
    if let Some(e) = addressing {
        if e != "caminho" && e != "subdominio" {
            return Err(bad("endereçamento: caminho ou subdominio"));
        }
        a.push("--enderecamento".into());
        a.push(e);
    }
    Ok(a)
}

fn with_secrets(mut p: Plan, secrets: &[&str]) -> Result<Plan, BridgeError> {
    for s in secrets {
        secret_line(s)?;
        p.stdin.push_str(s);
        p.stdin.push('\n');
    }
    Ok(p)
}

impl CliRequest {
    /// Converte o pedido em argumentos fixos (e confere cada valor).
    pub fn plan(self) -> Result<Plan, BridgeError> {
        use CliRequest as R;
        // Sempre `--senha-stdin`: sem senha fornecida, a CLI não fica
        // esperando um console que não existe; falha com o código de senha.
        Ok(match self {
            R::CatalogStatus => plan(&["catalog", "status"], false),
            R::CatalogInit => plan(&["catalog", "init"], false),
            R::ServiceStatus => plan(&["agente", "status"], false),
            R::Summary => plan(&["agente", "resumo"], false),
            R::RepoList => plan(&["repo", "list"], false),
            R::RepoInit {
                path,
                password,
                remember,
            } => {
                let password = Zeroizing::new(password);
                let path = abs_path(&path, "pasta do repositório")?;
                let mut a = vec!["--senha-stdin", "repo", "init"];
                if remember {
                    a.push("--lembrar");
                }
                a.push(&path);
                with_secrets(plan(&a, false), &[&password, &password])?
            }
            R::RepoOpen {
                path,
                secret,
                recovery,
                remember,
            } => {
                let secret = Zeroizing::new(secret);
                let path = abs_path(&path, "pasta do repositório")?;
                let mut a = vec!["--senha-stdin"];
                if recovery {
                    a.push("--chave-recuperacao");
                }
                a.extend(["repo", "abrir"]);
                if remember {
                    a.push("--lembrar");
                }
                a.push(&path);
                with_secrets(plan(&a, false), &[&secret])?
            }
            R::RepoStats { repo, password } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let p = plan(&["--senha-stdin", "repo", "estatisticas", &repo], false);
                with_secrets(p, &password.iter().map(|s| s.as_str()).collect::<Vec<_>>())?
            }
            R::SnapshotList { repo } => {
                let repo = abs_path(&repo, "repositório")?;
                // Só o catálogo: listar não pede senha.
                plan(&["snapshot", "list", "--catalogo", &repo], false)
            }
            R::SnapshotCreate {
                repo,
                dir,
                password,
            } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let dir = abs_path(&dir, "pasta")?;
                let p = plan(
                    &["--senha-stdin", "snapshot", "create", &repo, "--dir", &dir],
                    true,
                );
                with_secrets(p, &password.iter().map(|s| s.as_str()).collect::<Vec<_>>())?
            }
            R::MonitorStatus => plan(&["monitor", "status"], false),
            R::MonitorAdd { repo, dir } => {
                let repo = abs_path(&repo, "repositório")?;
                let dir = abs_path(&dir, "pasta")?;
                plan(&["monitor", "add", &repo, "--dir", &dir], false)
            }
            R::MonitorPause { folder } => {
                let f = ident(&folder)?;
                plan(&["monitor", "pausar", &f], false)
            }
            R::MonitorResume { folder, password } => {
                let password = password.map(Zeroizing::new);
                let f = ident(&folder)?;
                let p = plan(&["--senha-stdin", "monitor", "retomar", &f], false);
                with_secrets(p, &password.iter().map(|s| s.as_str()).collect::<Vec<_>>())?
            }
            R::MonitorRemove { folder } => {
                let f = ident(&folder)?;
                plan(&["monitor", "remove", &f], false)
            }
            R::SecurityStatus => plan(&["seguranca", "status"], false),
            R::DestList => plan(&["destino", "listar"], false),
            R::DestAddFolder { repo, path } => {
                let repo = abs_path(&repo, "repositório")?;
                let path = abs_path(&path, "pasta da cópia")?;
                plan(&["destino", "adicionar", &repo, "--pasta", &path], false)
            }
            R::DestAddSftp {
                repo,
                target,
                fingerprint,
                key_file,
                secret,
            } => {
                let secret = secret.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let mut a = vec![
                    "--senha-stdin".to_owned(),
                    "destino".into(),
                    "adicionar".into(),
                    repo,
                ];
                a.extend(sftp_args(target, fingerprint, key_file)?);
                let refs: Vec<&str> = a.iter().map(String::as_str).collect();
                with_secrets(
                    plan(&refs, false),
                    &secret.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                )?
            }
            R::DestAddS3 {
                repo,
                url,
                region,
                access_key,
                addressing,
                immutable_days,
                secret,
            } => {
                let secret = Zeroizing::new(secret);
                let repo = abs_path(&repo, "repositório")?;
                let mut a = vec![
                    "--senha-stdin".to_owned(),
                    "destino".into(),
                    "adicionar".into(),
                    repo,
                ];
                a.extend(s3_args(url, region, access_key, addressing)?);
                if let Some(d) = immutable_days {
                    a.push("--imutavel-dias".into());
                    a.push(d.to_string());
                }
                let refs: Vec<&str> = a.iter().map(String::as_str).collect();
                with_secrets(plan(&refs, false), &[&secret])?
            }
            R::CopyRecoverSftp {
                to,
                target,
                fingerprint,
                key_file,
                secret,
            } => {
                let secret = secret.map(Zeroizing::new);
                let to = abs_path(&to, "pasta do download")?;
                let mut a = vec![
                    "--senha-stdin".to_owned(),
                    "destino".into(),
                    "recuperar".into(),
                    to,
                ];
                a.extend(sftp_args(target, fingerprint, key_file)?);
                let refs: Vec<&str> = a.iter().map(String::as_str).collect();
                with_secrets(
                    plan(&refs, false),
                    &secret.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                )?
            }
            R::CopyRecoverS3 {
                to,
                url,
                region,
                access_key,
                addressing,
                at,
                secret,
            } => {
                let secret = Zeroizing::new(secret);
                let to = abs_path(&to, "pasta do download")?;
                let mut a = vec![
                    "--senha-stdin".to_owned(),
                    "destino".into(),
                    "recuperar".into(),
                    to,
                ];
                a.extend(s3_args(url, region, access_key, addressing)?);
                if let Some(t) = at {
                    let ok = t.len() == 16
                        && t.chars().enumerate().all(|(i, c)| match i {
                            4 | 7 => c == '-',
                            10 => c == ' ',
                            13 => c == ':',
                            _ => c.is_ascii_digit(),
                        });
                    if !ok {
                        return Err(bad("data da cópia: use AAAA-MM-DD HH:MM"));
                    }
                    a.push("--em".into());
                    a.push(t);
                }
                let refs: Vec<&str> = a.iter().map(String::as_str).collect();
                with_secrets(plan(&refs, false), &[&secret])?
            }
            R::DestSend { id } => {
                let id = ident(&id)?;
                plan(&["destino", "enviar", &id], true)
            }
            R::DestVerify {
                id,
                full,
                password,
                download_to,
            } => {
                let password = password.map(Zeroizing::new);
                let id = ident(&id)?;
                let download = download_to
                    .map(|d| abs_path(&d, "pasta para baixar a cópia"))
                    .transpose()?;
                let mut a = vec!["--senha-stdin", "destino", "verificar", &id];
                if full {
                    a.push("--completo");
                }
                if let Some(d) = &download {
                    a.extend(["--baixar-em", d]);
                }
                with_secrets(
                    plan(&a, true),
                    &password.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                )?
            }
            R::DestRemove { id } => {
                let id = ident(&id)?;
                plan(&["destino", "remover", &id], false)
            }
            // Histórico: só o índice do catálogo, sem senha.
            R::HistoryTimeline { repo, folder } => {
                let repo = abs_path(&repo, "repositório")?;
                let folder = abs_path(&folder, "pasta")?;
                plan(
                    &["history", "timeline", "--catalogo", &repo, &folder],
                    false,
                )
            }
            R::HistoryVersions { repo, file } => {
                let repo = abs_path(&repo, "repositório")?;
                let file = abs_path(&file, "arquivo")?;
                plan(&["history", "versions", "--catalogo", &repo, &file], false)
            }
            R::HistoryDeleted { repo } => {
                let repo = abs_path(&repo, "repositório")?;
                plan(&["history", "deleted", "--catalogo", &repo], false)
            }
            R::SnapshotExplore {
                repo,
                snapshot,
                folder,
                password,
            } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let snapshot = ident(&snapshot)?;
                let mut a = vec![
                    "--senha-stdin".to_owned(),
                    "snapshot".into(),
                    "explorar".into(),
                    repo,
                    snapshot,
                ];
                if !folder.is_empty() {
                    // `--pasta=` junto: o valor nunca vira opção.
                    a.push(format!("--pasta={}", inner_path(&folder)?));
                }
                let refs: Vec<&str> = a.iter().map(String::as_str).collect();
                with_secrets(
                    plan(&refs, false),
                    &password.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                )?
            }
            R::Restore {
                repo,
                snapshot,
                to,
                path,
                copy,
                download_to,
                permissions,
                password,
            } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let snapshot = ident(&snapshot)?;
                let to = abs_path(&to, "pasta de destino")?;
                let mut a = vec![
                    "--senha-stdin".to_owned(),
                    "restore".into(),
                    repo,
                    snapshot,
                    "--to".into(),
                    to,
                ];
                if let Some(parts) = path {
                    if parts.is_empty() {
                        return Err(bad("caminho dentro do backup vazio"));
                    }
                    a.push(format!("--path={}", inner_path(&parts)?));
                }
                if let Some(c) = copy {
                    a.push("--copia".into());
                    a.push(ident(&c)?);
                }
                if let Some(d) = download_to {
                    a.push("--baixar-em".into());
                    a.push(abs_path(&d, "pasta para baixar a cópia")?);
                }
                if permissions {
                    a.push("--permissoes".into());
                }
                let refs: Vec<&str> = a.iter().map(String::as_str).collect();
                with_secrets(
                    plan(&refs, true),
                    &password.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                )?
            }
            R::RestoreVersion {
                repo,
                file,
                version,
                to,
                password,
            } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let file = abs_path(&file, "arquivo")?;
                let to = abs_path(&to, "pasta de destino")?;
                if version == 0 {
                    return Err(bad("número da versão inválido"));
                }
                let v = version.to_string();
                let p = plan(
                    &[
                        "--senha-stdin",
                        "restore",
                        &repo,
                        "--file",
                        &file,
                        "--versao",
                        &v,
                        "--to",
                        &to,
                    ],
                    true,
                );
                with_secrets(p, &password.iter().map(|s| s.as_str()).collect::<Vec<_>>())?
            }
            R::ScheduleShow { repo } => {
                let repo = abs_path(&repo, "repositório")?;
                plan(&["agenda", "mostrar", "--repo", &repo], false)
            }
            R::ScheduleSet {
                repo,
                task,
                every: e,
            } => {
                let repo = abs_path(&repo, "repositório")?;
                let e = format!("--a-cada={}", every(&e)?);
                plan(&["agenda", "definir", &repo, task.cli(), &e], false)
            }
            R::ScheduleOff { repo, task } => {
                let repo = abs_path(&repo, "repositório")?;
                plan(&["agenda", "desligar", &repo, task.cli()], false)
            }
            R::ScheduleRunNow {
                repo,
                task,
                password,
            } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let mut p = plan(
                    &[
                        "--senha-stdin",
                        "agenda",
                        "executar-agora",
                        &repo,
                        task.cli(),
                    ],
                    true,
                );
                p.json_lines = true;
                with_secrets(p, &opt(password.as_ref()))?
            }
            R::RetentionShow { repo } => {
                let repo = abs_path(&repo, "repositório")?;
                plan(&["repo", "retencao", "mostrar", &repo], false)
            }
            R::RetentionSet { repo, rules } => {
                let repo = abs_path(&repo, "repositório")?;
                let mut a = vec!["repo".to_owned(), "retencao".into(), "definir".into(), repo];
                let mut any = false;
                for (flag, v) in [
                    ("--manter-ultimos", rules.keep_last),
                    ("--manter-diarios", rules.keep_daily),
                    ("--manter-semanais", rules.keep_weekly),
                    ("--manter-mensais", rules.keep_monthly),
                    ("--manter-anuais", rules.keep_yearly),
                    ("--manter-dias", rules.keep_within_days),
                ] {
                    if let Some(n) = v {
                        if n == 0 || n > 100_000 {
                            return Err(bad("quantidade da regra inválida"));
                        }
                        any = true;
                        a.push(format!("{flag}={n}"));
                    }
                }
                if !any {
                    return Err(bad("escolha ao menos uma regra do que manter"));
                }
                if let Some(d) = rules.safety_days {
                    // Como a CLI: pelo menos 1 dia para perceber um engano.
                    if !(1..=3650).contains(&d) {
                        return Err(bad("período de segurança inválido"));
                    }
                    a.push(format!("--periodo-seguranca={d}"));
                }
                Plan {
                    args: a,
                    stdin: Zeroizing::new(String::new()),
                    progress: false,
                    json_lines: false,
                }
            }
            R::RetentionPreview { repo, password } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let p = plan(
                    &["--senha-stdin", "repo", "retencao", "previa", &repo],
                    true,
                );
                with_secrets(p, &opt(password.as_ref()))?
            }
            R::RetentionApply { repo, password } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let p = plan(
                    &["--senha-stdin", "repo", "retencao", "aplicar", &repo],
                    true,
                );
                with_secrets(p, &opt(password.as_ref()))?
            }
            R::SnapshotUnmark {
                repo,
                snapshot,
                password,
            } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let id = ident(&snapshot)?;
                let p = plan(
                    &[
                        "--senha-stdin",
                        "repo",
                        "esquecer",
                        &repo,
                        &id,
                        "--desfazer",
                    ],
                    false,
                );
                with_secrets(p, &opt(password.as_ref()))?
            }
            R::GcPreview { repo, password } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let p = plan(&["--senha-stdin", "repo", "gc", "--simular", &repo], true);
                with_secrets(p, &opt(password.as_ref()))?
            }
            R::GcRun { repo, password } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let p = plan(&["--senha-stdin", "repo", "gc", &repo], true);
                with_secrets(p, &opt(password.as_ref()))?
            }
            R::RepoIndexRebuild { repo, password } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let p = plan(
                    &["--senha-stdin", "repo", "indice", &repo, "--refazer"],
                    true,
                );
                with_secrets(p, &opt(password.as_ref()))?
            }
            R::PasswordChange { repo, current, new } => {
                let (current, new) = (Zeroizing::new(current), Zeroizing::new(new));
                let repo = abs_path(&repo, "repositório")?;
                let p = plan(&["--senha-stdin", "repo", "senha", "trocar", &repo], false);
                with_secrets(p, &[&current, &new, &new])?
            }
            R::PasswordReset {
                repo,
                recovery_key,
                new,
            } => {
                let (rk, new) = (Zeroizing::new(recovery_key), Zeroizing::new(new));
                let repo = abs_path(&repo, "repositório")?;
                let p = plan(
                    &["--senha-stdin", "repo", "senha", "redefinir", &repo],
                    false,
                );
                with_secrets(p, &[&rk, &new, &new])?
            }
            R::PasswordRemember { repo, password } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let p = plan(&["--senha-stdin", "repo", "senha", "lembrar", &repo], false);
                with_secrets(p, &opt(password.as_ref()))?
            }
            R::PasswordForget { repo } => {
                let repo = abs_path(&repo, "repositório")?;
                plan(&["repo", "senha", "esquecer", &repo], false)
            }
            R::AgentInstall => plan(&["agente", "instalar"], false),
            R::AgentUninstall => plan(&["agente", "desinstalar"], false),
            R::AgentAdopt => plan(&["agente", "adotar"], false),
            R::AgentReturn => plan(&["agente", "devolver"], false),
            R::VssState => plan(&["agente", "vss", "estado"], false),
            R::VssSet { on } => plan(
                &["agente", "vss", if on { "ligar" } else { "desligar" }],
                false,
            ),
            R::SecurityStatusAll => plan(&["seguranca", "status", "--todos"], false),
            R::SecurityResolve {
                alert,
                attack,
                password,
            } => {
                let password = password.map(Zeroizing::new);
                let a = ident(&alert)?;
                let how = if attack { "--ataque" } else { "--fui-eu" };
                let p = plan(&["--senha-stdin", "seguranca", "resolver", &a, how], false);
                with_secrets(p, &opt(password.as_ref()))?
            }
            R::SecurityFreeze { repo } => {
                let repo = abs_path(&repo, "repositório")?;
                plan(&["seguranca", "congelar", &repo], false)
            }
            R::SecurityUnfreeze { repo, password } => {
                let password = password.map(Zeroizing::new);
                let repo = abs_path(&repo, "repositório")?;
                let p = plan(&["--senha-stdin", "seguranca", "descongelar", &repo], false);
                with_secrets(p, &opt(password.as_ref()))?
            }
            R::SecurityConfigShow { folder } => {
                let f = ident(&folder)?;
                plan(&["seguranca", "config", &f], false)
            }
            R::SecurityConfigSet {
                folder,
                sensitivity,
                add_extensions,
                add_subfolders,
                remove_extensions,
                remove_subfolders,
            } => {
                let f = ident(&folder)?;
                let mut a = vec!["seguranca".to_owned(), "config".to_owned(), f];
                if let Some(s) = sensitivity {
                    a.push(format!("--sensibilidade={}", s.cli()));
                }
                let mut n = 0;
                for (list, flag, check) in [
                    (
                        &add_extensions,
                        "--excluir-extensao",
                        extension as fn(&str) -> _,
                    ),
                    (&remove_extensions, "--remover-extensao", extension),
                    (&add_subfolders, "--excluir-subpasta", subfolder),
                    (&remove_subfolders, "--remover-subpasta", subfolder),
                ] {
                    for v in list {
                        n += 1;
                        a.push(format!("{flag}={}", check(v)?));
                    }
                }
                if n > MAX_EXCEPTIONS {
                    return Err(bad(format!("no máximo {MAX_EXCEPTIONS} exceções por vez")));
                }
                if n == 0 && sensitivity.is_none() {
                    return Err(bad("nada para mudar"));
                }
                Plan {
                    args: a,
                    stdin: Zeroizing::new(String::new()),
                    progress: false,
                    json_lines: false,
                }
            }
            R::AuditList { limit } => {
                if !(1..=5000).contains(&limit) {
                    return Err(bad("limite da auditoria: de 1 a 5000 eventos"));
                }
                plan(
                    &["auditoria", "listar", &format!("--limite={limit}")],
                    false,
                )
            }
            R::AuditExport { file, with_paths } => {
                let file = abs_path(&file, "arquivo da exportação")?;
                let mut a = vec!["auditoria", "exportar", &file];
                if with_paths {
                    a.push("--com-caminhos");
                }
                plan(&a, false)
            }
        })
    }
}

/// A CLI ao lado deste executável.
pub fn cli_path() -> Result<PathBuf, BridgeError> {
    let exe = std::env::current_exe().map_err(|e| BridgeError {
        code: "ui.cli_missing".into(),
        message: format!("não foi possível localizar o aplicativo: {e}"),
    })?;
    let p = exe
        .parent()
        .map(|d| d.join(CLI_EXE))
        .filter(|p| p.is_file())
        .ok_or_else(|| BridgeError {
            code: "ui.cli_missing".into(),
            message: format!("{CLI_EXE} não está na pasta do aplicativo; reinstale o PANDA BACKUP"),
        })?;
    Ok(p)
}

/// Roda `exe --json <args>`; linhas de progresso da saída de erro vão para
/// `on_progress` assim que chegam.
pub fn run(exe: &Path, p: Plan, on_progress: impl FnMut(Value)) -> Result<CliOutput, BridgeError> {
    match dev_data_dir() {
        Some(base) => run_with(
            exe,
            &[std::ffi::OsStr::new("--data-dir"), base.as_os_str()],
            p,
            on_progress,
        ),
        None => run_with(exe, &[], p, on_progress),
    }
}

/// Variável que, **só em compilação de desenvolvimento**, troca a pasta de
/// dados (app e CLI) por outra: demonstrações e testes manuais sem tocar
/// no catálogo real do usuário. A compilação final ignora.
pub const DEV_DATA_DIR_VAR: &str = "PANDA_DEV_DATA_DIR";

pub fn dev_data_dir() -> Option<PathBuf> {
    if !cfg!(debug_assertions) {
        return None;
    }
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var_os(DEV_DATA_DIR_VAR)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    })
    .clone()
}

/// [`run`] com argumentos antes de tudo (testes: `--data-dir`).
pub fn run_with(
    exe: &Path,
    prefix: &[&std::ffi::OsStr],
    p: Plan,
    on_progress: impl FnMut(Value),
) -> Result<CliOutput, BridgeError> {
    let mut cmd = Command::new(exe);
    cmd.args(prefix).arg("--json");
    if p.progress {
        cmd.arg("--progresso");
    }
    cmd.args(&p.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Sem janela de console piscando.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|e| BridgeError {
        code: "ui.cli_failed".into(),
        message: format!("não foi possível executar a CLI: {e}"),
    })?;
    let stdin = child.stdin.take().ok_or_else(|| bad("sem entrada"))?;
    let stdout = child.stdout.take().ok_or_else(|| bad("sem saída"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| bad("sem saída de erro"))?;
    drive(stdin, stdout, stderr, p, on_progress, move || {
        let status = child.wait().map_err(|e| BridgeError {
            code: "ui.cli_failed".into(),
            message: e.to_string(),
        })?;
        Ok(status.code().unwrap_or(-1))
    })
}

/// Conversa com uma CLI já iniciada (filho comum ou elevado pelos pipes,
/// [`crate::admin`]): escreve a entrada e fecha, lê a saída inteira e as
/// linhas de progresso/erro da saída de erro, e interpreta o código.
pub(crate) fn drive(
    mut stdin: impl Write,
    mut stdout: impl Read + Send + 'static,
    stderr: impl Read,
    p: Plan,
    mut on_progress: impl FnMut(Value),
    wait: impl FnOnce() -> Result<i32, BridgeError>,
) -> Result<CliOutput, BridgeError> {
    // Erro de escrita (a CLI já terminou) aparece no código de saída.
    let _ = stdin.write_all(p.stdin.as_bytes());
    drop(stdin);
    let lines = p.json_lines;
    drop(p.stdin);
    let out_thread = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stdout.read_to_end(&mut b);
        b
    });
    let (last_error, other) = read_stderr(stderr, &mut on_progress);
    let code = wait()?;
    let out = out_thread.join().unwrap_or_default();
    finish(code, &out, lines, last_error, &other)
}

/// Linhas da saída de erro: progresso vai para `on_progress`; o último
/// erro JSON e o texto restante (com limite) voltam.
pub(crate) fn read_stderr(
    stderr: impl Read,
    on_progress: &mut impl FnMut(Value),
) -> (Option<Value>, String) {
    let mut last_error: Option<Value> = None;
    let mut other = String::new();
    for line in BufReader::new(stderr).lines() {
        let Ok(line) = line else { break };
        // Um texto sem quebra de linha (ex.: um pedido de senha que não
        // devia aparecer) pode vir antes do JSON na mesma linha.
        let json_part = line.find('{').map_or(line.as_str(), |i| &line[i..]);
        match serde_json::from_str::<Value>(json_part) {
            Ok(v) if v.get("progress").is_some() => on_progress(v["progress"].clone()),
            Ok(v) if v.get("error").is_some() => last_error = Some(v),
            _ => {
                // Avisos em texto (ex.: prompts): guardados só para a
                // mensagem de erro, com limite.
                if other.len() < 4000 {
                    other.push_str(&line);
                    other.push('\n');
                }
            }
        }
    }
    (last_error, other)
}

/// Erro JSON da CLI (`{"error":..,"message":..}`) como [`BridgeError`].
pub(crate) fn cli_error(v: &Value) -> BridgeError {
    BridgeError {
        code: v["error"].as_str().unwrap_or("cli.failed").to_owned(),
        message: v["message"].as_str().unwrap_or("falhou").to_owned(),
    }
}

fn finish(
    code: i32,
    out: &[u8],
    lines: bool,
    last_error: Option<Value>,
    other: &str,
) -> Result<CliOutput, BridgeError> {
    // Código 2 sem nada na saída não é "problemas encontrados" (que
    // sempre trazem o relatório): é a CLI recusando os argumentos.
    let silent = out.iter().all(u8::is_ascii_whitespace);
    if code == 2 && silent && !lines {
        return Err(match last_error {
            Some(v) => cli_error(&v),
            None => BridgeError {
                code: "cli.usage".into(),
                message: if other.trim().is_empty() {
                    "a CLI recusou o pedido".into()
                } else {
                    other.trim().to_owned()
                },
            },
        });
    }
    if code == 0 || code == 2 {
        let unexpected = |e: serde_json::Error| BridgeError {
            code: "ui.bad_output".into(),
            message: format!("resposta inesperada da CLI: {e}"),
        };
        let data = if lines {
            Value::Array(
                serde_json::Deserializer::from_slice(out)
                    .into_iter::<Value>()
                    .collect::<Result<_, _>>()
                    .map_err(unexpected)?,
            )
        } else if out.iter().all(u8::is_ascii_whitespace) {
            Value::Null
        } else {
            serde_json::from_slice(out).map_err(unexpected)?
        };
        return Ok(CliOutput {
            data,
            problems: code == 2,
        });
    }
    Err(match last_error {
        Some(v) => cli_error(&v),
        None => BridgeError {
            code: "cli.failed".into(),
            message: if other.trim().is_empty() {
                format!("a CLI terminou com o código {code}")
            } else {
                other.trim().to_owned()
            },
        },
    })
}

#[cfg(test)]
mod tests;
