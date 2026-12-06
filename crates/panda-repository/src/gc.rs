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

        // 3. Objetos e manifests sem uso.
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
