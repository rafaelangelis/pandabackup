//! Comandos de repositório e snapshots.

use crate::{APP_VERSION, CmdResult, cat_err, print_json};
use clap::Subcommand;
use panda_catalog::{Catalog, CatalogPaths, SnapshotRecord, SnapshotStatus};
use panda_engine::{EXPERIMENTAL_WARNING, EngineError, OpenedRepository};
use panda_fs_windows::AppDirs;
use panda_repository::{RecoveryReport, SnapshotState, VerifyLevel, VerifyReport};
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
}

#[derive(Subcommand, Debug)]
pub enum SnapshotCmd {
    /// EXPERIMENTAL: guarda arquivos soltos num snapshot (sem pastas, sem
    /// metadados; restauração chega na Fase 3).
    Create {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Arquivo a guardar (repita para vários).
        #[arg(long = "file", value_name = "ARQUIVO", required = true)]
        files: Vec<PathBuf>,
    },
    /// Snapshots do repositório (catálogo sincronizado com o repositório).
    List {
        /// Pasta do repositório.
        repo: PathBuf,
    },
    /// Detalhes e arquivos de um snapshot concluído.
    Show {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Identificador do snapshot.
        id: String,
    },
}

fn eng_err(e: EngineError) -> (&'static str, String) {
    (e.code(), e.to_string())
}

fn open_catalog(dirs: &AppDirs) -> Result<Catalog, (&'static str, String)> {
    dirs.ensure()
        .map_err(|e| ("fs.ensure_dirs", e.to_string()))?;
    let (cat, _) = Catalog::open_or_create(&CatalogPaths::in_dir(&dirs.catalog), APP_VERSION)
        .map_err(cat_err)?;
    Ok(cat)
}

fn open_repo(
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
    }
}

fn print_verify(r: &VerifyReport) {
    let level = match r.level {
        VerifyLevel::Quick => "rápida",
        VerifyLevel::Full => "completa",
    };
    println!("Verificação {level} do repositório {}", r.repository_id);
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
        SnapshotCmd::Create { repo, files } => {
            let mut opened = open_repo(json, &cat, repo)?;
            if !json {
                println!("{EXPERIMENTAL_WARNING}");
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
                println!(
                    "Objetos gravados: {} novo(s), {} já existente(s) (conferido(s) antes de reaproveitar)",
                    out.commit.new_objects, out.commit.reused_objects
                );
                for w in &out.warnings {
                    println!("ATENÇÃO: {w}");
                }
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
            if json {
                #[derive(Serialize)]
                struct Out<'a> {
                    commit: &'a panda_repository::CommitRecord,
                    manifest: &'a panda_repository::Manifest,
                }
                print_json(&Out {
                    commit: &commit,
                    manifest: &manifest,
                });
            } else {
                println!("Snapshot {}", commit.snapshot_id);
                println!("Iniciado:   {}", commit.started_at);
                println!("Concluído:  {}", commit.committed_at);
                println!("Manifest:   {}", commit.manifest_id);
                println!(
                    "Arquivos:   {}  ({} bytes)",
                    commit.entry_count, commit.logical_bytes
                );
                for e in &manifest.entries {
                    println!(
                        "  {}  {} bytes  {} pedaço(s)  BLAKE3 {}",
                        e.display_path(),
                        e.size,
                        e.segments.len(),
                        e.content_hash
                    );
                }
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
            .map_or_else(String::new, |n| format!("  {n} arquivo(s)"));
        let bytes = s
            .logical_bytes
            .map_or_else(String::new, |n| format!("  {n} bytes"));
        println!(
            "  {}  {:<10} {when}{files}{bytes}",
            s.id,
            status_pt(s.status)
        );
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
