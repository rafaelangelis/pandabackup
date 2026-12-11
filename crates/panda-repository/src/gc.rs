//! Coleta de lixo **real** (Fase 10).
//!
//! Apaga os registros de commit pedidos (o snapshot deixa de existir no
//! instante em que o commit some, como nasceu no instante em que ele foi
//! publicado) e depois os objetos e manifests que nenhum snapshot restante
//! usa. Tudo sob o lock do repositório (`&mut self`): nenhum backup grava
//! enquanto isso.
//!
//! Antes de apagar **qualquer coisa**, cada snapshot que fica é lido por
//! inteiro (commit e manifest). Se algum não puder ser lido, não se sabe o
//! que ele usa, e nada é apagado — nem os commits pedidos. O mesmo vale
//! para operação interrompida sem resolução (journal) e nome inesperado em
//! `commits\`.
//!
//! Queda no meio: cada arquivo some de uma vez (NTFS). Os commits pedidos
//! são apagados antes de qualquer objeto, e um objeto só é apagado se
//! nenhum commit restante o usa; a próxima coleta recalcula tudo e apaga o
//! que tiver sobrado. Nunca sobra um commit apontando para objeto apagado.
//!
//! Só arquivos com nome do padrão do repositório são apagados; qualquer
//! outro é listado e deixado onde está.
//!
//! Formato 4 (Fase 14b): a unidade apagada é o **pacote**. Um pacote sai
//! quando nenhum pedaço dele é usado (ou quando não está no índice: sobra
//! de backup interrompido). Pacote com pedaços em uso é **reempacotado**
//! (Fase 14c) quando pelo menos 25% dele não é usado, ou quando é pequeno
//! (menos de 1/4 do tamanho alvo) e há outros pequenos para juntar: cada
//! pedaço em uso é conferido com a chave e copiado byte a byte (o mesmo
//! envelope) para pacotes novos, publicados como os do backup (releitura
//! antes do nome). Ordem: pacotes novos → índice novo, sem os que saem e
//! com os novos (gravado e relido) → índices antigos apagados → pacotes
//! apagados. Queda no meio: pacote fora do índice (a próxima coleta apaga
//! depois de conferir que cada pedaço em uso dele está num pacote do
//! índice) ou o mesmo pacote em dois índices; nunca um pedaço em uso sem
//! índice. Nos relatórios, "objetos" são os pacotes.

use crate::envelope::Id;
use crate::fault::FaultPoint;
use crate::verify::VerifyLevel;
use crate::{RepoError, Repository, format, list_names};
use serde::Serialize;
use std::collections::HashSet;
#[cfg(test)]
use std::path::Path;

/// O que uma coleta de lixo apagou.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GcRun {
    /// Snapshots cujo registro de commit foi apagado agora.
    pub removed_snapshots: Vec<String>,
    /// Pedidos cujo registro já não existia (ex.: coleta anterior caiu
    /// depois de apagá-lo).
    pub already_absent: Vec<String>,
    /// Snapshots que continuam no repositório.
    pub remaining_snapshots: u64,
    /// Objetos e manifests apagados, com o tamanho que tinham no disco.
    pub deleted_objects: u64,
    pub deleted_object_bytes: u64,
    pub deleted_manifests: u64,
    pub deleted_manifest_bytes: u64,
    /// Objetos que continuam (usados por algum snapshot).
    pub kept_objects: u64,
    /// Arquivos com nome fora do padrão: nunca apagados.
    pub unexpected_files: Vec<String>,
    /// Formato 4: pacotes reempacotados (já contados em `deleted_objects`),
    /// pedaços em uso copiados e o tamanho dos pacotes novos gravados
    /// (espaço liberado = apagado − isto).
    pub repacked_packs: u64,
    pub repacked_chunks: u64,
    pub repacked_bytes: u64,
}

impl GcRun {
    /// Espaço que a coleta liberou de fato (o reempacotamento grava
    /// pacotes novos com o que ainda é usado).
    pub fn freed_bytes(&self) -> u64 {
        (self.deleted_object_bytes + self.deleted_manifest_bytes)
            .saturating_sub(self.repacked_bytes)
    }
}

#[cfg(test)]
thread_local! {
    /// Testes: chamado depois de apagar os commits e antes de reconferir a
    /// lista (simula alguém publicando apesar do lock).
    pub(crate) static AFTER_COMMITS_REMOVED: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
}

/// O snapshot não pôde ser lido por inteiro: não se sabe o que ele usa.
pub(crate) fn unreadable(check: &crate::SnapshotCheck) -> bool {
    check
        .problems
        .iter()
        .any(|p| p.code.starts_with("commit.") || p.code.starts_with("manifest."))
}

fn delete(path: &std::path::Path) -> Result<(), RepoError> {
    std::fs::remove_file(path).map_err(|e| RepoError::io("apagar arquivo", e))
}

impl Repository {
    /// Apaga os snapshots `forget` e tudo o que nenhum snapshot restante usa.
    /// Ver a documentação do módulo.
    pub fn collect_garbage(&mut self, forget: &[String]) -> Result<GcRun, RepoError> {
        let mut run = GcRun::default();
        let mut forget_set = HashSet::new();
        for id in forget {
            if !format::is_canonical_uuid(id) {
                return Err(RepoError::InvalidSnapshotId);
            }
            forget_set.insert(id.as_str());
        }

        // 1. Conferências: nada é apagado se alguma falhar.
        let mut blocked = Vec::new();
        let (names, unexpected) = self.commit_names()?;
        for u in unexpected {
            blocked.push(format!("arquivo inesperado em {u}"));
        }
        let journals = list_names(&self.paths.journal)?;
        if !journals.is_empty() {
            blocked.push(format!(
                "{} operação(ões) interrompida(s) sem resolução",
                journals.len()
            ));
        }
        blocked.extend(self.index_blocks_gc());
        let mut refs = HashSet::new();
        let mut mrefs = HashSet::new();
        let mut remaining: Vec<&String> = Vec::new();
        for n in &names {
            if forget_set.contains(n.as_str()) {
                continue;
            }
            remaining.push(n);
            let check = self.check_snapshot(n, VerifyLevel::Quick, &mut refs, &mut mrefs);
            if unreadable(&check) {
                blocked.push(format!(
                    "o snapshot {n} não pôde ser lido por inteiro; não se sabe o que ele usa"
                ));
            }
        }
        if !blocked.is_empty() {
            return Err(RepoError::GcBlocked(blocked.join("; ")));
        }
        run.remaining_snapshots = remaining.len() as u64;

        let expected: Vec<String> = remaining.into_iter().cloned().collect();
        if let Err(e) = self.delete_unused(forget, &refs, &mrefs, &expected, &mut run) {
            if run.removed_snapshots.is_empty()
                && run.deleted_objects == 0
                && run.deleted_manifests == 0
            {
                // Nada foi apagado: o erro original diz a verdade.
                return Err(e);
            }
            tracing::warn!(
                code = e.code(),
                removed = run.removed_snapshots.len(),
                objects = run.deleted_objects,
                "coleta de lixo interrompida"
            );
            return Err(RepoError::GcInterrupted {
                removed: run.removed_snapshots,
                cause: e.code(),
                // Sem o "nada foi apagado" do bloqueio: algo já foi.
                detail: match &e {
                    RepoError::GcBlocked(reason) => reason.clone(),
                    other => other.to_string(),
                },
            });
        }
        tracing::info!(
            removed = run.removed_snapshots.len(),
            remaining = run.remaining_snapshots,
            objects = run.deleted_objects,
            object_bytes = run.deleted_object_bytes,
            manifests = run.deleted_manifests,
            "coleta de lixo concluída"
        );
        Ok(run)
    }

    /// Passos 2 e 3: commits que saem, reconferência, dados sem uso. Os
    /// contadores de `run` dizem até onde foi.
    fn delete_unused(
        &mut self,
        forget: &[String],
        refs: &HashSet<Id>,
        mrefs: &HashSet<Id>,
        expected: &[String],
        run: &mut GcRun,
    ) -> Result<(), RepoError> {
        // 2. Os snapshots pedidos deixam de existir.
        for id in forget {
            let path = self.paths.commit(id);
            if path.exists() {
                delete(&path)?;
                run.removed_snapshots.push(id.clone());
                self.faults.hit(FaultPoint::GcCommitRemoved)?;
            } else {
                run.already_absent.push(id.clone());
            }
        }
        #[cfg(test)]
        if let Some(hook) = AFTER_COMMITS_REMOVED.with(std::cell::Cell::get) {
            hook(&self.paths.root);
        }
        // Sob o lock ninguém publica; se ainda assim a lista mudou, para
        // antes de apagar dados.
        let (now, _) = self.commit_names()?;
        if now != expected {
            return Err(RepoError::GcBlocked(
                "os registros de commit mudaram durante a coleta".into(),
            ));
        }

        // 3. Objetos (formato 4: pacotes) e manifests sem uso.
        if self.packs().is_some() {
            self.delete_unused_packs(refs, run)?;
            return self.delete_unused_manifests(mrefs, run);
        }
        let scan = self.scan_objects()?;
        run.unexpected_files = scan.unexpected;
        for (id, len) in scan.objects {
            if refs.contains(&id) {
                run.kept_objects += 1;
                continue;
            }
            delete(&self.paths.object(id))?;
            run.deleted_objects += 1;
            run.deleted_object_bytes += len;
            self.faults.hit(FaultPoint::GcObjectRemoved)?;
        }
        self.delete_unused_manifests(mrefs, run)
    }

    fn delete_unused_manifests(
        &mut self,
        mrefs: &HashSet<Id>,
        run: &mut GcRun,
    ) -> Result<(), RepoError> {
        let (manifests, unexpected) = self.scan_manifests()?;
        run.unexpected_files.extend(unexpected);
        for (id, len) in manifests {
            if mrefs.contains(&id) {
                continue;
            }
            delete(&self.paths.manifest(id))?;
            run.deleted_manifests += 1;
            run.deleted_manifest_bytes += len;
            self.faults.hit(FaultPoint::GcManifestRemoved)?;
        }
        Ok(())
    }
}

/// Formato 4: pacotes que ficam (algum pedaço em uso) e que saem (id,
/// tamanho no disco): do índice sem nenhum pedaço em uso, ou no disco fora
/// do índice.
pub(crate) struct PackPlan {
    pub(crate) keep: Vec<crate::pack::PackMeta>,
    pub(crate) drop_indexed: Vec<(Id, u64)>,
    pub(crate) drop_orphans: Vec<(Id, u64)>,
    pub(crate) unexpected: Vec<String>,
    /// Pacotes no disco (id → tamanho).
    pub(crate) on_disk: std::collections::HashMap<Id, u64>,
}

/// Resultado do reempacotamento: pacotes substituídos (id, tamanho) e os
/// pacotes novos.
type Repacked = (Vec<(Id, u64)>, Vec<crate::pack::PackMeta>);

/// Reempacota quando pelo menos isto do pacote não é usado (1/4).
const REPACK_UNUSED_QUARTERS: u64 = 1;

impl Repository {
    pub(crate) fn pack_plan(&self, refs: &HashSet<Id>) -> Result<PackPlan, RepoError> {
        let scan = self.scan_packs()?;
        let (_, mut unexpected) = self.scan_index_files()?;
        unexpected.extend(scan.unexpected);
        let on_disk: std::collections::HashMap<Id, u64> = scan.packs.iter().copied().collect();
        let mut plan = PackPlan {
            keep: Vec::new(),
            drop_indexed: Vec::new(),
            drop_orphans: Vec::new(),
            unexpected,
            on_disk: on_disk.clone(),
        };
        let Some(store) = self.packs() else {
            return Ok(plan);
        };
        for meta in &store.index.packs {
            if meta.entries.iter().any(|e| refs.contains(&e.id)) {
                plan.keep.push(meta.clone());
            } else if let Some(&len) = on_disk.get(&meta.id) {
                plan.drop_indexed.push((meta.id, len));
            } else {
                // Já sumiu do disco: só sai do índice.
                plan.drop_indexed.push((meta.id, 0));
            }
        }
        for (id, len) in scan.packs {
            if store.index.contains_pack(id) {
                continue;
            }
            // Fora do índice: só sai se o próprio índice do pacote (lido e
            // autenticado) mostra que cada pedaço dele em uso também está
            // num pacote do índice que existe no disco (cópia de um pacote
            // que caiu antes de ser indexado). Um índice perdido nunca faz
            // a coleta apagar dados em uso.
            let label = format!("{}\\{id}", crate::pack::PACKS_DIR);
            match crate::read_file(&self.pack_path(id), crate::pack::MAX_PACK_BYTES, "pacote")
                .and_then(|b| self.open_pack(id, &b))
            {
                // A outra cópia é conferida com a chave (revisão R45): um
                // arquivo com o nome certo mas estragado ou plantado não
                // conta como cópia.
                Ok(entries)
                    if entries.iter().all(|e| {
                        !refs.contains(&e.id)
                            || (store
                                .index
                                .locate(e.id)
                                .is_some_and(|(m, _)| on_disk.contains_key(&m.id))
                                && self.check_packed_chunk(e.id).is_ok())
                    }) =>
                {
                    plan.drop_orphans.push((id, len));
                }
                Ok(_) => plan.unexpected.push(format!(
                    "{label} (fora do índice, com pedaços em uso: refaça o índice)"
                )),
                Err(e @ (RepoError::Io { .. } | RepoError::Fs(_))) => return Err(e),
                Err(e) => plan
                    .unexpected
                    .push(format!("{label} (fora do índice e não confere: {e})")),
            }
        }
        Ok(plan)
    }

    /// Formato 4: índice com arquivos que não puderam ser usados impede a
    /// coleta (não se sabe onde estão os pedaços deles).
    pub(crate) fn index_blocks_gc(&self) -> Option<String> {
        let problems = self.packs().map_or(0, |s| s.index.problems.len());
        (problems > 0).then(|| {
            format!(
                "{problems} arquivo(s) do índice do repositório não puderam ser usados; refaça o índice (repo indice --refazer)"
            )
        })
    }

    fn delete_unused_packs(
        &mut self,
        refs: &HashSet<Id>,
        run: &mut GcRun,
    ) -> Result<(), RepoError> {
        let plan = self.pack_plan(refs)?;
        run.unexpected_files = plan.unexpected;
        let mut keep = plan.keep;
        let mut drop = plan.drop_indexed;
        let candidates = self.repack_candidates(&keep, refs, &plan.on_disk);
        if !candidates.is_empty() {
            let (replaced, new) = self.repack(&candidates, refs, &plan.on_disk, run)?;
            keep.retain(|m| !replaced.iter().any(|(id, _)| *id == m.id));
            keep.extend(new);
            run.repacked_packs = replaced.len() as u64;
            drop.extend(replaced);
        }
        run.kept_objects = keep.len() as u64;
        if !drop.is_empty() {
            self.replace_index(&keep)?;
        }
        for (id, len) in drop.into_iter().chain(plan.drop_orphans) {
            let path = self.pack_path(id);
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(RepoError::io("apagar pacote", e)),
            }
            run.deleted_objects += 1;
            run.deleted_object_bytes += len;
            self.faults.hit(FaultPoint::GcObjectRemoved)?;
        }
        self.reload_index()
    }
}

impl Repository {
    /// Pacotes em uso que valem reempacotar: pelo menos 1/4 sem uso, ou
    /// pequenos (menos de 1/4 do alvo) que juntos passam do limite. Pacote que
    /// sumiu do disco fica de fora (a verificação acusa).
    pub(crate) fn repack_candidates(
        &self,
        keep: &[crate::pack::PackMeta],
        refs: &HashSet<Id>,
        on_disk: &std::collections::HashMap<Id, u64>,
    ) -> Vec<Id> {
        let Some(store) = self.packs() else {
            return Vec::new();
        };
        let small = self.pack_target() / 4;
        let mut wasteful = Vec::new();
        let mut smalls = Vec::new();
        for meta in keep {
            let Some(&size) = on_disk.get(&meta.id) else {
                continue;
            };
            let total: u64 = meta.entries.iter().map(|e| u64::from(e.len)).sum();
            let live: u64 = meta
                .entries
                .iter()
                .filter(|e| {
                    refs.contains(&e.id)
                        && store
                            .index
                            .locate(e.id)
                            .is_some_and(|(m, w)| m.id == meta.id && w.offset == e.offset)
                })
                .map(|e| u64::from(e.len))
                .sum();
            if (total - live) * 4 >= total * REPACK_UNUSED_QUARTERS && total > 0 {
                wasteful.push(meta.id);
            } else if size < small {
                smalls.push(meta.id);
            }
        }
        // Pequenos só se juntam quando somam pelo menos o limite: o pacote
        // novo já não é pequeno e não volta a ser copiado na coleta
        // seguinte (as cópias em destinos guardam todo pacote enviado).
        let small_total: u64 = smalls.iter().filter_map(|id| on_disk.get(id)).sum();
        if smalls.len() >= 2 && small_total >= small {
            wasteful.extend(smalls);
        }
        wasteful
    }

    /// Copia os pedaços em uso dos pacotes `candidates` para pacotes novos
    /// (publicados e relidos). Devolve os pacotes substituídos (id,
    /// tamanho) e os novos. Um pedaço em uso só deixa de ser copiado se já
    /// está num pacote que fica e existe no disco. Pacote que não confere
    /// com a chave não é tocado (fica, com aviso).
    fn repack(
        &mut self,
        candidates: &[Id],
        refs: &HashSet<Id>,
        on_disk: &std::collections::HashMap<Id, u64>,
        run: &mut GcRun,
    ) -> Result<Repacked, RepoError> {
        if !self.building_is_empty() {
            return Err(RepoError::GcBlocked(
                "há pedaços ainda não publicados no pacote em montagem".into(),
            ));
        }
        let first_new = self.packs().map_or(0, |s| s.index.packs.len());
        let mut copied: HashSet<Id> = HashSet::new();
        let mut replaced = Vec::new();
        for &pack in candidates {
            let bytes = match crate::read_file(
                &self.pack_path(pack),
                crate::pack::MAX_PACK_BYTES,
                "pacote",
            )
            .and_then(|b| self.open_pack(pack, &b).map(|e| (b, e)))
            {
                Ok(v) => v,
                Err(e @ (RepoError::Io { .. } | RepoError::Fs(_))) => return Err(e),
                Err(e) => {
                    run.unexpected_files.push(format!(
                        "{}\\{pack} (não confere, não foi reempacotado: {e})",
                        crate::pack::PACKS_DIR
                    ));
                    continue;
                }
            };
            let (bytes, entries) = bytes;
            let Some(store) = self.packs() else {
                break;
            };
            let indexed = store
                .index
                .packs
                .iter()
                .find(|m| m.id == pack)
                .is_some_and(|m| m.entries == entries);
            if !indexed {
                run.unexpected_files.push(format!(
                    "{}\\{pack} (não confere com o índice, não foi reempacotado)",
                    crate::pack::PACKS_DIR
                ));
                continue;
            }
            let mut todo = Vec::new();
            for e in &entries {
                if !refs.contains(&e.id) || copied.contains(&e.id) {
                    continue;
                }
                // Coberto = a cópia que a leitura usa fica, existe e confere
                // com a chave (revisão R45: não basta o arquivo existir).
                let covered = store.index.locate(e.id).is_some_and(|(m, _)| {
                    m.id != pack && !candidates.contains(&m.id) && on_disk.contains_key(&m.id)
                }) && self.check_packed_chunk(e.id).is_ok();
                if !covered {
                    todo.push(*e);
                }
            }
            for e in todo {
                self.stage_envelope(e.id, &bytes[e.offset as usize..e.end() as usize])?;
                copied.insert(e.id);
                run.repacked_chunks += 1;
            }
            replaced.push((pack, on_disk.get(&pack).copied().unwrap_or(0)));
        }
        self.flush_building()?;
        let new = self.packs_since(first_new);
        run.repacked_bytes = new.iter().map(|m| m.size).sum();
        Ok((replaced, new))
    }
}
