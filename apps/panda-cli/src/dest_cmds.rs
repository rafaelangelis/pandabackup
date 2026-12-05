//! Destinos: cópias do repositório em outro lugar (Fase 9).

use crate::repo_cmds::open_catalog;
use crate::{CmdResult, cat_err, print_json};
use clap::Subcommand;
use panda_catalog::{Catalog, DestinationRecord, SendResult};
use panda_engine::EngineError;
use panda_engine::destination::{self, CopyCheck, SendReport};
use panda_fs_windows::AppDirs;
use panda_fs_windows::medium::Medium;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Subcommand, Debug)]
pub enum DestCmd {
    /// Cadastra uma pasta (disco local, removível ou de rede) para receber
    /// uma cópia do repositório. Nada é enviado no cadastro.
    Adicionar {
        /// Pasta do repositório.
        repo: PathBuf,
        /// Pasta da cópia: vazia ou inexistente (a pasta acima dela precisa
        /// existir). Ex.: E:\PandaCopia ou \\servidor\backup\panda.
        #[arg(long, value_name = "PASTA")]
        pasta: PathBuf,
    },
    /// Lista os destinos e o resultado do último envio.
    Listar {
        /// Só os deste repositório.
        repo: Option<PathBuf>,
    },
    /// Envia para o destino o que falta na cópia (retoma envio
    /// interrompido). Não precisa da senha: os arquivos vão cifrados.
    Enviar {
        /// Destino (identificador, começo dele ou a pasta).
        destino: String,
    },
    /// Confere a cópia. Sem senha: relê cada arquivo da cópia e confere a
    /// integridade (BLAKE3), mais o que falta enviar. Completa: abre a
    /// cópia com a senha e decifra tudo. Código de saída 2 se houver
    /// problema.
    Verificar {
        destino: String,
        #[arg(long)]
        completo: bool,
    },
    /// Remove só o cadastro. A cópia no destino NÃO é apagada.
    Remover { destino: String },
}

fn eng_err(e: EngineError) -> (&'static str, String) {
    (e.code(), e.to_string())
}

/// Destino pelo identificador, pelo começo dele (único, 4+ caracteres) ou
/// pela pasta.
pub(crate) fn resolve(cat: &Catalog, s: &str) -> Result<DestinationRecord, (&'static str, String)> {
    let all = cat.destinations(None).map_err(cat_err)?;
    if let Some(d) = all.iter().find(|d| d.id == s) {
        return Ok(d.clone());
    }
    let abs = std::path::absolute(s)
        .ok()
        .map(|p| p.to_string_lossy().to_lowercase());
    if let Some(d) = all
        .iter()
        .find(|d| Some(d.location.to_lowercase()) == abs || d.location.eq_ignore_ascii_case(s))
    {
        return Ok(d.clone());
    }
    let by_prefix: Vec<_> = all
        .iter()
        .filter(|d| s.len() >= 4 && d.id.starts_with(s))
        .collect();
    match by_prefix.as_slice() {
        [d] => Ok((*d).clone()),
        [] => Err((
            "destination.unknown",
            format!("destino \"{s}\" não cadastrado; veja `destino listar`"),
        )),
        _ => Err((
            "destination.ambiguous",
            format!("\"{s}\" é o começo de mais de um destino; use mais caracteres"),
        )),
    }
}

pub fn run(json: bool, dirs: &AppDirs, cmd: &DestCmd) -> CmdResult {
    let cat = open_catalog(dirs)?;
    match cmd {
        DestCmd::Adicionar { repo, pasta } => add(json, &cat, repo, pasta),
        DestCmd::Listar { repo } => list(json, &cat, repo.as_deref()),
        DestCmd::Enviar { destino } => send(json, &cat, destino),
        DestCmd::Verificar { destino, completo } => verify(json, &cat, destino, *completo),
        DestCmd::Remover { destino } => {
            let d = resolve(&cat, destino)?;
            destination::remove_destination(&cat, &d.id).map_err(eng_err)?;
            if json {
                print_json(&serde_json::json!({ "removed": d.id }));
            } else {
                println!("Cadastro do destino {} removido.", d.id);
                println!("A cópia em {} NÃO foi apagada.", d.location);
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn medium_label(m: &str) -> &'static str {
    Medium::from_name(m).map_or("?", Medium::label)
}

fn add(json: bool, cat: &Catalog, repo: &Path, pasta: &Path) -> CmdResult {
    let d = destination::add_destination(cat, repo, pasta).map_err(eng_err)?;
    if json {
        print_json(&d);
        return Ok(ExitCode::SUCCESS);
    }
    println!("Destino cadastrado: {}", d.id);
    println!("  Pasta: {} ({})", d.location, medium_label(&d.medium));
    if let Ok(h) = panda_repository::Repository::probe(repo)
        && !h.is_encrypted()
    {
        println!("{}", panda_engine::warning_for(h.format_version));
        println!("A cópia também ficará SEM criptografia.");
    }
    if d.medium == "fixed" {
        println!(
            "Atenção: a pasta fica num disco fixo. Se for o mesmo disco do repositório, a cópia não protege contra a perda do disco."
        );
    }
    println!(
        "Nada foi enviado ainda. Para enviar: pandabackup-cli destino enviar {}",
        short(&d.id)
    );
    Ok(ExitCode::SUCCESS)
}

fn short(id: &str) -> &str {
    &id[..8.min(id.len())]
}

fn list(json: bool, cat: &Catalog, repo: Option<&Path>) -> CmdResult {
    let repo_id = match repo {
        Some(p) => Some(
            panda_repository::Repository::probe(p)
                .map_err(|e| (e.code(), e.to_string()))?
                .repository_id,
        ),
        None => None,
    };
    let all = cat.destinations(repo_id.as_deref()).map_err(cat_err)?;
    if json {
        print_json(&all);
        return Ok(ExitCode::SUCCESS);
    }
    if all.is_empty() {
        println!("Nenhum destino cadastrado.");
        return Ok(ExitCode::SUCCESS);
    }
    for d in &all {
        println!(
            "{}  {}  ({})",
            short(&d.id),
            d.location,
            medium_label(&d.medium)
        );
        let last = match d.last_result {
            None => "nunca enviado".to_owned(),
            Some(SendResult::Ok) => "último envio completo".to_owned(),
            Some(SendResult::Partial) => format!(
                "último envio INTERROMPIDO ({}); o próximo continua",
                d.last_code.as_deref().unwrap_or("?")
            ),
            Some(SendResult::Failed) => format!(
                "último envio com PROBLEMA ({})",
                d.last_code.as_deref().unwrap_or("?")
            ),
        };
        let when = d
            .last_attempt_at
            .as_deref()
            .map(panda_fs_windows::localtime::utc_text_local)
            .unwrap_or_default();
        println!("    {last} {when}");
        if let (Some(ok), Some(n)) = (&d.last_success_at, d.snapshots_on_copy) {
            println!(
                "    cópia completa em {}: {n} snapshot(s)",
                panda_fs_windows::localtime::utc_text_local(ok)
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn print_send(r: &SendReport) {
    println!(
        "Destino {} ({}): {} arquivo(s) enviado(s) ({} bytes), {} já estavam lá, {} snapshot(s) novo(s).",
        r.location,
        medium_label(r.medium),
        r.files_sent,
        r.bytes_sent,
        r.files_already_there,
        r.commits_sent
    );
    if r.keys_replaced > 0 {
        println!(
            "Chaves atualizadas na cópia ({}): a senha atual vale lá também; a antiga deixou de valer.",
            r.keys_replaced
        );
    }
    if r.temps_cleaned > 0 {
        println!(
            "{} temporário(s) de envio interrompido apagado(s) no destino.",
            r.temps_cleaned
        );
    }
    for p in &r.problems {
        println!("PROBLEMA ({}): {}: {}", p.code, p.file, p.detail);
    }
    if !r.problems.is_empty() {
        println!(
            "Por causa dos problemas, nenhum snapshot novo foi publicado na cópia (ela continua válida com os anteriores)."
        );
    }
    if !r.snapshots_only_on_copy.is_empty() {
        println!(
            "Aviso: {} snapshot(s) existem só na cópia (feitos direto nela?). Foram mantidos.",
            r.snapshots_only_on_copy.len()
        );
    }
    if !r.foreign_local.is_empty() {
        println!(
            "Aviso: {} item(ns) estranho(s) no repositório não foram enviados: {}",
            r.foreign_local.len(),
            r.foreign_local
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    match r.result {
        SendResult::Ok => println!(
            "Cópia completa: {} snapshot(s) na cópia.",
            r.snapshots_on_copy
        ),
        SendResult::Partial => {
            println!("Envio INTERROMPIDO; o próximo envio continua de onde parou.")
        }
        SendResult::Failed => {}
    }
}

fn send(json: bool, cat: &Catalog, s: &str) -> CmdResult {
    let d = resolve(cat, s)?;
    match destination::send(cat, &d.id) {
        Ok(r) => {
            if json {
                print_json(&r);
            } else {
                print_send(&r);
            }
            Ok(if r.result == SendResult::Ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            })
        }
        Err(f) => {
            if json {
                print_json(&f.report);
            } else if f.report.files_sent > 0 || f.report.keys_replaced > 0 {
                print_send(&f.report);
            }
            let mut msg = f.error.to_string();
            if f.error.code() == "destination.unavailable" {
                msg.push_str(
                    ". Conecte o disco ou a rede e envie de novo: o envio continua de onde parou",
                );
            }
            Err((f.error.code(), msg))
        }
    }
}

fn verify(json: bool, cat: &Catalog, s: &str, full: bool) -> CmdResult {
    let d = resolve(cat, s)?;
    let creds = if full {
        Some(crate::secrets::credentials_for(Path::new(&d.location))?)
    } else {
        None
    };
    let c = destination::verify_copy(cat, &d.id, creds.as_ref()).map_err(eng_err)?;
    if json {
        print_json(&c);
    } else {
        print_check(&c);
    }
    Ok(if c.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

fn print_check(c: &CopyCheck) {
    println!(
        "Cópia em {}: {} snapshot(s).",
        c.location, c.snapshots_on_copy
    );
    if c.not_yet_sent.is_empty() && c.keys_outdated.is_empty() {
        println!("Nada pendente: tudo o que existe no repositório está na cópia.");
    }
    if !c.not_yet_sent.is_empty() {
        println!(
            "{} arquivo(s) ainda não enviado(s) (o próximo envio manda).",
            c.not_yet_sent.len()
        );
    }
    if !c.keys_outdated.is_empty() {
        println!(
            "{} chave(s) da cópia diferente(s) das do original (senha trocada?): o próximo envio atualiza.",
            c.keys_outdated.len()
        );
    }
    for f in &c.size_mismatch {
        println!("PROBLEMA: {f} está na cópia com tamanho diferente (alterado ou corrompido).");
    }
    for f in &c.corrupt {
        println!(
            "PROBLEMA: {f} está corrompido ou foi alterado na cópia (o conteúdo não confere)."
        );
    }
    if !c.snapshots_only_on_copy.is_empty() {
        println!(
            "Aviso: {} snapshot(s) existem só na cópia.",
            c.snapshots_only_on_copy.len()
        );
    }
    match &c.full {
        None => println!(
            "Conferência sem senha: cada arquivo relido e conferido (BLAKE3), sem decifrar. Use --completo para decifrar tudo."
        ),
        Some(v) => {
            let bad: usize = v
                .snapshots
                .iter()
                .filter(|s| !s.problems.is_empty())
                .count();
            println!(
                "Conferência completa: {} snapshot(s) relidos e decifrados, {} com problema, {} problema(s) gerais.",
                v.snapshots.len(),
                bad,
                v.problems.len()
            );
            for s in v.snapshots.iter().filter(|s| !s.problems.is_empty()) {
                for p in s.problems.iter().take(3) {
                    println!("  {}: {} {}", s.snapshot_id, p.code, p.detail);
                }
            }
            for p in v.problems.iter().take(5) {
                println!("  {} {}", p.code, p.detail);
            }
        }
    }
    println!(
        "{}",
        if c.is_ok() {
            "Resultado: cópia íntegra."
        } else {
            "Resultado: a cópia TEM PROBLEMAS."
        }
    );
}
