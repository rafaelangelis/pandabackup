//! Estresse (Fase 13a, ADR-034): volumes grandes e operações ao mesmo
//! tempo, sempre pelo executável real da CLI. Ignorados na suíte normal
//! (pesados para a máquina de desenvolvimento); o job de robustez da CI os
//! roda em release com `--ignored` (.github/workflows/robustez.yml).
//!
//! Cada teste confere o resultado (restauração igual à origem, verificação
//! completa) e imprime linhas `MEDIDA` com tempo e pico de memória do
//! processo da CLI: são medições desta execução, sem metas inventadas.
//! Com o tempo por etapa (`PANDA_PERFIL=1`, Fase 13e), cada comando medido
//! imprime também uma linha `MEDIDA <comando> / <etapa>` por etapa. O
//! único limite conferido é o de memória ([`MEMORY_CEILING`]), contra
//! crescimento sem controle.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Teto de memória de qualquer processo da CLI nestes testes (2 GiB).
const MEMORY_CEILING: u64 = 2 << 30;

fn env_num(k: &str, default: u64) -> u64 {
    std::env::var(k)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

struct Lab {
    _dir: tempfile::TempDir,
    base: PathBuf,
    repo: PathBuf,
    src: PathBuf,
    /// Formato do repositório (`PANDA_ESTRESSE_FORMATO`: 2 sem senha,
    /// padrão; 3 cifrado; 4 cifrado com pacotes, Fase 14b; 5 o padrão do
    /// aplicativo, R140).
    format: u64,
}

/// Senha dos repositórios cifrados do estresse (só para o teste).
const PW: &str = "senha-do-estresse-123";

impl Lab {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().to_path_buf();
        let format = env_num("PANDA_ESTRESSE_FORMATO", 2);
        let lab = Self {
            repo: base.join("repo"),
            src: base.join("origem"),
            base,
            _dir: dir,
            format,
        };
        std::fs::create_dir_all(&lab.src).unwrap();
        eprintln!("MEDIDA formato do repositório: {format}");
        let repo = lab.repo_s().to_owned();
        match format {
            2 => lab.ok("init", &["repo", "init", "--formato", "2", &repo]),
            3 => lab.ok(
                "init",
                &["repo", "init", "--kdf-minimo", "--formato", "3", &repo],
            ),
            4 => lab.ok(
                "init",
                &["repo", "init", "--kdf-minimo", "--formato", "4", &repo],
            ),
            _ => lab.ok("init", &["repo", "init", "--kdf-minimo", &repo]),
        };
        lab
    }

    fn repo_s(&self) -> &str {
        self.repo.to_str().unwrap()
    }

    fn src_s(&self) -> &str {
        self.src.to_str().unwrap()
    }

    fn spawn(&self, args: &[&str]) -> Child {
        let encrypted = self.format >= 3;
        let mut c = Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"));
        c.arg("--data-dir").arg(&self.base).args(["--vss", "nunca"]);
        if encrypted {
            c.arg("--senha-stdin");
        }
        let mut child = c
            .args(args)
            .env_remove("PANDA_LOG")
            .env("PANDA_PERFIL", "1")
            .stdin(if encrypted {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(mut stdin) = child.stdin.take() {
            // Uma senha por pergunta (o init pede duas vezes).
            let _ = stdin.write_all(format!("{PW}\n{PW}\n").as_bytes());
        }
        child
    }

    /// Roda, mede (tempo e pico de memória) e devolve a saída.
    fn measured(&self, what: &str, args: &[&str]) -> Output {
        let t = Instant::now();
        let mut child = self.spawn(args);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut so = child.stdout.take().unwrap();
        let mut se = child.stderr.take().unwrap();
        let h = std::thread::spawn(move || {
            se.read_to_end(&mut err).unwrap();
            err
        });
        so.read_to_end(&mut out).unwrap();
        let status = child.wait().unwrap();
        let peak = panda_fs_windows::process::peak_working_set(&child);
        let o = Output {
            status,
            stdout: out,
            stderr: h.join().unwrap(),
        };
        let mib = peak.map_or_else(|| "?".into(), |p| format!("{:.0}", p as f64 / 1048576.0));
        eprintln!(
            "MEDIDA {what}: {:.2} s, pico de memória {mib} MiB",
            t.elapsed().as_secs_f64()
        );
        if let Some(p) = peak {
            assert!(p < MEMORY_CEILING, "{what}: {p} bytes de memória");
        }
        print_stages(what, &o.stderr);
        o
    }

    fn ok(&self, what: &str, args: &[&str]) -> Output {
        let o = self.measured(what, args);
        assert!(o.status.success(), "{what}:\n{}", text(&o));
        o
    }

    fn snapshot_ids(&self) -> Vec<(String, String)> {
        let o = self.spawn(&["--json", "snapshot", "list", self.repo_s()]);
        let o = o.wait_with_output().unwrap();
        assert!(o.status.success(), "{}", text(&o));
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        v.as_array()
            .unwrap()
            .iter()
            .map(|s| {
                (
                    s["id"].as_str().unwrap().to_owned(),
                    s["status"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }
}

/// Linhas `MEDIDA` do tempo por etapa (a linha `{"perfil": ...}` da CLI).
fn print_stages(what: &str, stderr: &[u8]) {
    let text = String::from_utf8_lossy(stderr);
    let Some(line) = text.lines().rev().find(|l| l.starts_with("{\"perfil\"")) else {
        return;
    };
    let v: serde_json::Value = serde_json::from_str(line).unwrap();
    for st in v["perfil"].as_array().unwrap() {
        eprintln!(
            "MEDIDA {what} / {}: {:.2} s em {} vezes",
            st["etapa"].as_str().unwrap(),
            st["ms"].as_f64().unwrap() / 1000.0,
            st["vezes"]
        );
    }
}

fn text(o: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// Caminho relativo → (tamanho, hash) ou pasta; lê em pedaços (arquivos
/// grandes não vão inteiros para a memória).
fn tree(root: &Path) -> BTreeMap<String, Option<(u64, u64)>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Option<(u64, u64)>>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            if p.is_dir() {
                out.insert(rel, None);
                walk(root, &p, out);
            } else {
                out.insert(rel, Some(file_hash(&p)));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn file_hash(p: &Path) -> (u64, u64) {
    let mut f = std::fs::File::open(p).unwrap();
    let mut h = DefaultHasher::new();
    let mut buf = vec![0u8; 8 << 20];
    let mut len = 0u64;
    loop {
        let n = f.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        h.write(&buf[..n]);
        len += n as u64;
    }
    (len, h.finish())
}

/// Muitos arquivos (padrão 100 000, `PANDA_ESTRESSE_ARQUIVOS`): backup
/// completo, incremental sem mudança, incremental com 1 000 mudanças,
/// verificação completa e restauração igual à origem.
#[test]
#[ignore = "estresse: job de robustez da CI (.github/workflows/robustez.yml)"]
fn muitos_arquivos() {
    let lab = Lab::new();
    let n = env_num("PANDA_ESTRESSE_ARQUIVOS", 100_000);
    let t = Instant::now();
    for i in 0..n {
        let d = lab
            .src
            .join(format!("g{:03}", i / 10_000))
            .join(format!("d{:05}", i / 100));
        if i % 100 == 0 {
            std::fs::create_dir_all(&d).unwrap();
        }
        let extra = "x".repeat((i % 2048) as usize);
        std::fs::write(
            d.join(format!("arquivo-{i:07}.txt")),
            format!("{i} {extra}"),
        )
        .unwrap();
    }
    eprintln!(
        "MEDIDA criar {n} arquivos: {:.1} s",
        t.elapsed().as_secs_f64()
    );
    let backup = ["snapshot", "create", lab.repo_s(), "--dir", lab.src_s()];
    lab.ok(&format!("backup completo ({n} arquivos)"), &backup);
    lab.ok("backup sem mudanças", &backup);
    for i in (0..n).step_by((n / 1000).max(1) as usize) {
        let p = lab
            .src
            .join(format!("g{:03}", i / 10_000))
            .join(format!("d{:05}", i / 100))
            .join(format!("arquivo-{i:07}.txt"));
        std::fs::write(p, format!("mudou {i}")).unwrap();
    }
    let before = lab.snapshot_ids();
    lab.ok("backup com 1000 mudanças", &backup);
    lab.ok(
        "verificação completa",
        &["repo", "verify", lab.repo_s(), "--full"],
    );
    let ids = lab.snapshot_ids();
    assert_eq!(ids.len(), 3, "{ids:?}");
    assert!(ids.iter().all(|(_, s)| s == "committed"), "{ids:?}");
    // O snapshot do último backup: o que não existia antes dele.
    let last = &ids.iter().find(|i| !before.contains(i)).unwrap().0;
    let dest = lab.base.join("restaurado");
    lab.ok(
        "restauração completa",
        &[
            "restore",
            lab.repo_s(),
            last,
            "--to",
            dest.to_str().unwrap(),
        ],
    );
    assert_eq!(tree(&dest), tree(&lab.src));
}

/// Arquivo maior que 4 GiB (padrão 5 GiB, `PANDA_ESTRESSE_GRANDE_GIB`),
/// esparso na origem, com marcas em volta dos limites de 32 bits: backup,
/// restauração e conteúdo igual byte a byte.
#[test]
#[ignore = "estresse: job de robustez da CI (.github/workflows/robustez.yml)"]
fn arquivo_maior_que_4_gib() {
    use std::io::{Seek, SeekFrom, Write};
    let lab = Lab::new();
    let gib = env_num("PANDA_ESTRESSE_GRANDE_GIB", 5);
    let size = gib << 30;
    let p = lab.src.join("enorme.bin");
    std::fs::File::create(&p).unwrap();
    // Esparso: a origem não ocupa o tamanho todo no disco (se falhar,
    // segue com o arquivo comum).
    let _ = Command::new("fsutil")
        .args(["sparse", "setflag", p.to_str().unwrap()])
        .output();
    let mut f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
    f.set_len(size).unwrap();
    for (k, at) in [
        0,
        (1u64 << 32) - 7,
        1u64 << 32,
        (1u64 << 32) + 4093,
        size - 100,
    ]
    .into_iter()
    .enumerate()
    {
        f.seek(SeekFrom::Start(at)).unwrap();
        f.write_all(format!("marca {k} em {at}").as_bytes())
            .unwrap();
    }
    drop(f);
    let backup = ["snapshot", "create", lab.repo_s(), "--dir", lab.src_s()];
    lab.ok(&format!("backup de {gib} GiB"), &backup);
    lab.ok(
        "verificação completa",
        &["repo", "verify", lab.repo_s(), "--full"],
    );
    let ids = lab.snapshot_ids();
    assert_eq!(ids.len(), 1, "{ids:?}");
    let id = ids[0].0.clone();
    let dest = lab.base.join("restaurado");
    lab.ok(
        &format!("restauração de {gib} GiB"),
        &["restore", lab.repo_s(), &id, "--to", dest.to_str().unwrap()],
    );
    assert_eq!(file_hash(&dest.join("enorme.bin")), file_hash(&p));
}

/// Muitos snapshots (padrão 300, `PANDA_ESTRESSE_SNAPSHOTS`) de uma pasta
/// pequena: listagem, histórico, verificação e coleta simulada continuam
/// funcionando e o mais antigo restaura igual.
#[test]
#[ignore = "estresse: job de robustez da CI (.github/workflows/robustez.yml)"]
fn muitos_snapshots() {
    let lab = Lab::new();
    let n = env_num("PANDA_ESTRESSE_SNAPSHOTS", 300);
    for i in 0..20 {
        std::fs::write(lab.src.join(format!("f{i}.txt")), format!("inicial {i}")).unwrap();
    }
    let first_tree = tree(&lab.src);
    let backup = ["snapshot", "create", lab.repo_s(), "--dir", lab.src_s()];
    let t = Instant::now();
    let mut oldest = None;
    for i in 0..n {
        if i == 1 {
            // Depois do primeiro backup, o único snapshot é o mais antigo
            // (a lista vem do mais novo para o mais antigo, e backups no
            // mesmo segundo empatam na data).
            oldest = lab.snapshot_ids().first().map(|(id, _)| id.clone());
        }
        if i > 0 {
            std::fs::write(
                lab.src.join(format!("f{}.txt", i % 20)),
                format!("versão {i}"),
            )
            .unwrap();
        }
        let o = lab.spawn(&backup).wait_with_output().unwrap();
        assert!(o.status.success(), "{i}: {}", text(&o));
    }
    eprintln!(
        "MEDIDA {n} backups pequenos: {:.1} s",
        t.elapsed().as_secs_f64()
    );
    let ids = lab.snapshot_ids();
    assert_eq!(ids.len() as u64, n);
    lab.ok(
        "listar snapshots",
        &["--json", "snapshot", "list", lab.repo_s()],
    );
    lab.ok(
        "verificação completa",
        &["repo", "verify", lab.repo_s(), "--full"],
    );
    lab.ok(
        "coleta simulada",
        &["repo", "gc", lab.repo_s(), "--simular"],
    );
    let dest = lab.base.join("mais-antigo");
    lab.ok(
        "restaurar o mais antigo",
        &[
            "restore",
            lab.repo_s(),
            oldest.as_deref().unwrap(),
            "--to",
            dest.to_str().unwrap(),
        ],
    );
    assert_eq!(tree(&dest), first_tree);
}

/// Monitor, backups manuais, coleta e verificação ao mesmo tempo no mesmo
/// repositório, com a pasta mudando (`PANDA_ESTRESSE_SEGUNDOS`, padrão
/// 120). Cada comando ou termina bem ou recusa por repositório ocupado;
/// no fim, verificação completa e toda versão concluída restaura (a
/// restauração confere cada arquivo pelo manifest).
#[test]
#[ignore = "estresse: job de robustez da CI (.github/workflows/robustez.yml)"]
fn operacoes_ao_mesmo_tempo() {
    let lab = Lab::new();
    for i in 0..200 {
        std::fs::write(lab.src.join(format!("f{i}.bin")), vec![i as u8; 20_000]).unwrap();
    }
    lab.ok(
        "monitor add",
        &[
            "monitor",
            "add",
            lab.repo_s(),
            "--dir",
            lab.src_s(),
            "--estabilidade",
            "300ms",
        ],
    );
    let mut monitor = lab.spawn(&["monitor", "run"]);
    let secs = env_num("PANDA_ESTRESSE_SEGUNDOS", 120);
    let stop = Instant::now() + Duration::from_secs(secs);
    let ops: [&[&str]; 4] = [
        &["snapshot", "create", lab.repo_s(), "--dir", lab.src_s()],
        &["repo", "gc", lab.repo_s(), "--simular"],
        &["repo", "verify", lab.repo_s()],
        &["--json", "snapshot", "list", lab.repo_s()],
    ];
    let mut done = [0u32; 4];
    let mut busy = 0u32;
    let mut k = 0usize;
    while Instant::now() < stop {
        // A pasta muda o tempo todo.
        for j in 0..10 {
            let i = (k * 7 + j * 13) % 200;
            std::fs::write(
                lab.src.join(format!("f{i}.bin")),
                format!("{k}-{j}").repeat(500),
            )
            .unwrap();
        }
        // Dois comandos ao mesmo tempo.
        let a = k % 4;
        let b = (k + 1 + k / 4) % 4;
        let ca = lab.spawn(ops[a]);
        let cb = lab.spawn(ops[b]);
        for (op, c) in [(a, ca), (b, cb)] {
            let o = c.wait_with_output().unwrap();
            if o.status.success() {
                done[op] += 1;
            } else {
                let t = text(&o);
                assert!(
                    t.contains("repo.busy") || t.contains("repo.locked"),
                    "{:?}: falhou sem ser por repositório ocupado:\n{t}",
                    ops[op]
                );
                busy += 1;
            }
        }
        k += 1;
    }
    // Encerrado na hora, como uma queda do monitor.
    let _ = monitor.kill();
    let _ = monitor.wait();
    eprintln!(
        "MEDIDA {secs} s ao mesmo tempo: backups {} gc {} verificações {} listagens {}, recusas por ocupado {busy}",
        done[0], done[1], done[2], done[3]
    );
    assert!(done[0] > 0, "nenhum backup manual terminou");
    lab.ok(
        "verificação completa",
        &["repo", "verify", lab.repo_s(), "--full"],
    );
    let ids = lab.snapshot_ids();
    for (i, (id, st)) in ids.iter().enumerate() {
        assert!(st == "committed" || st == "failed", "{id}: {st}");
        if st == "committed" {
            let dest = lab.base.join(format!("r{i}"));
            let o = lab
                .spawn(&["restore", lab.repo_s(), id, "--to", dest.to_str().unwrap()])
                .wait_with_output()
                .unwrap();
            assert!(o.status.success(), "{id}: {}", text(&o));
            std::fs::remove_dir_all(&dest).unwrap();
        }
    }
    eprintln!("MEDIDA versões restauradas e conferidas: {}", ids.len());
}
