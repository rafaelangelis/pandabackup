//! Quedas em momento sorteado (Fase 13a, ADR-034): o executável real da
//! CLI é encerrado na hora (`TerminateProcess`, sem destrutores nem
//! flush) num instante qualquer de um backup, de uma coleta de lixo ou de
//! uma restauração. Depois de cada queda:
//!
//! - a verificação completa do repositório passa;
//! - nenhum snapshot fica pela metade (concluído ou falho, nunca outro);
//! - todo snapshot concluído restaura exatamente a pasta do momento dele;
//! - a restauração interrompida nunca publica um destino incompleto;
//! - o sistema segue funcionando (o próximo backup grava normalmente).
//!
//! Complementa as quedas nos 11 pontos fixos do protocolo
//! (crates/panda-engine/tests/crash.rs): aqui o instante é sorteado.
//! `PANDA_QUEDAS` = número de rodadas (padrão 6; o job de robustez usa
//! mais); `PANDA_QUEDAS_SEED` repete uma sequência.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use panda_restore::partial_folders_near;
use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const PW: &str = "senha-das-quedas-sorteadas-1";

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
    fn bytes(&mut self, len: usize) -> Vec<u8> {
        let mut v = Vec::with_capacity(len + 8);
        while v.len() < len {
            v.extend_from_slice(&self.next().to_le_bytes());
        }
        v.truncate(len);
        v
    }
}

/// Conteúdo de uma árvore: caminho relativo → (tamanho, hash) ou pasta.
type Tree = BTreeMap<String, Option<(u64, u64)>>;

fn tree(root: &Path) -> Tree {
    fn walk(root: &Path, dir: &Path, out: &mut Tree) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            if p.is_dir() {
                out.insert(rel, None);
                walk(root, &p, out);
            } else {
                let data = std::fs::read(&p).unwrap();
                let mut h = DefaultHasher::new();
                data.hash(&mut h);
                out.insert(rel, Some((data.len() as u64, h.finish())));
            }
        }
    }
    let mut out = Tree::new();
    walk(root, root, &mut out);
    out
}

struct Lab {
    _dir: tempfile::TempDir,
    base: PathBuf,
    repo: PathBuf,
    src: PathBuf,
    encrypted: bool,
}

impl Lab {
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_pandabackup-cli"));
        c.arg("--data-dir").arg(&self.base).args(["--vss", "nunca"]);
        if self.encrypted {
            c.arg("--senha-stdin");
        }
        c.args(args)
            .env_remove("PANDA_LOG")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }

    fn spawn(&self, args: &[&str]) -> Child {
        let mut child = self.command(args).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        if self.encrypted {
            // Uma senha por pergunta (o init pede duas vezes).
            let _ = stdin.write_all(format!("{PW}\n{PW}\n").as_bytes());
        }
        drop(stdin);
        child
    }

    fn run(&self, args: &[&str]) -> Output {
        self.spawn(args).wait_with_output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> Output {
        let o = self.run(args);
        assert!(o.status.success(), "{args:?}:\n{}", text(&o));
        o
    }

    fn repo_s(&self) -> &str {
        self.repo.to_str().unwrap()
    }

    fn snapshots(&self) -> Vec<(String, String)> {
        let o = self.ok(&["--json", "snapshot", "list", self.repo_s()]);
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

    fn restore_matches(&self, id: &str, want: &Tree, tag: &str) {
        let dest = self.base.join(format!("conferir-{tag}"));
        self.ok(&["restore", self.repo_s(), id, "--to", dest.to_str().unwrap()]);
        assert_eq!(
            &tree(&dest),
            want,
            "{tag}: snapshot {id} restaurou outra coisa"
        );
        std::fs::remove_dir_all(&dest).unwrap();
    }
}

fn text(o: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// Muda a pasta de origem: arquivos reescritos, apagados e novos.
fn churn(rng: &mut Rng, src: &Path, round: u64) {
    let mut files: Vec<PathBuf> = Vec::new();
    for d in std::fs::read_dir(src).unwrap() {
        let d = d.unwrap().path();
        if d.is_dir() {
            files.extend(std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().path()));
        }
    }
    files.sort();
    for _ in 0..8 {
        if let Some(f) = files.get(rng.below(files.len() as u64) as usize) {
            let len = rng.below(48_000) as usize;
            std::fs::write(f, rng.bytes(len)).unwrap();
        }
    }
    for _ in 0..3 {
        if files.len() > 20 {
            let i = rng.below(files.len() as u64) as usize;
            let _ = std::fs::remove_file(files.remove(i));
        }
    }
    for k in 0..5 {
        let d = src.join(format!("pasta-{}", rng.below(8)));
        std::fs::create_dir_all(&d).unwrap();
        let len = rng.below(48_000) as usize;
        std::fs::write(d.join(format!("novo-{round}-{k}.bin")), rng.bytes(len)).unwrap();
    }
}

fn setup(format: u16, rng: &mut Rng) -> Lab {
    let encrypted = format >= 3;
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().to_path_buf();
    let lab = Lab {
        repo: base.join("repo"),
        src: base.join("origem"),
        base,
        _dir: dir,
        encrypted,
    };
    for d in 0..8 {
        let p = lab.src.join(format!("pasta-{d}"));
        std::fs::create_dir_all(&p).unwrap();
        for f in 0..30 {
            let len = rng.below(40_000) as usize;
            std::fs::write(p.join(format!("arquivo-{f}.bin")), rng.bytes(len)).unwrap();
        }
    }
    // Um arquivo maior, para o backup e a restauração durarem mais.
    std::fs::write(lab.src.join("grande.bin"), rng.bytes(4_000_000)).unwrap();
    let mut init = vec!["repo", "init"];
    match format {
        2 => init.extend(["--formato", "2"]),
        4 => init.extend(["--kdf-minimo", "--formato", "4"]),
        // Formato 5 (R140): o padrão, sem `--formato`.
        5 => init.push("--kdf-minimo"),
        _ => init.extend(["--kdf-minimo", "--formato", "3"]),
    }
    init.push(lab.repo_s());
    lab.ok(&init);
    lab
}

/// Espera `delay` e encerra o processo na hora. `true` = caiu antes de
/// terminar sozinho.
fn kill_after(mut child: Child, delay: Duration) -> (bool, Output) {
    let t = Instant::now();
    while t.elapsed() < delay {
        if child.try_wait().unwrap().is_some() {
            return (false, child.wait_with_output().unwrap());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let killed = child.try_wait().unwrap().is_none() && child.kill().is_ok();
    (killed, child.wait_with_output().unwrap())
}

fn rounds() -> u64 {
    std::env::var("PANDA_QUEDAS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(6)
}

fn seed() -> u64 {
    std::env::var("PANDA_QUEDAS_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(7, |d| d.as_nanos() as u64)
        })
        | 1
}

/// Marca um snapshot como esquecido há 8 dias (fora da janela de
/// segurança), para a coleta removê-lo de verdade.
fn forget_long_ago(lab: &Lab, id: &str) {
    let dirs = panda_fs_windows::AppDirs::under(&lab.base);
    let (cat, _) = panda_catalog::Catalog::open_or_create(
        &panda_catalog::CatalogPaths::in_dir(&dirs.catalog),
        "teste",
    )
    .unwrap();
    let creds = if lab.encrypted {
        panda_repository::Credentials::password(PW)
    } else {
        panda_repository::Credentials::None
    };
    let o = panda_engine::open_repository_with(&cat, &lab.repo, &creds).unwrap();
    let past = time::OffsetDateTime::now_utc() - time::Duration::days(8);
    panda_engine::retention::forget(&cat, &o.repo, id, false, past).unwrap();
}

fn quedas(format: u16) {
    let seed = seed();
    eprintln!("quedas (formato {format}): PANDA_QUEDAS_SEED={seed}");
    let mut rng = Rng(seed);
    let lab = setup(format, &mut rng);
    let src_s = lab.src.to_str().unwrap().to_owned();
    let backup = ["snapshot", "create", lab.repo_s(), "--dir", &src_s];

    // Duração de cada operação sem queda (o sorteio cobre até 1,3 vez).
    let t = Instant::now();
    lab.ok(&backup);
    let backup_time = t.elapsed();
    let mut expected: HashMap<String, Tree> = HashMap::new();
    let first = lab.snapshots()[0].0.clone();
    expected.insert(first.clone(), tree(&lab.src));
    // Ordem de criação dos concluídos (o mais novo da pasta não pode ser
    // esquecido sem pedir).
    let mut order = vec![first.clone()];
    let t = Instant::now();
    lab.restore_matches(&first, &expected[&first], "inicial");
    let restore_time = t.elapsed();
    let mut forgotten: Vec<String> = Vec::new();
    let mut killed = 0u64;
    let window = |d: Duration, rng: &mut Rng| {
        Duration::from_micros(rng.below(d.as_micros() as u64 * 13 / 10 + 1))
    };

    for round in 1..=rounds() {
        churn(&mut rng, &lab.src, round);
        let state = tree(&lab.src);
        let op = rng.below(10);
        let (what, fell) = if op < 6 {
            let (fell, _) = kill_after(lab.spawn(&backup), window(backup_time, &mut rng));
            ("backup", fell)
        } else if op < 8 {
            // Coleta: esquece um snapshot antigo (nunca o mais novo).
            let list = lab.snapshots();
            let live: Vec<String> = order
                .iter()
                .filter(|id| !forgotten.contains(id))
                .filter(|id| list.iter().any(|(i, st)| i == *id && st == "committed"))
                .cloned()
                .collect();
            if live.len() < 3 {
                let (fell, _) = kill_after(lab.spawn(&backup), window(backup_time, &mut rng));
                ("backup", fell)
            } else {
                let id = live[rng.below(live.len() as u64 - 1) as usize].clone();
                forget_long_ago(&lab, &id);
                forgotten.push(id);
                // A coleta de um snapshot é curta: janela de até 0,4 s
                // (ou a duração do backup, se menor).
                let gc_window = backup_time.min(Duration::from_millis(400));
                let (fell, _) = kill_after(
                    lab.spawn(&["repo", "gc", lab.repo_s()]),
                    window(gc_window, &mut rng),
                );
                ("coleta", fell)
            }
        } else {
            let ids: Vec<&String> = expected.keys().filter(|i| !forgotten.contains(i)).collect();
            let id = ids[rng.below(ids.len() as u64) as usize].clone();
            let dest = lab.base.join(format!("restaurado-{round}"));
            let (fell, out) = kill_after(
                lab.spawn(&["restore", lab.repo_s(), &id, "--to", dest.to_str().unwrap()]),
                window(restore_time, &mut rng),
            );
            if dest.exists() {
                // Só existe se terminou: tem de ser a pasta inteira.
                assert!(out.status.success() || fell, "{}", text(&out));
                assert_eq!(
                    tree(&dest),
                    expected[&id],
                    "rodada {round}: destino publicado incompleto ou errado"
                );
            } else {
                assert!(
                    !out.status.success(),
                    "terminou sem publicar: {}",
                    text(&out)
                );
            }
            for p in partial_folders_near(&dest) {
                // A parcial fica para o usuário; o teste a remove.
                std::fs::remove_dir_all(p).unwrap();
            }
            let _ = std::fs::remove_dir_all(&dest);
            ("restauração", fell)
        };
        killed += u64::from(fell);

        // Depois da queda: tudo íntegro.
        let v = lab.run(&["repo", "verify", lab.repo_s(), "--full"]);
        assert!(
            v.status.success(),
            "rodada {round} ({what}, caiu={fell}): verificação falhou\n{}",
            text(&v)
        );
        let list = lab.snapshots();
        for (id, st) in &list {
            assert!(
                st == "committed" || st == "failed",
                "rodada {round}: snapshot {id} ficou {st}"
            );
            if st == "committed" && !expected.contains_key(id) {
                assert_eq!(what, "backup", "snapshot novo sem backup");
                expected.insert(id.clone(), state.clone());
                order.push(id.clone());
                lab.restore_matches(id, &state, &format!("{round}-novo"));
            }
        }
        // Os esquecidos podem ter saído (coleta concluída) ou continuar
        // restauráveis; os demais concluídos continuam lá.
        for id in expected.keys() {
            let present = list.iter().any(|(i, st)| i == id && st == "committed");
            assert!(
                present || forgotten.contains(id),
                "rodada {round}: snapshot {id} sumiu sem ter sido esquecido"
            );
        }
        let alive: Vec<&String> = expected
            .keys()
            .filter(|id| !forgotten.contains(id))
            .filter(|id| list.iter().any(|(i, st)| i == *id && st == "committed"))
            .collect();
        let pick = alive[rng.below(alive.len() as u64) as usize].clone();
        lab.restore_matches(&pick, &expected[&pick], &format!("{round}-sorteado"));
        eprintln!("rodada {round}: {what}, caiu no meio = {fell}");
    }

    // O sistema segue funcionando: backup novo e todos os concluídos
    // restauram certo.
    lab.ok(&backup);
    let list = lab.snapshots();
    for (id, st) in &list {
        if st != "committed" || forgotten.contains(id) {
            continue;
        }
        let want = expected.get(id).cloned().unwrap_or_else(|| tree(&lab.src));
        lab.restore_matches(id, &want, "final");
    }
    lab.ok(&["repo", "verify", lab.repo_s(), "--full"]);
    eprintln!(
        "quedas: {killed} de {} rodada(s) caíram no meio da operação",
        rounds()
    );
}

#[test]
fn quedas_sorteadas_no_formato_2() {
    quedas(2);
}

#[test]
fn quedas_sorteadas_no_formato_3_cifrado() {
    quedas(3);
}

#[test]
fn quedas_sorteadas_no_formato_4_pacotes() {
    quedas(4);
}

#[test]
fn quedas_sorteadas_no_formato_5_padme() {
    quedas(5);
}
