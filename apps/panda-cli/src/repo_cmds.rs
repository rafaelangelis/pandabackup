//! Comandos de repositório, snapshots e restauração.

use crate::{APP_VERSION, CmdResult, cat_err, print_json};
use clap::{ArgGroup, Args, Subcommand};
use panda_catalog::{Catalog, CatalogPaths, SnapshotRecord, SnapshotStatus};
use panda_engine::{EXPERIMENTAL_WARNING, EngineError, OpenedRepository};
use panda_fs_windows::AppDirs;
use panda_repository::{
    CommitOutcome, GcPlan, Name, RecoveryReport, RepoHeader, SnapshotState, VerifyLevel,
    VerifyReport,
};
use panda_restore::{RestoreReport, RestoreRequest};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Subcommand, Debug)]
pub enum RepoCmd {
    /// Cria um repositório numa pasta vazia ou inexistente.
    Init {
        /// Pasta do repositório.
        repo: PathBuf,
    },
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
    /// Coleta de lixo SIMULADA: lista objetos que nenhum snapshot usa, com
    /// o tamanho. Nada é apagado (a coleta real chega na Fase 10).
    Gc {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Obrigatório nesta fase: só simula.
        #[arg(long, required = true)]
        simular: bool,
    },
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
                "ATENÇÃO: a chave fica em {} dentro do repositório, SEM proteção até a Fase 7. Sem esse arquivo os pedaços não podem ser conferidos: ele nunca é recriado.",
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
    },
    /// Detalhes, arquivos, pastas e itens não copiados de um snapshot.
    Show {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Identificador do snapshot.
        id: String,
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
    let opened = panda_engine::open_repository(cat, path).map_err(eng_err)?;
    if !json {
        print_recovery(&opened.recovery);
        let s = &opened.sync;
        if s.discovered + s.updated + s.marked_failed + s.marked_missing > 0 {
            println!(
                "Catálogo atualizado a partir do repositório: {} novo(s), {} alterado(s), {} marcado(s) como falho(s), {} sem registro de commit.",
                s.discovered, s.updated, s.marked_failed, s.marked_missing
            );
        }
    }
    Ok(opened)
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
        RepoCmd::Init { repo } => {
            let out = panda_engine::init_repository(&cat, repo, APP_VERSION).map_err(eng_err)?;
            if json {
                print_json(&out);
            } else {
                println!("{EXPERIMENTAL_WARNING}");
                println!("Repositório criado: {}", out.header.repository_id);
                println!("Pasta: {}", repo.display());
                print_format(&out.header);
                match &out.acl_not_applied {
                    None => println!("Permissão da pasta: somente este usuário e o SYSTEM."),
                    Some(r) => {
                        println!("ATENÇÃO: não foi possível restringir a permissão da pasta ({r}).")
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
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
        RepoCmd::Gc { repo, simular } => {
            debug_assert!(*simular);
            let opened = open_repo(json, &cat, repo)?;
            let plan = opened
                .repo
                .gc_simulate()
                .map_err(|e| (e.code(), e.to_string()))?;
            let _ = cat.record_audit(
                "repository.gc_simulated",
                plan.blocked.is_empty(),
                Some(opened.repo.id()),
            );
            if json {
                print_json(&plan);
            } else {
                print_gc(&plan);
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn print_gc(p: &GcPlan) {
    println!("Coleta de lixo SIMULADA: nada foi apagado.");
    println!("Snapshots considerados: {}", p.snapshots);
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
        "Sem uso (seriam removidos pela coleta real, Fase 10): {} objeto(s), {}; {} manifest(s)",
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
                println!("{EXPERIMENTAL_WARNING}");
            }
            if let Some(dir) = dir {
                let out = panda_engine::create_snapshot_from_folder(
                    &cat,
                    &mut opened.repo,
                    dir,
                    APP_VERSION,
                )
                .map_err(eng_err)?;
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
        SnapshotCmd::List { repo } => {
            let opened = open_repo(json, &cat, repo)?;
            let list = panda_engine::list_snapshots(&cat, &opened.repo).map_err(eng_err)?;
            if json {
                print_json(&list);
            } else {
                print_list(&list);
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
                    if e.is_dir() {
                        println!("  [pasta] {}", e.display_path());
                    } else {
                        println!(
                            "  {}  {} bytes  {} pedaço(s)  BLAKE3 {}",
                            e.display_path(),
                            e.size,
                            e.segments.len(),
                            e.content_hash.as_deref().unwrap_or("-")
                        );
                    }
                }
                print_skipped(
                    manifest
                        .skipped
                        .iter()
                        .map(|s| (s.display_path(), s.reason.describe(), s.detail.as_deref())),
                    "Itens da origem NÃO copiados",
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

pub fn run_sync(json: bool, dirs: &AppDirs, repo: &Path) -> CmdResult {
    let cat = open_catalog(dirs)?;
    let opened = panda_engine::open_repository(&cat, repo).map_err(eng_err)?;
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

pub fn run_restore(json: bool, dirs: &AppDirs, args: &RestoreArgs) -> CmdResult {
    let cat = open_catalog(dirs)?;
    let opened = open_repo(json, &cat, &args.repo)?;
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
            &opened.repo,
            &RestoreRequest {
                snapshot_id: snapshot,
                destination: &args.to,
                selection,
            },
        ),
        (None, Some(file), Some(n)) => {
            let history = crate::history_cmds::history_of(&cat, opened.repo.id(), file)?;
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
            panda_engine::history::restore_version(&cat, &opened.repo, v, &args.to)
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
    for w in &r.metadata_warnings {
        println!("Aviso: {w}");
    }
}
