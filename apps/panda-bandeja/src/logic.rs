//! O que a bandeja decide, sem janela: ler o resumo do serviço, escolher o
//! que avisar e lembrar o que já foi avisado (testável).

use serde::Deserialize;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

/// Gravidade (a mesma do `agente resumo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Level {
    Ok,
    Info,
    Atencao,
    Alerta,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    pub id: String,
    pub nivel: Level,
    pub titulo: String,
    pub texto: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub nivel: Level,
    pub linhas: Vec<String>,
    pub avisos: Vec<Notice>,
}

/// Resultado de uma consulta ao serviço.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Poll {
    Summary(Summary),
    /// O serviço não está instalado: a bandeja fecha.
    NotInstalled,
    /// Este usuário não é o dono do serviço: a bandeja fecha.
    NotOwner,
    /// Serviço parado, pipe que não é do serviço ou outro erro.
    Problem {
        id: &'static str,
        text: String,
    },
}

/// Interpreta o código do erro do cliente.
pub fn poll_from_error(code: &str, text: String) -> Poll {
    match code {
        "agent.not_installed" => Poll::NotInstalled,
        "agent.not_owner" => Poll::NotOwner,
        "agent.not_running" => Poll::Problem {
            id: "servico:parado",
            text: "O serviço do PANDA BACKUP não está rodando: o backup contínuo está parado."
                .into(),
        },
        "agent.untrusted_server" => Poll::Problem {
            id: "servico:impostor",
            text: "O canal do serviço não pertence ao serviço do PANDA BACKUP; a bandeja não falou com ele."
                .into(),
        },
        _ => Poll::Problem {
            id: "servico:erro",
            text,
        },
    }
}

/// Lê a saída JSON de `agente resumo`.
pub fn parse_summary(stdout: &str) -> Result<Summary, String> {
    serde_json::from_str(stdout.trim()).map_err(|e| format!("resumo ilegível: {e}"))
}

/// Avisos já mostrados (guardados entre sessões, para não repetir).
#[derive(Debug, Default)]
pub struct Seen {
    ids: VecDeque<String>,
    path: Option<PathBuf>,
}

/// Quantos ids guardar (os mais antigos saem).
pub const SEEN_MAX: usize = 1000;

#[derive(serde::Serialize, Deserialize)]
struct SeenFile {
    vistos: Vec<String>,
}

impl Seen {
    /// Carrega de `path` (arquivo ausente ou ilegível = nada visto).
    pub fn load(path: Option<PathBuf>) -> Self {
        let ids = path
            .as_deref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice::<SeenFile>(&b).ok())
            .map(|f| f.vistos.into_iter().collect())
            .unwrap_or_default();
        Self { ids, path }
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids.iter().any(|s| s == id)
    }

    pub fn insert(&mut self, id: &str) {
        if self.contains(id) {
            return;
        }
        self.ids.push_back(id.to_owned());
        while self.ids.len() > SEEN_MAX {
            self.ids.pop_front();
        }
    }

    /// Esquece um id (ex.: o serviço voltou: se parar de novo, avisa).
    pub fn remove(&mut self, id: &str) {
        self.ids.retain(|s| s != id);
    }

    /// Grava (falha não impede a bandeja: no pior caso, um aviso repete).
    pub fn save(&self) -> Result<(), String> {
        let Some(p) = &self.path else { return Ok(()) };
        let body = serde_json::to_vec(&SeenFile {
            vistos: self.ids.iter().cloned().collect(),
        })
        .map_err(|e| e.to_string())?;
        panda_fs_windows::atomic::write_replace(p, &body).map_err(|e| e.to_string())
    }
}

/// O que mostrar agora: os avisos novos (que não são só informação já
/// vista), o mais grave primeiro. Marca todos como vistos.
pub fn take_new(summary: &Summary, seen: &mut Seen) -> Vec<Notice> {
    let mut new: Vec<Notice> = summary
        .avisos
        .iter()
        .filter(|a| !seen.contains(&a.id))
        .cloned()
        .collect();
    for a in &new {
        seen.insert(&a.id);
    }
    new.sort_by_key(|a| std::cmp::Reverse(a.nivel));
    new
}

/// Arquivo dos avisos vistos: na pasta de dados do usuário, se existir.
pub fn seen_path(user_root: &Path) -> Option<PathBuf> {
    user_root.is_dir().then(|| user_root.join("bandeja.json"))
}

/// Texto da dica do ícone (até 127 caracteres).
pub fn tooltip(level: Level) -> &'static str {
    match level {
        Level::Ok | Level::Info => "PANDA BACKUP: tudo certo",
        Level::Atencao => "PANDA BACKUP: precisa de atenção",
        Level::Alerta => "PANDA BACKUP: ALERTA",
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn notice(id: &str, nivel: Level) -> Notice {
        Notice {
            id: id.into(),
            nivel,
            titulo: "t".into(),
            texto: "x".into(),
        }
    }

    #[test]
    fn the_summary_of_the_cli_is_understood() {
        let s = parse_summary(
            r#"{"nivel":"atencao","linhas":["a"],"avisos":[{"id":"x","nivel":"alerta","titulo":"T","texto":"X"}]}"#,
        )
        .unwrap();
        assert_eq!(s.nivel, Level::Atencao);
        assert_eq!(s.avisos[0].nivel, Level::Alerta);
        assert!(parse_summary("lixo").is_err());
    }

    #[test]
    fn notices_are_shown_once_even_after_a_new_login() {
        let dir = tempfile::tempdir().unwrap();
        let path = seen_path(dir.path()).unwrap();
        let s = Summary {
            nivel: Level::Alerta,
            linhas: vec![],
            avisos: vec![notice("a", Level::Atencao), notice("b", Level::Alerta)],
        };
        let mut seen = Seen::load(Some(path.clone()));
        let first = take_new(&s, &mut seen);
        // O mais grave primeiro.
        assert_eq!(
            first.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            ["b", "a"]
        );
        assert!(take_new(&s, &mut seen).is_empty());
        seen.save().unwrap();
        let mut again = Seen::load(Some(path));
        assert!(take_new(&s, &mut again).is_empty());
        again.remove("a");
        assert_eq!(take_new(&s, &mut again).len(), 1);
    }

    #[test]
    fn the_seen_list_has_a_limit_and_a_missing_folder_means_memory_only() {
        let mut seen = Seen::load(None);
        for i in 0..(SEEN_MAX + 10) {
            seen.insert(&i.to_string());
        }
        assert!(!seen.contains("0"));
        assert!(seen.contains(&(SEEN_MAX + 9).to_string()));
        assert!(seen.save().is_ok());
        assert_eq!(seen_path(Path::new(r"C:\nao\existe\mesmo")), None);
    }

    #[test]
    fn errors_of_the_client_decide_whether_the_tray_stays() {
        assert_eq!(
            poll_from_error("agent.not_installed", String::new()),
            Poll::NotInstalled
        );
        assert_eq!(
            poll_from_error("agent.not_owner", String::new()),
            Poll::NotOwner
        );
        assert!(matches!(
            poll_from_error("agent.not_running", String::new()),
            Poll::Problem {
                id: "servico:parado",
                ..
            }
        ));
        assert!(matches!(
            poll_from_error("agent.untrusted_server", String::new()),
            Poll::Problem {
                id: "servico:impostor",
                ..
            }
        ));
        assert!(tooltip(Level::Alerta).len() < 128);
    }
}
