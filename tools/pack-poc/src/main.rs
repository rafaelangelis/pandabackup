//! Prova de conceito da Fase 14a (fora do aplicativo; nenhum arquivo do
//! usuário). Mede, com a mesma sequência de gravação do repositório
//! (temporário → gravar → flush → reler pelo mesmo handle → rename sem
//! substituir com write-through):
//!
//! - `objetos-T`: um arquivo por pedaço pequeno (como hoje), com T
//!   gravações ao mesmo tempo;
//! - `pacotes-M`: os pedaços pequenos juntos em pacotes de M MiB (um flush
//!   e um rename por pacote), com um índice no fim de cada pacote;
//! - `restauracao-T`: arquivos do usuário gravados com flush e relidos pelo
//!   mesmo handle, T ao mesmo tempo (o custo que pacotes não mudam);
//! - `ler-objetos` × `ler-pacotes`: ler todos os pedaços de volta.
//!
//! Os pedaços têm de 10 B a ~2 KiB (a distribuição do teste de estresse) e
//! conteúdo de aparência aleatória, como objetos cifrados (o antivírus trata
//! diferente de texto; ADR-038). Cifrar não entra: custa ~0,015 ms por
//! pedaço (medido na 13e) e é igual nos dois jeitos.
//!
//! Uso: `pack-poc <pasta-vazia-ou-inexistente> [arquivos] [cenários]`
//! (cenários separados por vírgula; padrão: todos). Só grava dentro da
//! pasta dada e apaga, no fim, só o que criou.
// Ferramenta de medição fora do aplicativo: imprime o resultado e para no
// primeiro erro.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stdout,
    clippy::print_stderr
)]

use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

const MIB: usize = 1024 * 1024;
const ALL: &str = "objetos-1,objetos-4,pacotes-4,pacotes-16,restauracao-1,restauracao-2,restauracao-4,restauracao-8,ler";

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().expect("pasta de trabalho"));
    let n: usize = args.next().map_or(20_000, |s| s.parse().expect("arquivos"));
    let scenarios = args.next().unwrap_or_else(|| ALL.to_owned());
    if root.exists() {
        assert!(
            std::fs::read_dir(&root).unwrap().next().is_none(),
            "a pasta precisa estar vazia ou não existir"
        );
    }
    std::fs::create_dir_all(&root).unwrap();
    println!("MEDIDA pack-poc: {n} pedaços de 10 B a ~2 KiB, conteúdo aleatório");
    for s in scenarios.split(',') {
        let dir = root.join(s);
        std::fs::create_dir(&dir).unwrap();
        let (secs, extra) = match s.split_once('-') {
            Some(("objetos", t)) => (objects(&dir, n, t.parse().unwrap()), String::new()),
            Some(("pacotes", m)) => packs(&dir, n, m.parse::<usize>().unwrap() * MIB),
            Some(("restauracao", t)) => (restore(&dir, n, t.parse().unwrap()), String::new()),
            None if s == "ler" => read_back(&dir, n),
            _ => panic!("cenário desconhecido: {s}"),
        };
        println!(
            "MEDIDA {s}: {secs:.2} s, {:.3} ms por arquivo{extra}",
            secs * 1000.0 / n as f64
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::remove_dir(&root).unwrap();
}

/// Conteúdo do pedaço `i`: tamanho do estresse + 48 B de envelope cifrado.
fn chunk(i: usize) -> Vec<u8> {
    let mut v = vec![0u8; i % 2048 + 10 + 48];
    let mut x = 0x9E37_79B9_7F4A_7C15_u64 ^ (i as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    for b in &mut v {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = x.to_le_bytes()[0];
    }
    v
}

/// Publica `bytes` em `dest` como o repositório: temporário em `tmp`,
/// flush, releitura pelo mesmo handle, rename sem substituir.
fn publish(tmp_dir: &Path, dest: &Path, bytes: &[u8], tag: &str) {
    let tmp = tmp_dir.join(format!("{tag}.tmp"));
    {
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&tmp)
            .unwrap();
        f.write_all(bytes).unwrap();
        f.sync_all().unwrap();
        f.seek(SeekFrom::Start(0)).unwrap();
        let mut back = Vec::with_capacity(bytes.len());
        f.read_to_end(&mut back).unwrap();
        assert!(back == bytes, "releitura diferente");
    }
    panda_fs_windows::atomic::rename_no_replace(&tmp, dest).unwrap();
}

/// Pasta do objeto como no repositório (`objects\xx\`), conferida a cada
/// objeto como hoje (criar se faltar, recusar link, existe?).
fn object_dir(base: &Path, i: usize) -> PathBuf {
    let d = base.join(format!("{:02x}", i % 256));
    match std::fs::create_dir(&d) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => panic!("{e}"),
    }
    assert!(!panda_fs_windows::reparse::is_reparse_point(&d).unwrap());
    d
}

fn objects(dir: &Path, n: usize, threads: usize) -> f64 {
    let (objs, tmp) = (dir.join("objects"), dir.join("tmp"));
    std::fs::create_dir(&objs).unwrap();
    std::fs::create_dir(&tmp).unwrap();
    let t = Instant::now();
    std::thread::scope(|s| {
        for k in 0..threads {
            let (objs, tmp) = (&objs, &tmp);
            s.spawn(move || {
                for i in (k..n).step_by(threads) {
                    let dest = object_dir(objs, i).join(format!("{i:016x}"));
                    assert!(!dest.exists());
                    publish(tmp, &dest, &chunk(i), &format!("o{i}"));
                }
            });
        }
    });
    t.elapsed().as_secs_f64()
}

/// Pacote: pedaços seguidos + índice (id, posição, tamanho) + posição do
/// índice nos últimos 8 bytes.
fn packs(dir: &Path, n: usize, target: usize) -> (f64, String) {
    let (out, tmp) = (dir.join("packs"), dir.join("tmp"));
    std::fs::create_dir(&out).unwrap();
    std::fs::create_dir(&tmp).unwrap();
    let t = Instant::now();
    let mut known: HashSet<u64> = HashSet::new();
    let mut buf: Vec<u8> = Vec::with_capacity(target + MIB);
    let mut index: Vec<(u64, u64, u32)> = Vec::new();
    let mut count = 0usize;
    let flush = |buf: &mut Vec<u8>, index: &mut Vec<(u64, u64, u32)>, count: &mut usize| {
        if index.is_empty() {
            return;
        }
        let at = buf.len() as u64;
        for (id, off, len) in index.iter() {
            buf.extend_from_slice(&id.to_le_bytes());
            buf.extend_from_slice(&off.to_le_bytes());
            buf.extend_from_slice(&len.to_le_bytes());
        }
        buf.extend_from_slice(&at.to_le_bytes());
        let dest = object_dir(&out, *count).join(format!("pack-{count:08}"));
        publish(&tmp, &dest, buf, &format!("p{count}"));
        *count += 1;
        buf.clear();
        index.clear();
    };
    for i in 0..n {
        let id = i as u64;
        // Já existe? (no produto: o índice no catálogo).
        if !known.insert(id) {
            continue;
        }
        let c = chunk(i);
        index.push((id, buf.len() as u64, c.len() as u32));
        buf.extend_from_slice(&c);
        if buf.len() >= target {
            flush(&mut buf, &mut index, &mut count);
        }
    }
    flush(&mut buf, &mut index, &mut count);
    (t.elapsed().as_secs_f64(), format!(" ({count} pacotes)"))
}

fn restore(dir: &Path, n: usize, threads: usize) -> f64 {
    for d in 0..n.div_ceil(100) {
        std::fs::create_dir(dir.join(format!("d{d:04}"))).unwrap();
    }
    let t = Instant::now();
    std::thread::scope(|s| {
        for k in 0..threads {
            s.spawn(move || {
                for i in (k..n).step_by(threads) {
                    let p = dir
                        .join(format!("d{:04}", i / 100))
                        .join(format!("arquivo-{i:07}.txt"));
                    let data = format!("{i} {}", "x".repeat(i % 2048));
                    let mut f = std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .create_new(true)
                        .open(&p)
                        .unwrap();
                    f.write_all(data.as_bytes()).unwrap();
                    f.sync_all().unwrap();
                    f.seek(SeekFrom::Start(0)).unwrap();
                    let mut back = Vec::new();
                    f.read_to_end(&mut back).unwrap();
                    assert!(back == data.as_bytes());
                }
            });
        }
    });
    t.elapsed().as_secs_f64()
}

/// Lê de volta todos os pedaços: um arquivo por objeto × trechos de
/// pacotes (cada pacote aberto uma vez). Os arquivos são gravados antes e
/// lidos depois de 10 s (o antivírus já os examinou, como num repositório
/// que não acabou de ser gravado).
fn read_back(dir: &Path, n: usize) -> (f64, String) {
    std::fs::create_dir(dir.join("o")).unwrap();
    std::fs::create_dir(dir.join("p")).unwrap();
    objects(&dir.join("o"), n, 1);
    packs(&dir.join("p"), n, 16 * MIB);
    std::thread::sleep(std::time::Duration::from_secs(10));
    let t = Instant::now();
    let objs = dir.join("o").join("objects");
    for i in 0..n {
        let p = objs
            .join(format!("{:02x}", i % 256))
            .join(format!("{i:016x}"));
        let b = std::fs::read(p).unwrap();
        assert_eq!(b.len(), chunk(i).len());
    }
    let objects_s = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let mut read = 0usize;
    for d in std::fs::read_dir(dir.join("p").join("packs")).unwrap() {
        for f in std::fs::read_dir(d.unwrap().path()).unwrap() {
            let mut file = std::fs::File::open(f.unwrap().path()).unwrap();
            let len = file.metadata().unwrap().len();
            file.seek(SeekFrom::Start(len - 8)).unwrap();
            let mut at = [0u8; 8];
            file.read_exact(&mut at).unwrap();
            let at = u64::from_le_bytes(at);
            file.seek(SeekFrom::Start(at)).unwrap();
            let mut idx = vec![0u8; (len - 8 - at) as usize];
            file.read_exact(&mut idx).unwrap();
            for e in idx.as_chunks::<20>().0 {
                let off = u64::from_le_bytes(e[8..16].try_into().unwrap());
                let l = u32::from_le_bytes(e[16..20].try_into().unwrap()) as usize;
                file.seek(SeekFrom::Start(off)).unwrap();
                let mut b = vec![0u8; l];
                file.read_exact(&mut b).unwrap();
                read += 1;
            }
        }
    }
    assert_eq!(read, n);
    let packs_s = t.elapsed().as_secs_f64();
    (
        objects_s + packs_s,
        format!(
            " (soma); ler-objetos {:.3} ms por pedaço, ler-pacotes {:.3} ms por pedaço",
            objects_s * 1000.0 / n as f64,
            packs_s * 1000.0 / n as f64
        ),
    )
}
