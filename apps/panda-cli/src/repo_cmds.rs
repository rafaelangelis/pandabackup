//! Comandos de repositório, snapshots e restauração.

use crate::{APP_VERSION, CmdResult, cat_err, print_json};
use clap::{ArgGroup, Args, Subcommand};
use panda_catalog::{Catalog, CatalogPaths, SnapshotRecord, SnapshotStatus};
use panda_engine::{EngineError, OpenedRepository, warning_for};
use panda_fs_windows::AppDirs;
use panda_repository::{
    CommitOutcome, Credentials, GcPlan, KdfParams, Name, RecoveryReport, RepoHeader, SkipReason,
    SnapshotState, VerifyLevel, VerifyReport,
};
use panda_restore::{RestoreReport, RestoreRequest};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

#[derive(Subcommand, Debug)]
pub enum RepoCmd {
    /// Cria um repositório cifrado (formato 3) numa pasta vazia ou
    /// inexistente. Pede a senha duas vezes e mostra UMA VEZ a chave de
    /// recuperação.
    Init {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Lembrar a chave neste computador (protegida pelo Windows para
        /// este usuário), para não pedir a senha a cada comando e para o
        /// monitor contínuo.
        #[arg(long)]
        lembrar: bool,
        /// Argon2id com os parâmetros mínimos (64 MiB, 3 passadas) em vez
        /// de calibrar ~1 s neste computador. Para testes.
        #[arg(long, hide = true)]
        kdf_minimo: bool,
        /// Compatibilidade/testes: `2` cria no formato 2, SEM criptografia;
        /// `3` no formato 3 (um arquivo por pedaço); `4` no formato 4. Sem a
        /// opção: formato 5 (pacotes, tabela da chave e preenchimento, R140).
        #[arg(long, hide = true, value_parser = parse_hidden_format)]
        formato: Option<u16>,
    },
    /// Abre um repositório que já existe (computador novo, catálogo
    /// perdido, disco levado para outro computador): confere a senha (ou a
    /// chave de recuperação, com `--chave-recuperacao`), registra no
    /// catálogo e lista as versões encontradas. Não altera o repositório.
    Abrir {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Lembrar a chave neste computador (protegida pelo Windows para
        /// este usuário), para o backup automático.
        #[arg(long)]
        lembrar: bool,
    },
    /// Senha do repositório: trocar, redefinir com a chave de recuperação,
    /// lembrar ou esquecer neste computador.
    #[command(subcommand)]
    Senha(SenhaCmd),
    /// Verifica o repositório. Código de saída 2 se houver problemas.
    Verify {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Relê cada objeto e recalcula o hash do conteúdo de cada arquivo
        /// (restauração completa sem gravar). Sem isso: estrutura, hashes
        /// dos registros e presença/tamanho dos objetos.
        #[arg(long)]
        full: bool,
    },
    /// Repositórios registrados no catálogo.
    List,
    /// Tamanho e economia do repositório: soma das versões, conteúdo único
    /// (depois da deduplicação) e gravado no disco (depois da compressão e
    /// da criptografia). Abre o repositório (senha ou chave lembrada) e lê
    /// os registros, sem decifrar o conteúdo dos arquivos.
    Estatisticas {
        /// Pasta do repositório.
        repo: PathBuf,
    },
    /// Coleta de lixo: remove os snapshots marcados cujo período de
    /// segurança venceu e tudo o que nenhum snapshot usa (inclusive sobras
    /// de backups interrompidos). As cópias (destinos) não são alteradas.
    Gc {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Só mostra o que seria removido; nada é apagado.
        #[arg(long)]
        simular: bool,
    },
    /// Formato 4 (pacotes): mostra o índice do repositório; com
    /// `--refazer`, refaz o índice lendo e conferindo cada pacote (índice
    /// perdido ou corrompido). Pacote que não confere fica de fora e é
    /// listado; nada é apagado.
    #[command(hide = true)]
    Indice {
        /// Pasta do repositório.
        repo: PathBuf,
        #[arg(long)]
        refazer: bool,
    },
    /// Regras de retenção: definir, mostrar, prévia e aplicar (marcar).
    #[command(subcommand)]
    Retencao(crate::retention_cmds::RetencaoCmd),
    /// Marca um snapshot para remoção: ele continua no repositório e
    /// restaurável até a coleta (`repo gc`) depois do período de segurança.
    /// Com --desfazer, tira a marca.
    Esquecer {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Identificador do snapshot.
        snapshot: String,
        /// Permite marcar o snapshot mais recente da sua pasta de origem.
        #[arg(long, conflicts_with = "desfazer")]
        incluir_mais_recente: bool,
        /// Tira a marca (o snapshot fica).
        #[arg(long)]
        desfazer: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum SenhaCmd {
    /// Troca a senha (pede a atual e a nova). Nenhum dado é cifrado de
    /// novo: só o arquivo da senha é regravado.
    Trocar {
        repo: PathBuf,
        #[arg(long, hide = true)]
        kdf_minimo: bool,
    },
    /// Esqueceu a senha: abre com a chave de recuperação e define outra.
    Redefinir {
        repo: PathBuf,
        #[arg(long, hide = true)]
        kdf_minimo: bool,
    },
    /// Gera uma chave de recuperação nova (pede a senha). A anterior deixa
    /// de abrir este repositório.
    NovaRecuperacao { repo: PathBuf },
    /// Lembra a chave neste computador (DPAPI, só este usuário do Windows).
    Lembrar { repo: PathBuf },
    /// Apaga a chave lembrada neste computador (o repositório não muda;
    /// a senha volta a ser pedida).
    Esquecer { repo: PathBuf },
}

fn kdf_params(minimum: bool) -> Result<(KdfParams, Duration), (&'static str, String)> {
    if minimum {
        return Ok((KdfParams::FLOOR, Duration::ZERO));
    }
    KdfParams::calibrate(Duration::from_secs(1)).map_err(|e| ("repo.crypto_error", e.to_string()))
}

fn print_acl(not_applied: Option<&str>) {
    match not_applied {
        None => println!("Permissão da pasta: somente este usuário e o SYSTEM."),
        Some(r) => println!("ATENÇÃO: não foi possível restringir a permissão da pasta ({r})."),
    }
}

fn print_kdf(p: &KdfParams, took: Duration) {
    if took.is_zero() {
        println!(
            "Proteção da senha: Argon2id, {} MiB, {} passada(s) (parâmetros mínimos).",
            p.m_kib / 1024,
            p.t
        );
    } else {
        println!(
            "Proteção da senha: Argon2id, {} MiB, {} passada(s) (cerca de {:.1} s por tentativa neste computador).",
            p.m_kib / 1024,
            p.t,
            took.as_secs_f64()
        );
    }
}

fn remember(repo: &panda_repository::Repository) -> Result<PathBuf, (&'static str, String)> {
    let Some(key) = repo.master_key() else {
        return Err((
            "repo.not_encrypted",
            "este repositório não usa senha".into(),
        ));
    };
    let path = crate::secrets::remembered_path(repo.id());
    panda_keystore::remember_repo_key(&path, repo.id(), key.bytes())
        .map_err(|e| ("keystore.remember", e.to_string()))?;
    Ok(path)
}

/// Mostra a chave de recuperação uma única vez e, no console, pede para
/// digitá-la de volta (confirma que foi anotada).
fn show_recovery_key(rk: &panda_repository::RecoveryKey, interactive: bool) {
    println!();
    println!("================ CHAVE DE RECUPERAÇÃO ================");
    println!("{}", rk.display().as_str());
    println!("======================================================");
    println!("Anote e guarde esta chave LONGE do computador (papel, cofre).");
    println!("Ela abre o repositório se você esquecer a senha e NÃO será mostrada de novo.");
    println!("Sem a senha E sem esta chave, o backup fica IRRECUPERÁVEL: ninguém consegue abrir.");
    if !interactive {
        return;
    }
    loop {
        match crate::secrets::read_secret(
            "Digite a chave de recuperação para confirmar que anotou: ",
        ) {
            Ok(t) => match panda_repository::RecoveryKey::parse(&t) {
                Ok(back) if back == *rk => {
                    println!("Chave de recuperação conferida.");
                    return;
                }
                _ => println!("Não confere. Confira o que anotou e digite de novo."),
            },
            Err((_, m)) => {
                println!("Não foi possível conferir ({m}). Guarde a chave mostrada acima.");
                return;
            }
        }
    }
}

/// Bytes com a unidade binária ao lado, para leitura.
pub(crate) fn bytes_text(n: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if n < 1024 {
        return format!("{n} bytes");
    }
    let mut v = n as f64 / 1024.0;
    let mut u = 0;
    while v >= 1024.0 && u + 1 < UNITS.len() {
        v /= 1024.0;
        u += 1;
    }
    format!("{n} bytes ({v:.1} {})", UNITS[u])
}

fn print_format(h: &RepoHeader) {
    if h.is_packed() {
        println!(
            "Pedaços guardados em pacotes de ~16 MiB (formato {}).",
            h.format_version
        );
    }
    if h.is_padded() {
        println!(
            "Divisão em pedaços com tabela secreta da chave e tamanhos arredondados (Padmé): quem vê o repositório sem a senha não reconhece arquivos conhecidos pelos tamanhos dos pedaços."
        );
    }
    if h.is_encrypted() {
        if let Some(c) = &h.algorithms.chunking {
            println!(
                "Formato {}: cifrado (XChaCha20-Poly1305), comprimido (Zstandard quando reduz), pedaços definidos pelo conteúdo (mínimo {}, médio {}, máximo {}).",
                h.format_version,
                bytes_text(u64::from(c.min_size)),
                bytes_text(u64::from(c.avg_size)),
                bytes_text(u64::from(c.max_size))
            );
        }
        return;
    }
    match &h.algorithms.chunking {
        None => println!(
            "Formato 1: pedaços de tamanho fixo ({}), identificador BLAKE3.",
            bytes_text(u64::from(h.algorithms.segment_size))
        ),
        Some(c) => {
            println!(
                "Formato 2: pedaços definidos pelo conteúdo (FastCDC; mínimo {}, médio {}, máximo {}); identificador HMAC-SHA-256 com a chave do repositório.",
                bytes_text(u64::from(c.min_size)),
                bytes_text(u64::from(c.avg_size)),
                bytes_text(u64::from(c.max_size))
            );
            println!(
                "ATENÇÃO: a chave fica em {} dentro do repositório, SEM proteção (formato 2). Sem esse arquivo os pedaços não podem ser conferidos: ele nunca é recriado.",
                panda_repository::KEY_FILE
            );
        }
    }
}

/// Medidas reais da gravação de um snapshot.
pub(crate) fn print_measures(c: &CommitOutcome) {
    println!("Lido da origem: {}", bytes_text(c.bytes_read));
    println!(
        "Gravado agora: {} objeto(s), {} de conteúdo",
        c.new_objects,
        bytes_text(c.new_object_bytes)
    );
    println!(
        "Já existentes, reaproveitados: {} objeto(s), {} (relidos e comparados antes; arquivos sem mudança trazidos do snapshot anterior são conferidos por existência)",
        c.reused_objects,
        bytes_text(c.reused_object_bytes)
    );
    println!("Tempo: {:.1} s", c.duration_ms as f64 / 1000.0);
}

#[derive(Subcommand, Debug)]
pub enum SnapshotCmd {
    /// Cria um snapshot de uma pasta inteira (--dir) ou de arquivos soltos
    /// (--file, repetível). Repositório EXPERIMENTAL, sem criptografia.
    #[command(group(ArgGroup::new("origem").required(true).args(["dir", "files"])))]
    Create {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Pasta a guardar, com tudo o que houver dentro.
        #[arg(long, value_name = "PASTA")]
        dir: Option<PathBuf>,
        /// Arquivo a guardar (repita para vários).
        #[arg(long = "file", value_name = "ARQUIVO")]
        files: Vec<PathBuf>,
    },
    /// Snapshots do repositório (catálogo sincronizado com o repositório).
    List {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Só o que o catálogo registrou, sem abrir o repositório (sem
        /// senha e sem sincronizar). Para telas de resumo; o repositório
        /// precisa estar cadastrado.
        #[arg(long)]
        catalogo: bool,
    },
    /// Detalhes, arquivos, pastas e itens não copiados de um snapshot.
    Show {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Identificador do snapshot.
        id: String,
    },
    /// Uma pasta de um snapshot por vez (para a interface): nome, tipo,
    /// tamanho e data de cada item; nas pastas, quantos arquivos e bytes há
    /// dentro; e o que não foi copiado ali. Abre o repositório (senha).
    Explorar {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Identificador do snapshot.
        id: String,
        /// Pasta dentro do snapshot (ex.: "Fotos\2024"); padrão: a raiz.
        #[arg(long)]
        pasta: Option<String>,
    },
}

#[derive(Args, Debug)]
#[command(group(ArgGroup::new("qual").required(true).args(["snapshot", "file"])))]
pub struct RestoreArgs {
    /// Pasta do repositório.
    repo: PathBuf,
    /// Identificador do snapshot (ou use --file e --versao).
    snapshot: Option<String>,
    /// Pasta nova onde o conteúdo será criado (não pode existir).
    #[arg(long, value_name = "PASTA")]
    to: PathBuf,
    /// Só este arquivo ou pasta do snapshot (ex.: "Fotos\2024"). Vai para
    /// dentro do destino com o próprio nome.
    #[arg(long, value_name = "CAMINHO", requires = "snapshot")]
    path: Option<PathBuf>,
    /// Arquivo da origem (caminho completo, mesmo que já tenha sido
    /// excluído) cuja versão será restaurada; veja `history versions`.
    #[arg(
        long,
        value_name = "ARQUIVO",
        requires = "versao",
        conflicts_with = "snapshot"
    )]
    file: Option<PathBuf>,
    /// Número da versão (de `history versions`).
    #[arg(long, value_name = "N", requires = "file")]
    versao: Option<u32>,
    /// Restaura da cópia (destino) em vez do repositório original: útil
    /// quando o original se perdeu. Aceita o identificador do destino, o
    /// começo dele ou a pasta.
    #[arg(long, value_name = "DESTINO")]
    copia: Option<String>,
    /// Cópia num servidor SFTP: baixa a cópia para esta pasta local
    /// (vazia, inexistente ou de um download anterior da mesma cópia) e
    /// restaura dela.
    #[arg(long, value_name = "PASTA", requires = "copia")]
    baixar_em: Option<PathBuf>,
    /// Cópia num bucket S3 com versões: restaura da cópia como ela era
    /// nesta data ("AAAA-MM-DD HH:MM", hora local, ou a data sugerida por
    /// `destino historico`), por ex. antes de um ataque.
    #[arg(long, value_name = "DATA", requires = "copia")]
    em: Option<String>,
    /// Aplica também as permissões gravadas no backup (backups a partir da
    /// versão com permissões): só as definidas no próprio item (as herdadas
    /// vêm da pasta de destino) e o dono, quando o Windows deixa.
    /// Desligado por padrão: permissões de outro computador ou de outro
    /// usuário podem impedir você de abrir os arquivos restaurados.
    #[arg(long, requires = "snapshot")]
    permissoes: bool,
}

fn eng_err(e: EngineError) -> (&'static str, String) {
    (e.code(), e.to_string())
}

pub(crate) fn open_catalog(dirs: &AppDirs) -> Result<Catalog, (&'static str, String)> {
    dirs.ensure()
        .map_err(|e| ("fs.ensure_dirs", e.to_string()))?;
    let (cat, _) = Catalog::open_or_create(&CatalogPaths::in_dir(&dirs.catalog), APP_VERSION)
        .map_err(cat_err)?;
    Ok(cat)
}

pub(crate) fn open_repo(
    json: bool,
    cat: &Catalog,
    path: &Path,
) -> Result<OpenedRepository, (&'static str, String)> {
    let creds = crate::secrets::credentials_for(path)?;
    let opened = open_with_hint(cat, path, &creds)?;
    if !json {
        print_recovery(&opened.recovery);
        let s = &opened.sync;
        if s.discovered + s.updated + s.marked_failed + s.marked_missing > 0 {
            println!(
                "Catálogo atualizado a partir do repositório: {} novo(s), {} alterado(s), {} marcado(s) como falho(s), {} sem registro de commit.",
                s.discovered, s.updated, s.marked_failed, s.marked_missing
            );
        }
        if let Some(a) = &s.alert_id {
            println!(
                "ATENÇÃO: {} snapshot(s) que estavam íntegros passaram a ter problema agora ({}). Alerta {a} aberto: as exclusões do repositório estão congeladas; veja `seguranca status`.",
                s.newly_damaged.len(),
                s.newly_damaged.join(", ")
            );
        }
    }
    Ok(opened)
}

/// Mesmo caminho, sem diferença de barra, maiúscula ou barra final.
fn same_location(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_lowercase();
    norm(a) == norm(b)
}

/// Id do repositório: só pelo cadastro (`catalog_only`: sem senha e sem
/// sincronizar) ou abrindo o repositório.
pub(crate) fn repo_id(
    json: bool,
    cat: &Catalog,
    path: &Path,
    catalog_only: bool,
) -> Result<String, (&'static str, String)> {
    if catalog_only {
        registered_id(cat, path)
    } else {
        Ok(open_repo(json, cat, path)?.repo.id().to_owned())
    }
}

/// Id do repositório cadastrado nesse caminho (sem abrir o repositório).
fn registered_id(cat: &Catalog, path: &Path) -> Result<String, (&'static str, String)> {
    let abs = std::path::absolute(path).map_err(|e| ("cli.path", e.to_string()))?;
    let want = abs.to_string_lossy();
    cat.repositories()
        .map_err(cat_err)?
        .into_iter()
        .find(|r| same_location(&r.location, &want))
        .map(|r| r.id)
        .ok_or_else(|| {
            (
                "cli.repo_not_registered",
                format!("{} não está cadastrado neste catálogo", path.display()),
            )
        })
}

/// Abre com as credenciais; chave lembrada recusada vira dica de esquecer.
fn open_with_hint(
    cat: &Catalog,
    path: &Path,
    creds: &Credentials,
) -> Result<OpenedRepository, (&'static str, String)> {
    panda_engine::open_repository_with(cat, path, creds).map_err(|e| {
        let (code, msg) = eng_err(e);
        if code == "repo.remembered_key_rejected" {
            (
                code,
                format!("{msg}. Para apagar a chave lembrada: pandabackup-cli repo senha esquecer <repo>"),
            )
        } else {
            (code, msg)
        }
    })
}

fn print_recovery(r: &RecoveryReport) {
    if r.is_empty() {
        return;
    }
    println!("Recuperação de operações interrompidas:");
    if !r.completed.is_empty() {
        println!(
            "  - {} snapshot(s) já concluído(s) antes da interrupção",
            r.completed.len()
        );
    }
    if !r.abandoned.is_empty() {
        println!(
            "  - {} snapshot(s) interrompido(s) antes do commit: NÃO concluídos",
            r.abandoned.len()
        );
    }
    if !r.unresolved.is_empty() {
        println!(
            "  - {} operação(ões) sem resolução automática (mantidas; rode `repo verify`)",
            r.unresolved.len()
        );
    }
    if r.temp_files_removed > 0 {
        println!(
            "  - {} arquivo(s) temporário(s) de gravações incompletas removido(s)",
            r.temp_files_removed
        );
    }
}

fn status_pt(s: SnapshotStatus) -> &'static str {
    match s {
        SnapshotStatus::Pending => "pendente",
        SnapshotStatus::Committed => "concluído",
        SnapshotStatus::Failed => "falhou",
        SnapshotStatus::Degraded => "DEGRADADO",
    }
}

pub fn run_repo(json: bool, dirs: &AppDirs, cmd: &RepoCmd) -> CmdResult {
    let cat = open_catalog(dirs)?;
    match cmd {
        RepoCmd::Init {
            repo,
            lembrar,
            kdf_minimo,
            formato,
        } => {
            // Pelo serviço (Agente B): pasta criada como o administrador,
            // só do serviço; o repositório entra na lista da adoção.
            if crate::agent_mode::ctx().is_some() {
                let prepared = crate::agente_cmds::service_repo_prepare(repo)?;
                let r = init_repo(json, &cat, &prepared.path, *lembrar, *kdf_minimo, *formato);
                crate::agente_cmds::service_repo_finish(json, &prepared, r.is_ok())?;
                return r;
            }
            init_repo(json, &cat, repo, *lembrar, *kdf_minimo, *formato)
        }
        RepoCmd::Abrir { repo, lembrar } => open_existing(json, &cat, repo, *lembrar),
        RepoCmd::Senha(cmd) => run_senha(json, &cat, cmd),
        RepoCmd::Verify { repo, full } => {
            let opened = open_repo(json, &cat, repo)?;
            let level = if *full {
                VerifyLevel::Full
            } else {
                VerifyLevel::Quick
            };
            let report = opened
                .repo
                .verify(level)
                .map_err(|e| (e.code(), e.to_string()))?;
            let _ = cat.record_audit(
                if *full {
                    "repository.verified_full"
                } else {
                    "repository.verified_quick"
                },
                report.is_ok(),
                Some(opened.repo.id()),
            );
            // Estados dos snapshots no catálogo acompanham a verificação.
            if let Err(e) =
                panda_engine::sync_catalog_with(&cat, &opened.repo, &report.snapshots, level)
            {
                tracing::warn!(
                    code = e.code(),
                    "catálogo não sincronizado após verificação"
                );
            }
            if json {
                print_json(&report);
            } else {
                print_verify(&report);
            }
            Ok(if report.is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            })
        }
        RepoCmd::Estatisticas { repo } => {
            let opened = open_repo(json, &cat, repo)?;
            let report = opened
                .repo
                .verify(VerifyLevel::Quick)
                .map_err(|e| (e.code(), e.to_string()))?;
            let st = RepoStats::from_report(&report);
            if json {
                print_json(&st);
            } else {
                print_stats(&st);
            }
            Ok(ExitCode::SUCCESS)
        }
        RepoCmd::List => {
            let repos = cat.repositories().map_err(cat_err)?;
            if json {
                print_json(&repos);
            } else if repos.is_empty() {
                println!("Nenhum repositório registrado.");
            } else {
                for r in &repos {
                    println!("{}  formato v{}  {}", r.id, r.format_version, r.location);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        RepoCmd::Indice { repo, refazer } => {
            let mut opened = open_repo(json, &cat, repo)?;
            let err = |e: panda_repository::RepoError| (e.code(), e.to_string());
            if *refazer {
                let r = opened.repo.rebuild_index().map_err(err)?;
                let _ = cat.record_audit(
                    "repository.index_rebuilt",
                    r.bad_packs.is_empty(),
                    Some(opened.repo.id()),
                );
                if json {
                    print_json(&r);
                } else {
                    println!(
                        "Índice refeito: {} pacote(s), {} pedaço(s); {} arquivo(s) de índice gravado(s), {} antigo(s) apagado(s).",
                        r.packs, r.chunks, r.index_files_written, r.index_files_removed
                    );
                    for b in &r.bad_packs {
                        println!("Pacote que não confere (deixado de fora, não apagado): {b}");
                    }
                    for f in &r.unexpected_files {
                        println!("Arquivo inesperado (nunca removido): {f}");
                    }
                }
                return Ok(if r.bad_packs.is_empty() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::from(1)
                });
            }
            let st = opened.repo.index_status().map_err(err)?;
            if json {
                print_json(&st);
            } else {
                println!(
                    "Índice: {} pacote(s), {} pedaço(s), {} arquivo(s) de índice.",
                    st.packs, st.chunks, st.index_files
                );
                for p in &st.problems {
                    println!("Arquivo do índice que não pôde ser usado: {p}");
                }
            }
            Ok(if st.problems.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        RepoCmd::Gc { repo, simular } => crate::retention_cmds::run_gc(json, &cat, repo, *simular),
        RepoCmd::Retencao(c) => crate::retention_cmds::run_retencao(json, &cat, c),
        RepoCmd::Esquecer {
            repo,
            snapshot,
            incluir_mais_recente,
            desfazer,
        } => crate::retention_cmds::run_forget(
            json,
            &cat,
            repo,
            snapshot,
            *incluir_mais_recente,
            *desfazer,
        ),
    }
}

pub(crate) fn print_gc(p: &GcPlan) {
    println!(
        "Snapshots que ficam: {}; que saem: {}",
        p.snapshots, p.forgotten_snapshots
    );
    if !p.blocked.is_empty() {
        println!("Não é possível saber com segurança o que está sem uso:");
        for b in &p.blocked {
            println!("  - {b}");
        }
        println!("Nenhum objeto listado. Rode `repo verify` e resolva os problemas.");
        return;
    }
    println!(
        "Em uso: {} objeto(s), {} no disco",
        p.referenced_objects,
        bytes_text(p.referenced_object_bytes)
    );
    println!(
        "Sem uso (seriam apagados pela coleta): {} objeto(s), {}; {} manifest(s)",
        p.orphan_objects.len(),
        bytes_text(p.orphan_object_bytes),
        p.orphan_manifests.len()
    );
    for o in p.orphan_objects.iter().take(50) {
        println!("  objeto {}  {} bytes", o.id, o.bytes);
    }
    if p.orphan_objects.len() > 50 {
        println!(
            "  ... (+{} objeto(s); a lista completa sai com --json)",
            p.orphan_objects.len() - 50
        );
    }
    for m in &p.orphan_manifests {
        println!("  manifest {}  {} bytes", m.id, m.bytes);
    }
    for f in &p.unexpected_files {
        println!("Arquivo inesperado (nunca seria removido): {f}");
    }
}

fn print_verify(r: &VerifyReport) {
    let level = match r.level {
        VerifyLevel::Quick => "rápida",
        VerifyLevel::Full => "completa",
    };
    println!(
        "Verificação {level} do repositório {} (formato {})",
        r.repository_id, r.format_version
    );
    let ok = r
        .snapshots
        .iter()
        .filter(|s| s.state == SnapshotState::Committed)
        .count();
    println!(
        "Snapshots: {} conferido(s), {} com problema",
        ok,
        r.snapshots.len() - ok
    );
    for s in r.snapshots.iter().filter(|s| !s.problems.is_empty()) {
        println!("  Snapshot {} DEGRADADO:", s.snapshot_id);
        for p in s.problems.iter().take(20) {
            println!("    - [{}] {}", p.code, p.detail);
        }
        if s.problems.len() > 20 {
            println!("    ... (+{} problemas)", s.problems.len() - 20);
        }
    }
    if r.level == VerifyLevel::Full {
        let bytes: u64 = r.snapshots.iter().map(|s| s.content_bytes_verified).sum();
        println!("Conteúdo relido e conferido: {bytes} bytes");
    }
    println!(
        "Tamanho dos arquivos somando todos os snapshots: {}",
        bytes_text(r.logical_bytes)
    );
    println!(
        "Conteúdo guardado em uso: {} objeto(s), {}",
        r.referenced_objects,
        bytes_text(r.referenced_object_bytes)
    );
    println!(
        "Objetos guardados: {} ({} bytes no disco)",
        r.stored_objects, r.stored_object_bytes
    );
    if r.format_version >= 4 {
        println!(
            "Pacotes: {} no índice ({} bytes), {} arquivo(s) de índice; {} fora do índice ({} bytes; a coleta apaga)",
            r.stored_packs, r.stored_pack_bytes, r.index_files, r.orphan_packs, r.orphan_pack_bytes
        );
    }
    if r.orphan_objects > 0 || r.orphan_manifests > 0 {
        println!(
            "Não referenciados por snapshot concluído (de operações interrompidas; não são apagados): {} objeto(s), {} bytes; {} manifest(s)",
            r.orphan_objects, r.orphan_object_bytes, r.orphan_manifests
        );
    }
    for f in &r.unexpected_files {
        println!("Arquivo inesperado no repositório: {f}");
    }
    for p in &r.problems {
        println!("Problema: [{}] {}", p.code, p.detail);
    }
    println!(
        "Resultado: {}",
        if r.is_ok() {
            "OK"
        } else {
            "PROBLEMAS ENCONTRADOS"
        }
    );
}

pub fn run_snapshot(json: bool, dirs: &AppDirs, cmd: &SnapshotCmd) -> CmdResult {
    let cat = open_catalog(dirs)?;
    match cmd {
        SnapshotCmd::Create { repo, dir, files } => {
            let mut opened = open_repo(json, &cat, repo)?;
            if !json {
                println!("{}", warning_for(opened.repo.format_version()));
            }
            if let Some(dir) = dir {
                let empty = std::collections::HashSet::new();
                let req = panda_engine::FolderBackup {
                    vss: crate::vss_mode(),
                    activity: None,
                    scope: None,
                    ..panda_engine::FolderBackup::full(dir, &empty)
                };
                let out =
                    match panda_engine::backup_folder(&cat, &mut opened.repo, &req, APP_VERSION)
                        .map_err(eng_err)?
                    {
                        panda_engine::FolderBackupResult::Committed(o) => *o,
                        // Backup completo sempre grava.
                        panda_engine::FolderBackupResult::Unchanged { .. } => {
                            return Err(("engine.source_file", "nada foi gravado".to_owned()));
                        }
                    };
                if json {
                    print_json(&out);
                } else {
                    print_folder_outcome(&out);
                }
                return Ok(ExitCode::SUCCESS);
            }
            let out = panda_engine::create_snapshot_from_files(
                &cat,
                &mut opened.repo,
                files,
                APP_VERSION,
            )
            .map_err(eng_err)?;
            if json {
                print_json(&out);
            } else {
                println!("Snapshot concluído: {}", out.snapshot_id);
                for e in &out.entries {
                    println!("  {}  {} bytes  BLAKE3 {}", e.path, e.size, e.content_hash);
                }
                print_measures(&out.commit);
            }
            Ok(ExitCode::SUCCESS)
        }
        SnapshotCmd::List { repo, catalogo } => {
            let list = if *catalogo {
                let id = registered_id(&cat, repo)?;
                cat.snapshots(&id).map_err(cat_err)?
            } else {
                let opened = open_repo(json, &cat, repo)?;
                panda_engine::list_snapshots(&cat, &opened.repo).map_err(eng_err)?
            };
            if json {
                print_json(&list);
            } else {
                print_list(&list);
            }
            Ok(ExitCode::SUCCESS)
        }
        SnapshotCmd::Explorar { repo, id, pasta } => {
            let opened = open_repo(json, &cat, repo)?;
            let (commit, manifest) = opened
                .repo
                .read_snapshot(id)
                .map_err(|e| (e.code(), e.to_string()))?;
            let folder = crate::explore::split_path(pasta.as_deref().unwrap_or(""));
            let l = crate::explore::list(&commit, &manifest, &folder)?;
            if json {
                print_json(&l);
            } else {
                for e in &l.entries {
                    if e.kind == "directory" {
                        println!(
                            "  [pasta] {}  ({} arquivo(s), {} bytes)",
                            e.name, e.files, e.bytes
                        );
                    } else {
                        println!("  {}  {} bytes", e.name, e.size);
                    }
                }
                for s in &l.skipped {
                    println!("  NÃO copiado: {} ({})", s.name, s.reason_text);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        SnapshotCmd::Show { repo, id } => {
            let opened = open_repo(json, &cat, repo)?;
            let (commit, manifest) = opened
                .repo
                .read_snapshot(id)
                .map_err(|e| (e.code(), e.to_string()))?;
            let metrics = cat.snapshot_metrics(id).map_err(cat_err)?;
            if json {
                #[derive(Serialize)]
                struct Out<'a> {
                    commit: &'a panda_repository::CommitRecord,
                    manifest: &'a panda_repository::Manifest,
                    metrics: Option<panda_catalog::SnapshotMetrics>,
                }
                print_json(&Out {
                    commit: &commit,
                    manifest: &manifest,
                    metrics,
                });
            } else {
                println!("Snapshot {}", commit.snapshot_id);
                if let Some(label) = &manifest.source_label {
                    println!("Origem:     pasta \"{}\"", label.display());
                }
                println!("Iniciado:   {}", commit.started_at);
                println!("Concluído:  {}", commit.committed_at);
                println!(
                    "Manifest:   {} (versão {})",
                    commit.manifest_id, manifest.format_version
                );
                println!(
                    "Preserva:   {}",
                    match manifest.format_version {
                        1 => "só o conteúdo",
                        2 | 3 => "conteúdo, datas e atributos",
                        _ =>
                            "conteúdo, datas, atributos, permissões, fluxos alternativos e hard links",
                    }
                );
                let dirs = manifest.entries.len() as u64 - manifest.file_count();
                println!(
                    "Conteúdo:   {} arquivo(s), {} pasta(s), {} bytes",
                    manifest.file_count(),
                    dirs,
                    commit.logical_bytes
                );
                match metrics {
                    Some(m) => println!(
                        "Gravação:   lidos {}; novos {} objeto(s), {}; reaproveitados {} objeto(s), {}; {:.1} s",
                        bytes_text(m.bytes_read),
                        m.new_objects,
                        bytes_text(m.new_object_bytes),
                        m.reused_objects,
                        bytes_text(m.reused_object_bytes),
                        m.duration_ms as f64 / 1000.0
                    ),
                    None => println!(
                        "Gravação:   não medida (snapshot de antes da Fase 6 ou descoberto depois)"
                    ),
                }
                for e in &manifest.entries {
                    let mut extra = String::new();
                    if !e.streams.is_empty() {
                        extra.push_str(&format!("  +{} fluxo(s)", e.streams.len()));
                    }
                    if let Some(t) = &e.hard_link {
                        extra.push_str(&format!(
                            "  hard link de {}",
                            panda_repository::format::display_path(t)
                        ));
                    }
                    if e.is_dir() {
                        println!("  [pasta] {}{extra}", e.display_path());
                    } else {
                        println!(
                            "  {}  {} bytes  {} pedaço(s)  BLAKE3 {}{extra}",
                            e.display_path(),
                            e.size,
                            e.segments.len(),
                            e.content_hash.as_deref().unwrap_or("-")
                        );
                    }
                }
                let (partial, skipped): (Vec<_>, Vec<_>) = manifest
                    .skipped
                    .iter()
                    .partition(|s| s.reason == SkipReason::MetadataUnreadable);
                print_skipped(
                    skipped
                        .iter()
                        .map(|s| (s.display_path(), s.reason.describe(), s.detail.as_deref())),
                    "Itens da origem NÃO copiados",
                );
                print_skipped(
                    partial
                        .iter()
                        .map(|s| (s.display_path(), s.reason.describe(), s.detail.as_deref())),
                    "Copiados sem permissões ou fluxos (não puderam ser lidos)",
                );
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn print_list(list: &[SnapshotRecord]) {
    if list.is_empty() {
        println!("Nenhum snapshot.");
        return;
    }
    println!("Snapshots ({}):", list.len());
    for s in list {
        let when = s
            .committed_at
            .as_deref()
            .or(s.started_at.as_deref())
            .unwrap_or("-");
        let files = s
            .entry_count
            .map_or_else(String::new, |n| format!("  {n} item(ns)"));
        let bytes = s
            .logical_bytes
            .map_or_else(String::new, |n| format!("  {n} bytes"));
        println!(
            "  {}  {:<10} {when}{files}{bytes}",
            s.id,
            status_pt(s.status)
        );
        if let Some(p) = &s.source_path {
            println!("      origem: {p}");
        }
        if let Some(n) = s.skipped_count.filter(|n| *n > 0) {
            println!("      {n} item(ns) da origem não copiado(s) (veja `snapshot show`)");
        }
        if let Some(d) = &s.status_detail {
            println!("      {d}");
        }
    }
}

fn run_senha(json: bool, cat: &Catalog, cmd: &SenhaCmd) -> CmdResult {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Out<'a> {
        repository_id: &'a str,
        action: &'static str,
    }
    let (repo, action) = match cmd {
        SenhaCmd::Trocar { repo, kdf_minimo } | SenhaCmd::Redefinir { repo, kdf_minimo } => {
            let by_recovery =
                matches!(cmd, SenhaCmd::Redefinir { .. }) || crate::secrets::uses_recovery();
            let creds = if by_recovery {
                Credentials::Recovery(crate::secrets::read_recovery_key()?)
            } else {
                let pw = crate::secrets::read_secret("Senha atual: ")?;
                Credentials::Password(zeroize::Zeroizing::new(pw.as_bytes().to_vec()))
            };
            let mut opened = open_with_hint(cat, repo, &creds)?;
            let new = crate::secrets::new_password()?;
            let (kdf, took) = kdf_params(*kdf_minimo)?;
            opened
                .repo
                .change_password(new.as_bytes(), kdf)
                .map_err(|e| (e.code(), e.to_string()))?;
            let _ = cat.record_audit("repository.password_changed", true, Some(opened.repo.id()));
            if !json {
                println!(
                    "Senha trocada. Nenhum dado foi cifrado de novo; a chave de recuperação continua a mesma."
                );
                println!(
                    "Atenção: quem já tiver uma CÓPIA antiga deste repositório (ou do arquivo keys\\password) ainda abre essa cópia com a senha antiga."
                );
                print_kdf(&kdf, took);
            }
            (opened.repo.id().to_owned(), "password_changed")
        }
        SenhaCmd::NovaRecuperacao { repo } => {
            let creds = crate::secrets::credentials_for(repo)?;
            let mut opened = open_with_hint(cat, repo, &creds)?;
            if opened.repo.master_key().is_none() {
                return Err((
                    "repo.not_encrypted",
                    "este repositório não usa senha".into(),
                ));
            }
            let rk = panda_repository::RecoveryKey::generate()
                .map_err(|e| ("repo.crypto_error", e.to_string()))?;
            // Mostrada e conferida ANTES de gravar: se a gravação falhar, a
            // anterior continua valendo e o usuário é avisado.
            if json {
                let text = rk.display();
                eprintln!(
                    "Nova chave de recuperação (ainda não gravada): {}",
                    text.as_str()
                );
            } else {
                show_recovery_key(&rk, !crate::secrets::uses_stdin());
            }
            opened.repo.replace_recovery_key(&rk).map_err(|e| {
                (
                    e.code(),
                    format!(
                        "{e}. A chave de recuperação ANTERIOR continua valendo; a nova mostrada acima NÃO vale"
                    ),
                )
            })?;
            let _ = cat.record_audit(
                "repository.recovery_key_replaced",
                true,
                Some(opened.repo.id()),
            );
            if !json {
                println!(
                    "Chave de recuperação nova gravada. A anterior não abre mais este repositório."
                );
            }
            (opened.repo.id().to_owned(), "recovery_key_replaced")
        }
        SenhaCmd::Lembrar { repo } => {
            let creds = crate::secrets::credentials_for(repo)?;
            let opened = open_with_hint(cat, repo, &creds)?;
            let path = remember(&opened.repo)?;
            let _ = cat.record_audit("repository.key_remembered", true, Some(opened.repo.id()));
            if !json {
                println!(
                    "Chave lembrada neste computador ({}), protegida pelo Windows para este usuário.",
                    path.display()
                );
                println!(
                    "Qualquer programa rodando como este usuário consegue usá-la; para esquecer: repo senha esquecer."
                );
            }
            (opened.repo.id().to_owned(), "key_remembered")
        }
        SenhaCmd::Esquecer { repo } => {
            let h =
                panda_repository::Repository::probe(repo).map_err(|e| (e.code(), e.to_string()))?;
            let path = crate::secrets::remembered_path(&h.repository_id);
            let existed = path.exists();
            if existed {
                std::fs::remove_file(&path).map_err(|e| ("keystore.forget", e.to_string()))?;
            }
            let _ = cat.record_audit("repository.key_forgotten", true, Some(&h.repository_id));
            if !json {
                if existed {
                    println!(
                        "Chave lembrada apagada deste computador. O repositório não mudou; a senha volta a ser pedida."
                    );
                } else {
                    println!("Nenhuma chave lembrada para este repositório neste computador.");
                }
            }
            (h.repository_id, "key_forgotten")
        }
    };
    if json {
        print_json(&Out {
            repository_id: &repo,
            action,
        });
    }
    Ok(ExitCode::SUCCESS)
}

/// `repo abrir`: registra um repositório existente neste computador.
fn open_existing(json: bool, cat: &Catalog, repo: &Path, lembrar: bool) -> CmdResult {
    let creds = crate::secrets::credentials_for(repo)?;
    let opened = open_with_hint(cat, repo, &creds)?;
    let list = panda_engine::list_snapshots(cat, &opened.repo).map_err(eng_err)?;
    let versions = list
        .iter()
        .filter(|s| s.status == SnapshotStatus::Committed)
        .count();
    let _ = cat.record_audit("repository.opened_existing", true, Some(opened.repo.id()));
    // O repositório já está registrado: lembrar a chave que falhe vira
    // aviso, não erro (a pessoa pode lembrar depois).
    let mut warnings: Vec<String> = Vec::new();
    let remembered = if lembrar {
        match remember(&opened.repo) {
            Ok(_) => {
                let _ = cat.record_audit("repository.key_remembered", true, Some(opened.repo.id()));
                true
            }
            Err((code, msg)) => {
                warnings.push(format!(
                    "a chave não foi lembrada neste computador ({code}: {msg}); use depois: repo senha lembrar"
                ));
                false
            }
        }
    } else {
        false
    };
    if json {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Out<'a> {
            repository_id: &'a str,
            format_version: u16,
            versions: usize,
            moved_from: Option<&'a str>,
            remembered: bool,
            recovery: &'a RecoveryReport,
            sync: &'a panda_engine::SyncReport,
            warnings: &'a [String],
        }
        print_json(&Out {
            repository_id: opened.repo.id(),
            format_version: opened.repo.format_version(),
            versions,
            moved_from: opened.moved_from.as_deref(),
            remembered,
            recovery: &opened.recovery,
            sync: &opened.sync,
            warnings: &warnings,
        });
    } else {
        println!("{}", warning_for(opened.repo.format_version()));
        print_recovery(&opened.recovery);
        println!("Repositório aberto: {}", opened.repo.id());
        println!("Pasta: {}", repo.display());
        if let Some(from) = &opened.moved_from {
            println!("Estava registrado em: {from} (local atualizado)");
        }
        println!("{versions} versão(ões) concluída(s) encontrada(s).");
        if remembered {
            println!("Chave lembrada neste computador, protegida pelo Windows para este usuário.");
        }
        for w in &warnings {
            eprintln!("ATENÇÃO: {w}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub fn run_sync(json: bool, dirs: &AppDirs, repo: &Path) -> CmdResult {
    let cat = open_catalog(dirs)?;
    let creds = crate::secrets::credentials_for(repo)?;
    let opened = open_with_hint(&cat, repo, &creds)?;
    if json {
        #[derive(Serialize)]
        struct Out<'a> {
            recovery: &'a RecoveryReport,
            sync: &'a panda_engine::SyncReport,
        }
        print_json(&Out {
            recovery: &opened.recovery,
            sync: &opened.sync,
        });
    } else {
        print_recovery(&opened.recovery);
        let s = &opened.sync;
        println!(
            "Sincronização: {} novo(s), {} alterado(s), {} marcado(s) como falho(s), {} sem registro de commit.",
            s.discovered, s.updated, s.marked_failed, s.marked_missing
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn print_skipped<'a>(
    items: impl ExactSizeIterator<Item = (String, &'a str, Option<&'a str>)>,
    title: &str,
) {
    let n = items.len();
    if n == 0 {
        return;
    }
    println!("{title} ({n}):");
    for (path, reason, detail) in items {
        match detail {
            Some(d) => println!("  - {path}: {reason} ({d})"),
            None => println!("  - {path}: {reason}"),
        }
    }
}

fn print_folder_outcome(out: &panda_engine::FolderSnapshotOutcome) {
    println!("Snapshot concluído: {}", out.snapshot_id);
    println!("Origem: {}", out.source);
    println!(
        "Guardado: {} arquivo(s), {} pasta(s), {} bytes",
        out.files, out.directories, out.logical_bytes
    );
    print_measures(&out.commit);
    print_vss(out);
    if out.skipped.is_empty() {
        println!("Todos os itens da pasta foram copiados.");
    } else {
        println!("CONCLUÍDO COM AVISOS:");
        print_skipped(
            out.skipped
                .iter()
                .map(|s| (s.path.clone(), s.reason_text, s.detail.as_deref())),
            "Itens NÃO copiados",
        );
    }
}

/// Linha sobre a cópia de sombra. Sem VSS, só aparece se ela teria feito
/// diferença (itens em uso ou que mudaram durante a leitura).
fn print_vss(out: &panda_engine::FolderSnapshotOutcome) {
    let v = &out.vss;
    if v.used {
        println!("Lido de uma cópia de sombra (VSS): todos os arquivos do mesmo instante.");
        if !v.writer_problems.is_empty() {
            println!(
                "ATENÇÃO: writer(s) do VSS relataram falha; os arquivos desses programas foram copiados, mas podem não estar num ponto consistente:"
            );
            for w in &v.writer_problems {
                println!("  {w}");
            }
        }
        return;
    }
    let would_help = out
        .skipped
        .iter()
        .any(panda_engine::SkippedItem::vss_would_help);
    if let (true, Some(reason)) = (would_help, &v.not_used_reason) {
        println!("Cópia de sombra (VSS) não usada: {reason}.");
        println!("Com ela, os itens em uso abaixo seriam copiados.");
    }
}

/// Caminho dentro do snapshot ("a\b" ou "a/b") → nomes.
fn selection_of(path: &Path) -> Result<Vec<Name>, (&'static str, String)> {
    use std::path::Component;
    let mut out = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(n) => out.push(Name::from_os(n)),
            _ => {
                return Err((
                    "restore.invalid_selection",
                    format!(
                        "use um caminho relativo dentro do snapshot, sem unidade nem \"..\": {}",
                        path.display()
                    ),
                ));
            }
        }
    }
    Ok(out)
}

/// Repositório de onde a restauração lê: o original ou a cópia.
enum Source {
    Original(Box<OpenedRepository>),
    Copy(Box<panda_repository::Repository>),
}

impl Source {
    fn repo(&self) -> &panda_repository::Repository {
        match self {
            Self::Original(o) => &o.repo,
            Self::Copy(r) => r,
        }
    }
}

fn restore_source(
    json: bool,
    cat: &Catalog,
    args: &RestoreArgs,
) -> Result<Source, (&'static str, String)> {
    let Some(copia) = &args.copia else {
        return Ok(Source::Original(Box::new(open_repo(
            json, cat, &args.repo,
        )?)));
    };
    let d = crate::dest_cmds::resolve(cat, copia)?;
    // O original pode ter se perdido; se ainda existir, tem de ser o mesmo.
    if let Ok(h) = panda_repository::Repository::probe(&args.repo)
        && h.repository_id != d.repository_id
    {
        return Err((
            "destination.other_repository",
            "o destino informado é cópia de outro repositório".to_owned(),
        ));
    }
    let remote = panda_engine::destination::is_remote(&d.kind);
    if args.baixar_em.is_some() && !remote {
        return Err((
            "cli.args",
            "--baixar-em só vale para cópia num servidor (SFTP ou S3)".to_owned(),
        ));
    }
    let creds = if remote {
        crate::secrets::credentials_for_encrypted(&d.repository_id, &d.location)?
    } else {
        crate::secrets::credentials_for(Path::new(&d.location))?
    };
    let mut access = crate::secrets::destination_access(&d)?;
    access.as_of = args
        .em
        .as_deref()
        .map(crate::dest_cmds::parse_as_of)
        .transpose()?;
    let (repo, downloaded) = panda_engine::destination::open_copy_with(
        cat,
        &d.id,
        &access,
        &creds,
        args.baixar_em.as_deref(),
    )
    .map_err(|e| crate::dest_cmds::eng_err_for(&d, e))?;
    if !json && let Some(dl) = &downloaded {
        println!(
            "Cópia baixada e conferida em {}: {} arquivo(s) baixado(s), {} já estavam lá.",
            dl.target, dl.files_downloaded, dl.files_already_there
        );
    }
    if let Some(dl) = &downloaded
        && !dl.incomplete_snapshots.is_empty()
    {
        // Mesmo em JSON (vai para stderr): restaurar um destes falha no
        // arquivo que falta.
        eprintln!(
            "Aviso: na cópia baixada falta arquivo de que dependem {} snapshot(s): {} (sumiram ou nunca chegaram ao servidor; confira com \"destino verificar\").",
            dl.incomplete_snapshots.len(),
            dl.incomplete_snapshots.join(", ")
        );
    }
    if !json {
        println!("Restaurando da cópia em {}.", d.location);
    }
    Ok(Source::Copy(Box::new(repo)))
}

pub fn run_restore(json: bool, dirs: &AppDirs, args: &RestoreArgs) -> CmdResult {
    let cat = open_catalog(dirs)?;
    let source = restore_source(json, &cat, args)?;
    let repo = source.repo();
    let selection = args.path.as_deref().map(selection_of).transpose()?;
    let earlier = panda_restore::partial_folders_near(&args.to);
    if !json {
        for p in &earlier {
            println!(
                "Aviso: há uma restauração interrompida anterior em {} (não foi apagada).",
                p.display()
            );
        }
    }
    let result = match (&args.snapshot, &args.file, args.versao) {
        (Some(snapshot), _, _) => panda_engine::restore_snapshot(
            &cat,
            repo,
            &RestoreRequest {
                snapshot_id: snapshot,
                destination: &args.to,
                selection,
                permissions: args.permissoes,
            },
        ),
        (None, Some(file), Some(n)) => {
            let history = crate::history_cmds::history_of(&cat, repo.id(), file)?;
            let Some(v) = history.version(n) else {
                return Err((
                    "history.no_version",
                    format!(
                        "o arquivo não tem a versão {n} (tem {}); veja `history versions`",
                        history.versions().count()
                    ),
                ));
            };
            if !v.restorable {
                return Err((
                    "history.not_restorable",
                    format!(
                        "a versão {n} está num snapshot com problema ({}); escolha outra versão",
                        v.row.status.as_str()
                    ),
                ));
            }
            if !json {
                println!(
                    "Restaurando a versão {n} de {} (backup de {}, snapshot {}).",
                    v.path,
                    panda_fs_windows::localtime::utc_text_local(&v.row.committed_at),
                    v.row.snapshot_id
                );
            }
            panda_engine::history::restore_version(&cat, repo, v, &args.to)
        }
        _ => {
            return Err((
                "cli.arguments",
                "informe o snapshot, ou --file e --versao".to_owned(),
            ));
        }
    };
    match result {
        Ok(report) => {
            if json {
                print_json(&report);
            } else {
                print_restore(&report);
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(f) => {
            let mut msg = f.error.to_string();
            if let Some(p) = &f.partial_folder {
                msg.push_str(&format!(
                    ". O destino NÃO foi criado; o que chegou a ser restaurado ficou em {} (não foi apagado)",
                    p.display()
                ));
            }
            Err((f.error.code(), msg))
        }
    }
}

fn print_restore(r: &RestoreReport) {
    println!("Restauração concluída e conferida.");
    println!("Destino: {}", r.destination);
    println!(
        "{} arquivo(s) e {} pasta(s); {} bytes gravados, relidos do disco e conferidos com o BLAKE3 do backup.",
        r.files, r.directories, r.bytes_verified
    );
    if r.manifest_version == 1 {
        println!(
            "Snapshot antigo (formato da Fase 2): só o conteúdo foi guardado; datas e atributos não existem nele."
        );
    }
    print_skipped(
        r.not_in_backup
            .iter()
            .map(|s| (s.path.clone(), s.reason_text, s.detail.as_deref())),
        "Itens que NÃO estavam no backup (não restaurados)",
    );
    print_skipped(
        r.previous_version
            .iter()
            .map(|s| (s.path.clone(), s.reason_text, s.detail.as_deref())),
        "Arquivos restaurados com a versão ANTERIOR (não puderam ser lidos naquele backup)",
    );
    print_skipped(
        r.metadata_missing
            .iter()
            .map(|s| (s.path.clone(), s.reason_text, s.detail.as_deref())),
        "Restaurados sem permissões ou fluxos que não puderam ser lidos naquele backup",
    );
    if r.streams > 0 {
        println!(
            "{} fluxo(s) alternativo(s) restaurado(s) e conferido(s) (ex.: a marca \"baixado da internet\").",
            r.streams
        );
    }
    if r.hard_links > 0 {
        println!(
            "{} nome(s) recriado(s) como hard link do mesmo arquivo.",
            r.hard_links
        );
    }
    if r.permissions_applied > 0 {
        println!(
            "Permissões aplicadas em {} item(ns){}.",
            r.permissions_applied,
            if r.permissions_owner_kept > 0 {
                format!(
                    "; em {} o dono ficou sendo você (o Windows só deixa trocar o dono como administrador)",
                    r.permissions_owner_kept
                )
            } else {
                String::new()
            }
        );
    } else if r.permissions_available {
        println!(
            "Este backup tem as permissões dos arquivos; elas NÃO foram aplicadas (use --permissoes para aplicá-las)."
        );
    }
    for w in &r.metadata_warnings {
        println!("Aviso: {w}");
    }
}

/// `--formato` escondido: 2 (sem cifra), 3, 4 ou 5 (o padrão).
fn parse_hidden_format(s: &str) -> Result<u16, String> {
    match s {
        "2" => Ok(2),
        "3" => Ok(3),
        "4" => Ok(4),
        "5" => Ok(5),
        _ => Err("use 2, 3, 4 ou 5".into()),
    }
}

/// `repo init` (aqui ou dentro do serviço).
fn init_repo(
    json: bool,
    cat: &Catalog,
    repo: &Path,
    lembrar: bool,
    kdf_minimo: bool,
    formato: Option<u16>,
) -> CmdResult {
    if formato == Some(2) {
        let out = panda_engine::init_repository(cat, repo, APP_VERSION).map_err(eng_err)?;
        if json {
            print_json(&out);
        } else {
            println!("{}", warning_for(out.header.format_version));
            println!("Repositório criado: {}", out.header.repository_id);
            println!("Pasta: {}", repo.display());
            print_format(&out.header);
            print_acl(out.acl_not_applied.as_deref());
        }
        return Ok(ExitCode::SUCCESS);
    }
    let password = crate::secrets::new_password()?;
    let (kdf, took) = kdf_params(kdf_minimo)?;
    let made = panda_engine::init_repository_encrypted_format(
        cat,
        repo,
        APP_VERSION,
        password.as_bytes(),
        kdf,
        formato.unwrap_or(panda_repository::format::REPO_FORMAT_LATEST),
    )
    .map_err(eng_err)?;
    let (out, rk) = (&made.outcome, &made.recovery_key);
    // A partir daqui o repositório existe: nada pode impedir que a
    // chave de recuperação seja mostrada. Falhas viram avisos.
    let mut warnings: Vec<String> = Vec::new();
    if let Some(e) = &made.catalog_error {
        warnings.push(format!(
            "o repositório foi criado, mas não foi registrado no catálogo ({}); ele será registrado ao abrir",
            e
        ));
    }
    if !json {
        println!("{}", warning_for(out.header.format_version));
        println!("Repositório criado: {}", out.header.repository_id);
        println!("Pasta: {}", repo.display());
        print_format(&out.header);
        print_acl(out.acl_not_applied.as_deref());
        print_kdf(&kdf, took);
        show_recovery_key(rk, !crate::secrets::uses_stdin());
    }
    let remembered = if lembrar {
        let creds = Credentials::Password(zeroize::Zeroizing::new(password.as_bytes().to_vec()));
        match open_with_hint(cat, repo, &creds).and_then(|o| remember(&o.repo)) {
            Ok(_) => true,
            Err((code, msg)) => {
                warnings.push(format!(
                    "a chave não foi lembrada neste computador ({code}: {msg}); use depois: repo senha lembrar"
                ));
                false
            }
        }
    } else {
        false
    };
    if json {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Out<'a> {
            #[serde(flatten)]
            init: &'a panda_repository::InitOutcome,
            recovery_key: &'a str,
            remembered: bool,
            warnings: &'a [String],
        }
        let text = rk.display();
        print_json(&Out {
            init: out,
            recovery_key: text.as_str(),
            remembered,
            warnings: &warnings,
        });
    } else {
        if remembered {
            println!(
                "Chave lembrada neste computador (protegida pelo Windows para este usuário). Para esquecer: repo senha esquecer."
            );
        }
        for w in &warnings {
            println!("ATENÇÃO: {w}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Números de `repo estatisticas` (Fase 12a). Todos medidos na verificação
/// rápida; nenhum estimado.
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RepoStats {
    pub repository_id: String,
    /// Snapshots confirmados.
    pub snapshots: u64,
    /// Soma do tamanho de todas as versões (cada snapshot inteiro).
    pub logical_bytes: u64,
    /// Conteúdo único que os snapshots usam (cada bloco uma vez).
    pub unique_bytes: u64,
    /// O que esse conteúdo ocupa gravado (comprimido + cifrado).
    pub stored_bytes: u64,
    /// Tudo o que está na pasta de objetos (inclui o que nenhum snapshot
    /// usa mais, até a coleta).
    pub disk_object_bytes: u64,
    /// `logical - unique`: o que não foi gravado de novo por já existir.
    pub dedup_saved_bytes: u64,
    /// `unique - stored`: negativo quando a sobrecarga da criptografia
    /// (cabeçalho e autenticação de cada bloco) passa do ganho da
    /// compressão (arquivos pequenos ou já comprimidos).
    pub compression_saved_bytes: i64,
    /// Problemas que a verificação rápida achou (detalhes: `repo verify`).
    pub problems: u64,
}

impl RepoStats {
    pub(crate) fn from_report(r: &panda_repository::VerifyReport) -> Self {
        let snapshots = r
            .snapshots
            .iter()
            .filter(|s| s.state == panda_repository::SnapshotState::Committed)
            .count() as u64;
        let problems =
            (r.problems.len() + r.snapshots.iter().map(|s| s.problems.len()).sum::<usize>()) as u64;
        let diff = i128::from(r.referenced_object_bytes) - i128::from(r.referenced_stored_bytes);
        Self {
            repository_id: r.repository_id.clone(),
            snapshots,
            logical_bytes: r.logical_bytes,
            unique_bytes: r.referenced_object_bytes,
            stored_bytes: r.referenced_stored_bytes,
            // Formato 4: o que ocupa o disco são os pacotes (pedaços sem
            // uso incluídos, até a coleta reempacotar).
            disk_object_bytes: if r.format_version >= 4 {
                r.stored_pack_bytes + r.orphan_pack_bytes
            } else {
                r.stored_object_bytes
            },
            dedup_saved_bytes: r.logical_bytes.saturating_sub(r.referenced_object_bytes),
            compression_saved_bytes: i64::try_from(diff).unwrap_or(if diff < 0 {
                i64::MIN
            } else {
                i64::MAX
            }),
            problems,
        }
    }
}

fn print_stats(s: &RepoStats) {
    let mib = |b: u64| b as f64 / (1024.0 * 1024.0);
    println!(
        "Repositório {}: {} snapshot(s)",
        s.repository_id, s.snapshots
    );
    println!(
        "  Soma das versões:        {:>12.2} MiB  (cada snapshot inteiro)",
        mib(s.logical_bytes)
    );
    println!(
        "  Conteúdo único:          {:>12.2} MiB  (deduplicação economizou {:.2} MiB)",
        mib(s.unique_bytes),
        mib(s.dedup_saved_bytes)
    );
    let comp = s.compression_saved_bytes;
    println!(
        "  Gravado no disco:        {:>12.2} MiB  ({} {:.2} MiB)",
        mib(s.stored_bytes),
        if comp >= 0 {
            "compressão economizou"
        } else {
            "a criptografia somou"
        },
        mib(comp.unsigned_abs())
    );
    println!(
        "  Pasta de objetos:        {:>12.2} MiB  (inclui o que só sai na coleta)",
        mib(s.disk_object_bytes)
    );
    if s.problems > 0 {
        println!(
            "ATENÇÃO: a verificação achou {} problema(s); rode `repo verify`.",
            s.problems
        );
    }
}
