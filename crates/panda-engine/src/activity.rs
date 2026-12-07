//! Sinais de atividade suspeita medidos durante o backup (Fase 11).
//!
//! **Heurística, não antivírus.** Nada aqui diz "ransomware": o resultado é
//! "atividade suspeita", com as contagens e exemplos que a provocaram. Os
//! sinais só são avaliados num backup incremental (com snapshot-base): o
//! primeiro backup de uma pasta é a referência.
//!
//! | Sinal | O que é medido |
//! |---|---|
//! | `type_mismatch` | arquivo de um tipo com assinatura conhecida (PDF, Office, ZIP, imagens…) cujo início não confere |
//! | `text_random` | arquivo de texto com uma janela de 4 KiB quase aleatória (≥ 7,5 bits/byte) |
//! | `new_extension` | arquivos novos de conteúdo aleatório com o mesmo sufixo acrescentado a um nome que existia (`foto.jpg.locked`), ou com uma extensão que a pasta não tinha enquanto outros tantos somem |
//! | `ransom_note` | o mesmo arquivo pequeno criado em várias pastas (só reforça os outros) |
//!
//! As amostras são o início do arquivo (até 1 KiB, para a assinatura) e três
//! janelas de 4 KiB (início, meio e fim), lidas enquanto o conteúdo passa
//! para o repositório — nenhuma leitura extra do disco. Ataques que cifram
//! só pedaços entre as janelas, ou que preservam o início de arquivos
//! binários, podem passar (documentado em docs/RISKS.md).

use panda_repository::Name;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::io::Read;

/// Bytes do início guardados para conferir a assinatura.
const HEAD_BYTES: usize = 1024;
/// Tamanho de cada janela de entropia.
const WINDOW: u64 = 4096;
/// Janela menor que isso não entra na entropia (pouco dado para medir).
const MIN_WINDOW: usize = 1024;
/// Entropia (bits/byte) a partir da qual uma janela é tratada como
/// aleatória. Texto fica abaixo de 6,5; cifrado/comprimido perto de 8.
pub const RANDOM_ENTROPY: f64 = 7.5;
/// Arquivos menores não contam para a assinatura (ex.: `~$doc.docx`, o
/// arquivo de bloqueio do Office, tem 162 bytes e não é ZIP).
const MIN_TYPED_BYTES: u64 = 1024;
/// Maior arquivo considerado "bilhete" (o mesmo arquivo em várias pastas).
const MAX_NOTE_BYTES: u64 = 64 * 1024;
/// Exemplos guardados por sinal (o catálogo também limita).
const MAX_EXAMPLES: usize = 20;
/// Limite de conteúdos distintos acompanhados para bilhetes.
const MAX_NOTE_CANDIDATES: usize = 200_000;

/// Entropia de Shannon, em bits por byte.
pub fn entropy(bytes: &[u8]) -> f64 {
    if bytes.is_empty() {
        return 0.0;
    }
    let mut counts = [0u32; 256];
    for &b in bytes {
        counts[usize::from(b)] += 1;
    }
    #[allow(clippy::cast_precision_loss)]
    let n = bytes.len() as f64;
    counts
        .iter()
        .filter(|&&c| c > 0)
        .map(|&c| {
            let p = f64::from(c) / n;
            -p * p.log2()
        })
        .sum()
}

/// Início do arquivo e as janelas de entropia, guardados durante a leitura.
#[derive(Debug, Clone, Default)]
pub struct ContentSample {
    pub head: Vec<u8>,
    windows: Vec<(u64, Vec<u8>)>,
}

impl ContentSample {
    /// Entropias das janelas com dado suficiente.
    pub fn entropies(&self) -> Vec<f64> {
        self.windows
            .iter()
            .filter(|(_, w)| w.len() >= MIN_WINDOW)
            .map(|(_, w)| entropy(w))
            .collect()
    }
}

/// Leitor que repassa o conteúdo e guarda as amostras.
pub struct Sampler<'a> {
    inner: &'a mut dyn Read,
    pos: u64,
    sample: ContentSample,
}

impl std::fmt::Debug for Sampler<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sampler")
            .field("pos", &self.pos)
            .finish_non_exhaustive()
    }
}

impl<'a> Sampler<'a> {
    /// `len` = tamanho esperado (posição das janelas do meio e do fim).
    pub fn new(inner: &'a mut dyn Read, len: u64) -> Self {
        let mut starts = vec![
            0,
            (len / 2).saturating_sub(WINDOW / 2),
            len.saturating_sub(WINDOW),
        ];
        starts.sort_unstable();
        starts.dedup();
        // Janelas que se sobrepõem a uma anterior não acrescentam nada.
        let mut windows: Vec<(u64, Vec<u8>)> = Vec::new();
        for s in starts {
            if windows.last().is_none_or(|(p, _)| s >= p + WINDOW) {
                windows.push((s, Vec::new()));
            }
        }
        Self {
            inner,
            pos: 0,
            sample: ContentSample {
                head: Vec::new(),
                windows,
            },
        }
    }

    pub fn finish(self) -> ContentSample {
        self.sample
    }
}

impl Read for Sampler<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        let got = &buf[..n];
        let start = self.pos;
        let end = start + n as u64;
        if (self.sample.head.len()) < HEAD_BYTES && start < HEAD_BYTES as u64 {
            let take = (HEAD_BYTES - self.sample.head.len()).min(n);
            self.sample.head.extend_from_slice(&got[..take]);
        }
        for (ws, w) in &mut self.sample.windows {
            let we = *ws + WINDOW;
            let lo = start.max(*ws);
            let hi = end.min(we);
            if lo < hi {
                #[allow(clippy::cast_possible_truncation)]
                w.extend_from_slice(&got[(lo - start) as usize..(hi - start) as usize]);
            }
        }
        self.pos = end;
        Ok(n)
    }
}

/// Extensão (minúsculas, sem o ponto) do último nome; vazia se não houver.
pub fn extension_of(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext.to_lowercase(),
        _ => String::new(),
    }
}

/// O início confere com a assinatura do tipo? `None` = tipo sem assinatura
/// conhecida (não conta).
pub fn signature_matches(ext: &str, head: &[u8]) -> Option<bool> {
    let at = |off: usize, magic: &[u8]| head.get(off..off + magic.len()) == Some(magic);
    let zip = || at(0, b"PK\x03\x04") || at(0, b"PK\x05\x06") || at(0, b"PK\x07\x08");
    let riff = |kind: &[u8]| at(0, b"RIFF") && at(8, kind);
    let ok = match ext {
        "pdf" => head.windows(5).take(HEAD_BYTES - 4).any(|w| w == b"%PDF-"),
        "zip" | "docx" | "docm" | "xlsx" | "xlsm" | "pptx" | "pptm" | "odt" | "ods" | "odp"
        | "epub" | "jar" | "apk" | "vsdx" => zip(),
        "doc" | "xls" | "ppt" | "msg" | "vsd" => at(0, b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1"),
        "png" => at(0, b"\x89PNG\r\n\x1A\n"),
        "jpg" | "jpeg" => at(0, b"\xFF\xD8\xFF"),
        "gif" => at(0, b"GIF87a") || at(0, b"GIF89a"),
        "bmp" => at(0, b"BM"),
        "tif" | "tiff" => at(0, b"II*\0") || at(0, b"MM\0*"),
        "webp" => riff(b"WEBP"),
        "wav" => riff(b"WAVE"),
        "avi" => riff(b"AVI "),
        "psd" => at(0, b"8BPS"),
        "ico" => at(0, b"\0\0\x01\0"),
        "7z" => at(0, b"7z\xBC\xAF\x27\x1C"),
        "rar" => at(0, b"Rar!\x1A\x07"),
        "gz" | "tgz" => at(0, b"\x1F\x8B"),
        "bz2" => at(0, b"BZh"),
        "xz" => at(0, b"\xFD7zXZ\0"),
        "exe" | "dll" | "sys" => at(0, b"MZ"),
        "sqlite" | "sqlite3" => at(0, b"SQLite format 3\0"),
        "rtf" => at(0, b"{\\rtf"),
        "flac" => at(0, b"fLaC"),
        "ogg" => at(0, b"OggS"),
        "mkv" | "webm" => at(0, b"\x1A\x45\xDF\xA3"),
        "mp3" => {
            at(0, b"ID3")
                || (head.first() == Some(&0xFF) && head.get(1).is_some_and(|b| b & 0xE0 == 0xE0))
        }
        "mp4" | "m4a" | "m4v" | "mov" => [b"ftyp", b"moov", b"mdat", b"free", b"wide", b"skip"]
            .iter()
            .any(|m| at(4, *m)),
        _ => return None,
    };
    Some(ok)
}

/// Extensões de texto (conteúdo aleatório nelas é anormal).
pub fn is_text_extension(ext: &str) -> bool {
    matches!(
        ext,
        "txt"
            | "csv"
            | "tsv"
            | "json"
            | "xml"
            | "html"
            | "htm"
            | "md"
            | "log"
            | "ini"
            | "cfg"
            | "conf"
            | "yaml"
            | "yml"
            | "sql"
            | "js"
            | "ts"
            | "css"
            | "py"
            | "rs"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "java"
            | "cs"
            | "php"
            | "go"
            | "rb"
            | "sh"
            | "ps1"
            | "bat"
            | "cmd"
            | "vb"
            | "svg"
            | "tex"
    )
}

/// Exceções da detecção numa pasta (não contam, mas são copiadas).
#[derive(Debug, Clone, Default)]
pub struct ActivityExclusions {
    /// Extensões sem o ponto, minúsculas.
    pub extensions: HashSet<String>,
    /// Subpastas (caminho relativo), como chave sem maiúsculas.
    pub subfolders: Vec<Vec<String>>,
}

impl ActivityExclusions {
    pub fn new(extensions: &[String], subfolders: &[String]) -> Self {
        Self {
            extensions: extensions
                .iter()
                .map(|e| e.trim_start_matches('.').to_lowercase())
                .collect(),
            subfolders: subfolders
                .iter()
                .map(|s| {
                    s.split(['\\', '/'])
                        .filter(|c| !c.is_empty())
                        .map(str::to_lowercase)
                        .collect::<Vec<_>>()
                })
                .filter(|v| !v.is_empty())
                .collect(),
        }
    }

    /// O caminho (relativo à pasta) fica fora da detecção?
    pub fn excludes_path(&self, path: &[Name]) -> bool {
        let parts: Vec<String> = path.iter().map(Name::display).collect();
        let ext = parts.last().map(|n| extension_of(n)).unwrap_or_default();
        self.excludes(&parts, &ext)
    }

    fn excludes(&self, parts: &[String], ext: &str) -> bool {
        if !ext.is_empty() && self.extensions.contains(ext) {
            return true;
        }
        self.subfolders.iter().any(|s| {
            parts.len() > s.len() && parts.iter().zip(s).all(|(a, b)| a.to_lowercase() == *b)
        })
    }
}

/// Um exemplo para o usuário conferir.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Example {
    /// Caminho relativo à pasta.
    pub path: String,
    pub detail: String,
}

/// Grupo de arquivos novos com a mesma extensão e conteúdo aleatório.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionGroup {
    pub extension: String,
    /// Nome = nome que existia + esta extensão (`foto.jpg.locked`).
    pub appended: u64,
    /// Extensão que a pasta não tinha.
    pub unseen: u64,
    pub examples: Vec<Example>,
}

/// Contagens medidas num backup incremental.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivitySignals {
    /// Arquivos lidos da origem neste backup (sem os das exceções).
    pub files_read: u64,
    /// Arquivos do snapshot-base que não estão mais na pasta.
    pub files_gone: u64,
    pub type_mismatch: u64,
    pub type_mismatch_examples: Vec<Example>,
    pub text_random: u64,
    pub text_random_examples: Vec<Example>,
    /// Maior grupo de extensão nova.
    pub new_extension: Option<ExtensionGroup>,
    /// Maior número de pastas com o mesmo arquivo pequeno novo.
    pub note_folders: u64,
    pub note_example: Option<Example>,
}

#[derive(Debug, Default)]
struct Note {
    folders: HashSet<Vec<String>>,
    example: Option<String>,
}

/// Junta as observações de cada arquivo lido.
#[derive(Debug)]
pub struct ActivityObserver {
    exclusions: ActivityExclusions,
    /// Extensões existentes no snapshot-base.
    base_extensions: HashSet<String>,
    signals: ActivitySignals,
    groups: HashMap<String, ExtensionGroup>,
    notes: HashMap<String, Note>,
}

/// Um arquivo lido neste backup.
#[derive(Debug)]
pub struct ObservedFile<'a> {
    pub path: &'a [Name],
    /// Não estava no snapshot-base.
    pub is_new: bool,
    /// O nome sem a última extensão existia no snapshot-base (na mesma pasta).
    pub stem_existed: bool,
    pub size: u64,
    pub content_hash: &'a str,
    pub sample: &'a ContentSample,
}

fn push_example(v: &mut Vec<Example>, path: &str, detail: String) {
    if v.len() < MAX_EXAMPLES {
        v.push(Example {
            path: path.to_owned(),
            detail,
        });
    }
}

impl ActivityObserver {
    pub fn new(exclusions: ActivityExclusions, base_extensions: HashSet<String>) -> Self {
        Self {
            exclusions,
            base_extensions,
            signals: ActivitySignals::default(),
            groups: HashMap::new(),
            notes: HashMap::new(),
        }
    }

    /// O caminho fica fora da detecção (exceções da pasta)?
    pub fn excludes_path(&self, path: &[Name]) -> bool {
        self.exclusions.excludes_path(path)
    }

    pub fn observe(&mut self, f: &ObservedFile<'_>) {
        let parts: Vec<String> = f.path.iter().map(Name::display).collect();
        let Some(name) = parts.last() else { return };
        let ext = extension_of(name);
        if self.exclusions.excludes(&parts, &ext) {
            return;
        }
        let display = parts.join("\\");
        self.signals.files_read += 1;
        let entropies = f.sample.entropies();
        let random_all = !entropies.is_empty() && entropies.iter().all(|&e| e >= RANDOM_ENTROPY);
        let random_any = entropies.iter().copied().fold(0.0f64, f64::max);
        let office_lock = name.starts_with("~$");
        let s = &mut self.signals;
        if f.size >= MIN_TYPED_BYTES
            && !office_lock
            && signature_matches(&ext, &f.sample.head) == Some(false)
        {
            s.type_mismatch += 1;
            push_example(
                &mut s.type_mismatch_examples,
                &display,
                format!("extensão .{ext}, início não confere com o tipo"),
            );
        } else if is_text_extension(&ext) && random_any >= RANDOM_ENTROPY {
            s.text_random += 1;
            push_example(
                &mut s.text_random_examples,
                &display,
                format!("texto com {random_any:.2} bits/byte"),
            );
        } else if f.is_new
            && random_all
            && !ext.is_empty()
            // Tipo com assinatura válida (`x.log.gz`, `.zip` baixado) não é
            // "extensão nova" suspeita.
            && signature_matches(&ext, &f.sample.head) != Some(true)
        {
            let appended = f.stem_existed;
            let unseen = !self.base_extensions.contains(&ext);
            if appended || unseen {
                let g = self
                    .groups
                    .entry(ext.clone())
                    .or_insert_with(|| ExtensionGroup {
                        extension: ext.clone(),
                        ..ExtensionGroup::default()
                    });
                if appended {
                    g.appended += 1;
                } else {
                    g.unseen += 1;
                }
                push_example(
                    &mut g.examples,
                    &display,
                    format!("arquivo novo .{ext} com conteúdo aleatório"),
                );
            }
        }
        if f.is_new
            && f.size > 0
            && f.size <= MAX_NOTE_BYTES
            && (self.notes.len() < MAX_NOTE_CANDIDATES || self.notes.contains_key(f.content_hash))
        {
            let n = self.notes.entry(f.content_hash.to_owned()).or_default();
            n.folders.insert(
                parts[..parts.len() - 1]
                    .iter()
                    .map(|p| p.to_lowercase())
                    .collect(),
            );
            n.example.get_or_insert(display);
        }
    }

    /// Fecha as contagens. `files_gone` = arquivos do snapshot-base que
    /// sumiram.
    pub fn finish(mut self, files_gone: u64) -> ActivitySignals {
        self.signals.files_gone = files_gone;
        // O grupo que mais pesa na avaliação.
        self.signals.new_extension = self
            .groups
            .into_values()
            .max_by_key(|g| (counted_new_extension(g, files_gone), g.extension.clone()));
        if let Some((folders, n)) = self
            .notes
            .into_values()
            .map(|n| (n.folders.len() as u64, n))
            .max_by_key(|(c, n)| (*c, n.example.clone()))
        {
            self.signals.note_folders = folders;
            self.signals.note_example = n.example.map(|p| Example {
                path: p,
                detail: format!("o mesmo arquivo novo em {folders} pastas"),
            });
        }
        self.signals
    }
}

/// Arquivos de um grupo que contam: os com sufixo acrescentado sempre; os
/// de extensão que a pasta não tinha só se outros tantos sumiram (senão é
/// só gente baixando ou descompactando arquivos de um tipo novo).
fn counted_new_extension(g: &ExtensionGroup, files_gone: u64) -> u64 {
    g.appended
        + if files_gone.saturating_mul(2) >= g.unseen {
            g.unseen
        } else {
            0
        }
}

/// Sensibilidade (limites da avaliação).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Thresholds {
    /// Arquivos suspeitos, no mínimo.
    pub min_files: u64,
    /// E pelo menos esta porcentagem dos arquivos lidos.
    pub min_percent: u64,
    /// Bilhete: pastas com o mesmo arquivo novo, no mínimo…
    pub note_folders: u64,
    /// …com pelo menos estes arquivos suspeitos.
    pub note_min_files: u64,
}

impl Thresholds {
    pub fn for_sensitivity(s: panda_catalog::Sensitivity) -> Self {
        use panda_catalog::Sensitivity as S;
        match s {
            S::Low => Self {
                min_files: 50,
                min_percent: 25,
                note_folders: 10,
                note_min_files: 10,
            },
            S::Medium => Self {
                min_files: 20,
                min_percent: 10,
                note_folders: 5,
                note_min_files: 5,
            },
            S::High => Self {
                min_files: 10,
                min_percent: 5,
                note_folders: 3,
                note_min_files: 3,
            },
        }
    }
}

/// Resultado da avaliação (gravado no alerta).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Assessment {
    pub suspicious: bool,
    /// Arquivos suspeitos (assinatura + texto aleatório + extensão nova).
    pub suspicious_files: u64,
    pub thresholds: Thresholds,
    pub signals: ActivitySignals,
    /// Frases curtas com o motivo, para a tela.
    pub reasons: Vec<String>,
}

/// Avalia as contagens de um backup contra os limites.
pub fn assess(signals: &ActivitySignals, t: Thresholds) -> Assessment {
    let new_ext = signals
        .new_extension
        .as_ref()
        .map_or(0, |g| counted_new_extension(g, signals.files_gone));
    let total = signals.type_mismatch + signals.text_random + new_ext;
    let by_volume = total >= t.min_files
        && total.saturating_mul(100) >= t.min_percent.saturating_mul(signals.files_read);
    let by_notes = signals.note_folders >= t.note_folders && total >= t.note_min_files;
    let mut reasons = Vec::new();
    if signals.type_mismatch > 0 {
        reasons.push(format!(
            "{} arquivo(s) com conteúdo que não corresponde ao tipo",
            signals.type_mismatch
        ));
    }
    if signals.text_random > 0 {
        reasons.push(format!(
            "{} arquivo(s) de texto com conteúdo aleatório",
            signals.text_random
        ));
    }
    if new_ext > 0
        && let Some(g) = &signals.new_extension
    {
        reasons.push(format!(
            "{new_ext} arquivo(s) novo(s) .{} com conteúdo aleatório",
            g.extension
        ));
    }
    if signals.note_folders >= t.note_folders {
        reasons.push(format!(
            "o mesmo arquivo novo em {} pastas",
            signals.note_folders
        ));
    }
    Assessment {
        suspicious: by_volume || by_notes,
        suspicious_files: total,
        thresholds: t,
        signals: signals.clone(),
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(data: &[u8]) -> ContentSample {
        let mut r: &[u8] = data;
        let mut s = Sampler::new(&mut r, data.len() as u64);
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        assert_eq!(out, data);
        s.finish()
    }

    fn noise(len: usize, mut x: u64) -> Vec<u8> {
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn entropy_tells_text_from_random() {
        assert!(entropy(&[]) == 0.0);
        assert!(entropy(&[7; 4096]) == 0.0);
        let text = "Relatório mensal de vendas, região sul, março. ".repeat(100);
        assert!(entropy(text.as_bytes()) < 5.0);
        assert!(entropy(&noise(4096, 9)) > 7.9);
        // 1 KiB aleatório ainda passa do limite.
        assert!(entropy(&noise(1024, 3)) > RANDOM_ENTROPY);
    }

    #[test]
    fn the_sampler_keeps_the_head_and_three_windows_without_changing_the_data() {
        let mut data = vec![b'a'; 64 * 1024];
        // Só o meio aleatório.
        let mid = data.len() / 2;
        data[mid - 2048..mid + 2048].copy_from_slice(&noise(4096, 5));
        let s = sample(&data);
        assert_eq!(s.head.len(), 1024);
        let e = s.entropies();
        assert_eq!(e.len(), 3);
        assert!(e[0] < 1.0 && e[1] > 7.9 && e[2] < 1.0, "{e:?}");
        // Arquivo pequeno: uma janela só.
        assert_eq!(sample(&noise(3000, 1)).entropies().len(), 1);
        assert!(sample(&noise(500, 1)).entropies().is_empty());
    }

    #[test]
    fn signatures_of_common_types() {
        assert_eq!(signature_matches("pdf", b"%PDF-1.7\n"), Some(true));
        assert_eq!(signature_matches("pdf", b"\0\0junk%PDF-1.4"), Some(true));
        assert_eq!(signature_matches("pdf", &noise(1024, 2)), Some(false));
        assert_eq!(signature_matches("docx", b"PK\x03\x04rest"), Some(true));
        assert_eq!(signature_matches("xlsx", b"\x8e\x11\x02"), Some(false));
        assert_eq!(signature_matches("jpg", b"\xFF\xD8\xFF\xE0"), Some(true));
        assert_eq!(
            signature_matches("png", b"\x89PNG\r\n\x1A\n...."),
            Some(true)
        );
        assert_eq!(signature_matches("mp4", b"\0\0\0\x20ftypisom"), Some(true));
        assert_eq!(
            signature_matches("webp", b"RIFF\0\0\0\0WEBPVP8 "),
            Some(true)
        );
        assert_eq!(signature_matches("hc", b"anything"), None);
        assert_eq!(signature_matches("", b"anything"), None);
        assert_eq!(extension_of("Foto.JPG.locked"), "locked");
        assert_eq!(extension_of(".gitignore"), "");
        assert_eq!(extension_of("LEIAME"), "");
    }

    fn file<'a>(
        path: &'a [Name],
        is_new: bool,
        stem_existed: bool,
        hash: &'a str,
        s: &'a ContentSample,
        size: u64,
    ) -> ObservedFile<'a> {
        ObservedFile {
            path,
            is_new,
            stem_existed,
            size,
            content_hash: hash,
            sample: s,
        }
    }

    fn names(p: &str) -> Vec<Name> {
        p.split('\\').map(|n| Name::Text(n.into())).collect()
    }

    #[test]
    fn signals_are_counted_and_assessed() {
        let random = sample(&noise(8192, 11));
        let pdf = sample(&[b"%PDF-1.7\n".as_slice(), &noise(8192, 4)].concat());
        let base_ext: HashSet<String> = ["pdf", "txt", "jpg"].map(String::from).into();
        let mut o = ActivityObserver::new(
            ActivityExclusions::new(&["hc".into()], &[r"Build\Saida".into()]),
            base_ext,
        );
        for i in 0..30 {
            let p = names(&format!(r"docs\r{i}.pdf"));
            o.observe(&file(&p, false, false, "h", &random, 8192));
        }
        // PDF válido (alta entropia, mas assinatura certa): não conta.
        let p = names("ok.pdf");
        o.observe(&file(&p, false, false, "h", &pdf, 8200));
        for i in 0..5 {
            let p = names(&format!(r"t{i}.txt"));
            o.observe(&file(&p, false, false, "h", &random, 8192));
        }
        for i in 0..7 {
            let p = names(&format!(r"f{i}.jpg.locked"));
            o.observe(&file(&p, true, true, "h", &random, 8192));
        }
        // Exceções: não contam nem como lidos.
        let p = names("cofre.hc");
        o.observe(&file(&p, false, false, "h", &random, 8192));
        let p = names(r"build\saida\x.pdf");
        o.observe(&file(&p, false, false, "h", &random, 8192));
        // Bilhete em 6 pastas.
        let note = sample(b"seus arquivos foram cifrados");
        for i in 0..6 {
            let p = names(&format!(r"p{i}\LEIA.txt"));
            o.observe(&file(&p, true, false, "bilhete", &note, 28));
        }
        let s = o.finish(0);
        assert_eq!(s.files_read, 30 + 1 + 5 + 7 + 6);
        assert_eq!(s.type_mismatch, 30);
        assert_eq!(s.text_random, 5);
        let g = s.new_extension.clone().unwrap();
        assert_eq!(
            (g.extension.as_str(), g.appended, g.unseen),
            ("locked", 7, 0)
        );
        assert_eq!(s.note_folders, 6);
        let a = assess(
            &s,
            Thresholds::for_sensitivity(panda_catalog::Sensitivity::Medium),
        );
        assert!(a.suspicious);
        assert_eq!(a.suspicious_files, 42);
        assert_eq!(a.reasons.len(), 4);
        // Abaixo dos limites: 19 arquivos não bastam (média).
        let mut few = s.clone();
        few.type_mismatch = 19;
        few.text_random = 0;
        few.new_extension = None;
        few.note_folders = 0;
        assert!(
            !assess(
                &few,
                Thresholds::for_sensitivity(panda_catalog::Sensitivity::Medium)
            )
            .suspicious
        );
        // Alta: 10 bastam.
        assert!(
            assess(
                &few,
                Thresholds::for_sensitivity(panda_catalog::Sensitivity::High)
            )
            .suspicious
        );
        // Porcentagem: 20 entre 1000 lidos é pouco (2%).
        let mut diluted = few.clone();
        diluted.type_mismatch = 20;
        diluted.files_read = 1000;
        assert!(
            !assess(
                &diluted,
                Thresholds::for_sensitivity(panda_catalog::Sensitivity::Medium)
            )
            .suspicious
        );
    }

    #[test]
    fn a_new_extension_without_files_disappearing_is_not_counted() {
        // Descompactar 100 arquivos .bin (tipo novo, aleatórios) sem sumir
        // nada da pasta: não é sinal.
        let random = sample(&noise(8192, 12));
        let mut o = ActivityObserver::new(ActivityExclusions::default(), HashSet::new());
        for i in 0..100 {
            let p = names(&format!(r"x\a{i}.bin"));
            o.observe(&file(&p, true, false, &format!("h{i}"), &random, 8192));
        }
        let s = o.finish(0);
        let t = Thresholds::for_sensitivity(panda_catalog::Sensitivity::Medium);
        assert!(!assess(&s, t).suspicious);
        // Os mesmos 100, com 100 arquivos sumindo junto: conta.
        assert!(
            assess(
                &ActivitySignals {
                    files_gone: 100,
                    ..s
                },
                t
            )
            .suspicious
        );
    }

    #[test]
    fn volume_needs_both_the_count_and_the_percentage() {
        let mut s = ActivitySignals {
            files_read: 1000,
            text_random: 30,
            ..ActivitySignals::default()
        };
        let t = Thresholds::for_sensitivity(panda_catalog::Sensitivity::Medium);
        // 30 arquivos, mas só 3% dos lidos.
        assert!(!assess(&s, t).suspicious);
        s.files_read = 300;
        assert!(assess(&s, t).suspicious);
        s.text_random = 19;
        s.files_read = 19;
        assert!(!assess(&s, t).suspicious);
    }

    #[test]
    fn the_same_new_file_in_many_folders_alone_is_not_suspicious() {
        let t = Thresholds::for_sensitivity(panda_catalog::Sensitivity::High);
        let mut s = ActivitySignals {
            files_read: 500,
            note_folders: 300,
            ..ActivitySignals::default()
        };
        assert!(!assess(&s, t).suspicious);
        // Com sinais de conteúdo junto, o bilhete corrobora.
        s.type_mismatch = 3;
        assert!(assess(&s, t).suspicious);
        s.type_mismatch = 2;
        assert!(!assess(&s, t).suspicious);
    }

    #[test]
    fn unseen_extensions_count_only_when_files_disappeared() {
        let g = ExtensionGroup {
            extension: "xq7".into(),
            appended: 0,
            unseen: 40,
            examples: Vec::new(),
        };
        let t = Thresholds::for_sensitivity(panda_catalog::Sensitivity::High);
        let mut s = ActivitySignals {
            files_read: 40,
            new_extension: Some(g),
            ..ActivitySignals::default()
        };
        assert!(!assess(&s, t).suspicious);
        s.files_gone = 19;
        assert!(!assess(&s, t).suspicious);
        s.files_gone = 20;
        assert!(assess(&s, t).suspicious);
    }
}
