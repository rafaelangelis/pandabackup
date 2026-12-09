//! Versões por arquivo e linha do tempo (Fase 5).

use crate::repo_cmds::{open_catalog, repo_id};
use crate::{CmdResult, print_json};
use clap::Subcommand;
use panda_catalog::{Catalog, ChangeKind};
use panda_engine::history::{
    self, FileHistory, HistoryEntry, ResolvedPath, deleted_files, file_history, folder_timeline,
    resolve_source_path,
};
use panda_fs_windows::AppDirs;
use panda_fs_windows::localtime::{filetime_local_text, local_day_to_utc_text, utc_text_local};
use panda_repository::SkipReason;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Subcommand, Debug)]
pub enum HistoryCmd {
    /// Versões de um arquivo (numeradas), inclusive de arquivo já excluído.
    Versions {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Só o índice do catálogo, sem abrir o repositório (sem senha e
        /// sem sincronizar). Para a interface; o repositório precisa estar
        /// cadastrado.
        #[arg(long)]
        catalogo: bool,
        /// Caminho completo do arquivo na origem.
        arquivo: PathBuf,
    },
    /// O que mudou dentro de uma pasta, em ordem de tempo.
    Timeline {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Só o índice do catálogo, sem abrir o repositório (sem senha e
        /// sem sincronizar). Para a interface; o repositório precisa estar
        /// cadastrado.
        #[arg(long)]
        catalogo: bool,
        /// Pasta da origem (ou uma subpasta dela).
        pasta: PathBuf,
        /// A partir deste dia (AAAA-MM-DD, hora local).
        #[arg(long, value_name = "DIA")]
        desde: Option<String>,
        /// Até este dia, inclusive (AAAA-MM-DD, hora local).
        #[arg(long, value_name = "DIA")]
        ate: Option<String>,
        /// Máximo de mudanças mostradas.
        #[arg(long, default_value_t = 200)]
        limite: u32,
    },
    /// Arquivos excluídos da origem e a última versão guardada de cada um.
    Deleted {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Só o índice do catálogo, sem abrir o repositório (sem senha e
        /// sem sincronizar). Para a interface; o repositório precisa estar
        /// cadastrado.
        #[arg(long)]
        catalogo: bool,
        /// Só dentro desta pasta da origem (padrão: todas as origens).
        pasta: Option<PathBuf>,
    },
    /// Compara duas versões de um arquivo (tamanho, datas, atributos e se o
    /// conteúdo é igual).
    Compare {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Só o índice do catálogo, sem abrir o repositório (sem senha e
        /// sem sincronizar). Para a interface; o repositório precisa estar
        /// cadastrado.
        #[arg(long)]
        catalogo: bool,
        /// Caminho completo do arquivo na origem.
        arquivo: PathBuf,
        /// Versão A.
        a: u32,
        /// Versão B.
        b: u32,
    },
}

fn eng_err(e: panda_engine::EngineError) -> (&'static str, String) {
    (e.code(), e.to_string())
}

fn not_found(path: &Path) -> (&'static str, String) {
    (
        "history.not_found",
        format!(
            "nenhum backup de {} neste repositório (a pasta de origem não foi copiada para ele)",
            path.display()
        ),
    )
}

fn resolve(
    cat: &Catalog,
    repo_id: &str,
    path: &Path,
) -> Result<ResolvedPath, (&'static str, String)> {
    resolve_source_path(cat, repo_id, path)
        .map_err(eng_err)?
        .ok_or_else(|| not_found(path))
}

/// História de um arquivo (usada também por `restore --file`).
pub(crate) fn history_of(
    cat: &Catalog,
    repo_id: &str,
    file: &Path,
) -> Result<FileHistory, (&'static str, String)> {
    let r = resolve(cat, repo_id, file)?;
    if r.rel.is_empty() {
        return Err((
            "history.is_source",
            "esse caminho é a própria pasta de origem; use `history timeline`".to_owned(),
        ));
    }
    let h = file_history(cat, r).map_err(eng_err)?;
    if h.entries.is_empty() {
        return Err(not_found(file));
    }
    Ok(h)
}

fn when(entry: &HistoryEntry) -> String {
    utc_text_local(&entry.row.committed_at)
}

fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

fn attrs_text(a: Option<u32>) -> String {
    let Some(a) = a else {
        return "-".into();
    };
    let mut v = Vec::new();
    if a & 0x1 != 0 {
        v.push("somente leitura");
    }
    if a & 0x2 != 0 {
        v.push("oculto");
    }
    if a & 0x4 != 0 {
        v.push("sistema");
    }
    if v.is_empty() {
        "nenhum".into()
    } else {
        v.join(", ")
    }
}

/// Descrição de uma mudança, com o detalhe que ela tiver.
fn describe(e: &HistoryEntry) -> String {
    let c = &e.row.change;
    let mut s = c.change.describe().to_owned();
    match c.change {
        ChangeKind::Renamed => {
            if let Some(o) = &e.other_path {
                s = format!("renomeado/movido (antes: {o})");
            }
        }
        ChangeKind::MovedOut => {
            if let Some(o) = &e.other_path {
                s = format!("renomeado/movido para {o}");
            }
        }
        ChangeKind::NotCopied => {
            let reason = c
                .reason
                .as_deref()
                .and_then(SkipReason::from_name)
                .map_or("motivo desconhecido", SkipReason::describe);
            s = format!("não copiado neste backup: {reason}");
        }
        _ => {}
    }
    if c.is_dir {
        s.push_str(" [pasta]");
    }
    if c.change.is_version() && !e.restorable {
        s.push_str(" (NÃO restaurável: snapshot com problema)");
    }
    s
}

fn size_text(size: Option<u64>) -> String {
    size.map_or_else(String::new, |s| format!("{s} bytes"))
}

pub fn run(json: bool, dirs: &AppDirs, cmd: &HistoryCmd) -> CmdResult {
    let cat = open_catalog(dirs)?;
    match cmd {
        HistoryCmd::Versions {
            repo,
            arquivo,
            catalogo,
        } => {
            let repo_id = repo_id(json, &cat, repo, *catalogo)?;
            let h = history_of(&cat, &repo_id, arquivo)?;
            if json {
                print_json(&h);
                return Ok(ExitCode::SUCCESS);
            }
            print_origin(&h.resolved);
            println!("Arquivo: {}", h.resolved.rel_text);
            println!();
            for e in &h.entries {
                let n = e
                    .number
                    .map_or_else(|| "    ".into(), |n| format!("v{n:<3}"));
                println!(
                    "  {n} {}  {:<44} {:>14}  [{}]",
                    when(e),
                    describe(e),
                    size_text(e.row.change.size),
                    short(&e.row.snapshot_id)
                );
            }
            println!();
            if h.exists_now {
                println!("O arquivo existe no backup mais recente.");
            } else {
                println!(
                    "O arquivo NÃO existe no backup mais recente; as versões acima continuam guardadas."
                );
            }
            let restorable = h.versions().filter(|v| v.restorable).count();
            println!(
                "{restorable} versão(ões) restaurável(is). Para restaurar uma delas numa pasta nova (o original não é tocado):"
            );
            println!(
                "  pandabackup-cli restore \"{}\" --file \"{}\" --versao <N> --to <pasta-nova>",
                repo.display(),
                arquivo.display()
            );
            Ok(ExitCode::SUCCESS)
        }
        HistoryCmd::Timeline {
            repo,
            catalogo,
            pasta,
            desde,
            ate,
            limite,
        } => {
            let since = desde
                .as_deref()
                .map(|d| day(d, false, "--desde"))
                .transpose()?;
            let until = ate.as_deref().map(|d| day(d, true, "--ate")).transpose()?;
            let repo_id = repo_id(json, &cat, repo, *catalogo)?;
            let r = resolve(&cat, &repo_id, pasta)?;
            let t = folder_timeline(&cat, r, since.as_deref(), until.as_deref(), *limite)
                .map_err(eng_err)?;
            if json {
                print_json(&t);
                return Ok(ExitCode::SUCCESS);
            }
            print_origin(&t.resolved);
            if !t.resolved.rel_text.is_empty() {
                println!("Pasta: {}", t.resolved.rel_text);
            }
            println!();
            if t.changes.is_empty() {
                println!("Nenhuma mudança registrada nesse período.");
            }
            let mut last_snapshot = "";
            for c in &t.changes {
                if c.row.snapshot_id != last_snapshot {
                    last_snapshot = &c.row.snapshot_id;
                    println!("{}  backup {}", when(c), short(last_snapshot));
                }
                println!("    {:<52} {}", describe(c), c.path);
            }
            if t.truncated {
                println!(
                    "(mais mudanças além do limite de {limite}; use --limite ou --desde/--ate)"
                );
            }
            if !t.pending.is_empty() {
                println!();
                println!(
                    "Alterações detectadas pelo monitor e AINDA NÃO copiadas (não são versões; não podem ser restauradas):"
                );
                for p in t.pending.iter().take(50) {
                    println!("    {p}");
                }
                if t.pending.len() > 50 {
                    println!("    (+{} outras)", t.pending.len() - 50);
                }
            }
            if !t.gaps.is_empty() {
                println!();
                println!(
                    "Lacunas do monitor (períodos em que alterações podem não ter sido vistas na hora; a conferência seguinte cobre):"
                );
                for g in &t.gaps {
                    println!(
                        "    {} → {}: {}",
                        utc_text_local(&g.started_at),
                        g.ended_at
                            .as_deref()
                            .map_or_else(|| "em aberto".into(), utc_text_local),
                        g.reason_text
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        HistoryCmd::Deleted {
            repo,
            pasta,
            catalogo,
        } => {
            let repo_id = repo_id(json, &cat, repo, *catalogo)?;
            let scopes: Vec<ResolvedPath> = match pasta {
                Some(p) => vec![resolve(&cat, &repo_id, p)?],
                None => cat
                    .history_lines(&repo_id)
                    .map_err(crate::cat_err)?
                    .into_iter()
                    .map(|line| ResolvedPath {
                        line,
                        rel: Vec::new(),
                        rel_key: Vec::new(),
                        rel_text: String::new(),
                        other_lines: Vec::new(),
                    })
                    .collect(),
            };
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct Out {
                origin: ResolvedPath,
                deleted: Vec<history::DeletedFile>,
            }
            let mut out = Vec::new();
            for s in scopes {
                let deleted = deleted_files(&cat, &s).map_err(eng_err)?;
                out.push(Out { origin: s, deleted });
            }
            if json {
                print_json(&out);
                return Ok(ExitCode::SUCCESS);
            }
            let total: usize = out.iter().map(|o| o.deleted.len()).sum();
            if total == 0 {
                println!("Nenhum arquivo excluído registrado.");
            }
            for o in out.iter().filter(|o| !o.deleted.is_empty()) {
                print_origin(&o.origin);
                for d in &o.deleted {
                    let last = d.last_version.as_ref().map_or_else(
                        || "sem versão guardada".to_owned(),
                        |v| {
                            format!(
                                "última versão: {} ({}){}",
                                when(v),
                                size_text(v.row.change.size),
                                if v.restorable {
                                    ""
                                } else {
                                    " NÃO restaurável"
                                }
                            )
                        },
                    );
                    println!(
                        "    {}  excluído em {}; {last}",
                        d.path,
                        utc_text_local(&d.deleted_at)
                    );
                }
                println!();
            }
            if total > 0 {
                println!(
                    "Para recuperar: `history versions <repo> <arquivo>` e depois `restore <repo> --file <arquivo> --versao <N> --to <pasta-nova>`."
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        HistoryCmd::Compare {
            repo,
            catalogo,
            arquivo,
            a,
            b,
        } => {
            let repo_id = repo_id(json, &cat, repo, *catalogo)?;
            let h = history_of(&cat, &repo_id, arquivo)?;
            let get = |n: u32| {
                h.version(n).ok_or((
                    "history.no_version",
                    format!(
                        "o arquivo não tem a versão {n} (tem {})",
                        h.versions().count()
                    ),
                ))
            };
            let (va, vb) = (get(*a)?, get(*b)?);
            let (ca, cb) = (&va.row.change, &vb.row.change);
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct Out<'a> {
                a: &'a HistoryEntry,
                b: &'a HistoryEntry,
                same_content: bool,
                same_size: bool,
                same_times: bool,
                same_attributes: bool,
                same_path: bool,
            }
            let out = Out {
                a: va,
                b: vb,
                same_content: ca.content_hash == cb.content_hash,
                same_size: ca.size == cb.size,
                same_times: ca.created == cb.created && ca.modified == cb.modified,
                same_attributes: ca.attributes == cb.attributes,
                same_path: va.path == vb.path,
            };
            if json {
                print_json(&out);
                return Ok(ExitCode::SUCCESS);
            }
            let ft = |t: Option<u64>| {
                t.and_then(filetime_local_text)
                    .unwrap_or_else(|| "-".into())
            };
            let mark = |same: bool| if same { "igual" } else { "DIFERENTE" };
            println!("Comparando v{a} e v{b} de {}", h.resolved.rel_text);
            println!("{:<14} {:<26} {:<26}", "", format!("v{a}"), format!("v{b}"));
            println!("{:<14} {:<26} {:<26}", "Backup de", when(va), when(vb));
            println!(
                "{:<14} {:<26} {:<26} {}",
                "Caminho",
                va.path,
                vb.path,
                mark(out.same_path)
            );
            println!(
                "{:<14} {:<26} {:<26} {}",
                "Tamanho",
                size_text(ca.size),
                size_text(cb.size),
                mark(out.same_size)
            );
            println!(
                "{:<14} {:<26} {:<26} {}",
                "Conteúdo",
                ca.content_hash.as_deref().map_or("-", short),
                cb.content_hash.as_deref().map_or("-", short),
                mark(out.same_content)
            );
            println!(
                "{:<14} {:<26} {:<26}",
                "Criado em",
                ft(ca.created),
                ft(cb.created)
            );
            println!(
                "{:<14} {:<26} {:<26} {}",
                "Modificado em",
                ft(ca.modified),
                ft(cb.modified),
                mark(out.same_times)
            );
            println!(
                "{:<14} {:<26} {:<26} {}",
                "Atributos",
                attrs_text(ca.attributes),
                attrs_text(cb.attributes),
                mark(out.same_attributes)
            );
            println!(
                "Conteúdo comparado pelo BLAKE3 do backup (igual/diferente). Ver as diferenças linha a linha fica para a interface."
            );
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn day(d: &str, end: bool, flag: &str) -> Result<String, (&'static str, String)> {
    local_day_to_utc_text(d, end).ok_or((
        "history.date",
        format!("{flag}: data inválida \"{d}\" (use AAAA-MM-DD)"),
    ))
}

fn print_origin(r: &ResolvedPath) {
    let l = &r.line;
    let origin = l
        .source_path
        .clone()
        .or_else(|| l.source_label.as_ref().map(|n| format!("pasta \"{n}\"")))
        .unwrap_or_else(|| "arquivos soltos".into());
    println!(
        "Origem: {origin} ({} backup(s) de {} a {})",
        l.snapshots,
        utc_text_local(&l.first_at),
        utc_text_local(&l.last_at)
    );
    for o in &r.other_lines {
        println!(
            "Atenção: também há {} backup(s) de OUTRA pasta que já esteve neste caminho ({} a {}); não aparecem abaixo, mas continuam guardados: use `snapshot list` e `restore <snapshot> --path`.",
            o.snapshots,
            utc_text_local(&o.first_at),
            utc_text_local(&o.last_at)
        );
    }
}
