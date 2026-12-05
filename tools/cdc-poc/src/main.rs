//! Prova de conceito da Fase 6 (fora do aplicativo): compara combinações de
//! tamanhos do FastCDC em conjuntos gerados aqui (nenhum arquivo do
//! usuário). Para cada par (versão antiga → versão nova) mede, com a mesma
//! divisão e o mesmo identificador HMAC do repositório:
//! - quantos pedaços e o tamanho médio real;
//! - bytes da versão nova cujos pedaços já existiam na antiga;
//! - velocidade de divisão + HMAC (arquivo já no cache do Windows).
//!
//! Uso: `cdc-poc gerar <pasta>` e depois `cdc-poc medir <pasta>`.
//! `cdc-poc par <antigo> <novo>` mede um par qualquer (ex.: .zip).
// Ferramenta de medição fora do aplicativo: imprime o resultado e para no
// primeiro erro.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stdout,
    clippy::print_stderr
)]

use panda_repository::chunker::{ChunkParams, Chunker, IndexKey};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

const MIB: usize = 1024 * 1024;
const KIB: u32 = 1024;

const SETS: [(&str, ChunkParams); 3] = [
    (
        "A 64K/256K/1M",
        ChunkParams {
            min: 64 * KIB,
            avg: 256 * KIB,
            max: 1024 * KIB,
        },
    ),
    (
        "B 256K/1M/4M",
        ChunkParams {
            min: 256 * KIB,
            avg: 1024 * KIB,
            max: 4096 * KIB,
        },
    ),
    (
        "C 512K/2M/8M",
        ChunkParams {
            min: 512 * KIB,
            avg: 2048 * KIB,
            max: 8192 * KIB,
        },
    ),
];

fn noise(seed: &str, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    blake3::Hasher::new()
        .update(seed.as_bytes())
        .finalize_xof()
        .fill(&mut out);
    out
}

/// Número pseudoaleatório determinístico.
fn rnd(seed: &str, i: u64, modulo: u64) -> u64 {
    let h = blake3::Hasher::new()
        .update(seed.as_bytes())
        .update(&i.to_le_bytes())
        .finalize();
    let mut b = [0u8; 8];
    b.copy_from_slice(&h.as_bytes()[..8]);
    u64::from_le_bytes(b) % modulo
}

fn write(p: &Path, data: &[u8]) {
    std::fs::write(p, data).unwrap();
}

fn log_lines(start: u64, bytes: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes + 200);
    let mut i = start;
    while out.len() < bytes {
        let s = format!(
            "2026-12-04T10:{:02}:{:02}.{:03}Z INFO servico=backup-{} pedido={} valor={}.{:02} estado={}\r\n",
            (i / 60) % 60,
            i % 60,
            i % 1000,
            rnd("svc", i, 7),
            i,
            rnd("v", i, 100_000),
            rnd("c", i, 100),
            ["ok", "pendente", "erro", "reprocessar"][rnd("e", i, 4) as usize]
        );
        out.extend_from_slice(s.as_bytes());
        i += 1;
    }
    out
}

fn sqlite_db(path: &Path, rows: u64) -> rusqlite::Connection {
    let c = rusqlite::Connection::open(path).unwrap();
    c.execute_batch(
        "PRAGMA journal_mode=DELETE; CREATE TABLE IF NOT EXISTS t
         (id INTEGER PRIMARY KEY, nome TEXT, valor REAL, dados BLOB);",
    )
    .unwrap();
    let tx = c.unchecked_transaction().unwrap();
    {
        let mut st = tx
            .prepare("INSERT INTO t (nome, valor, dados) VALUES (?1, ?2, ?3)")
            .unwrap();
        for i in 0..rows {
            st.execute(rusqlite::params![
                format!("cliente {i} da silva"),
                rnd("val", i, 1_000_000) as f64 / 100.0,
                noise(&format!("row{i}"), 200)
            ])
            .unwrap();
        }
    }
    tx.commit().unwrap();
    c
}

fn generate(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    // 1. Binário grande: inserção de 100 bytes no meio.
    let bin = noise("binario", 256 * MIB);
    write(&dir.join("binario-insercao.old"), &bin);
    let mut b = bin.clone();
    b.splice(128 * MIB..128 * MIB, noise("ins", 100));
    write(&dir.join("binario-insercao.new"), &b);
    // 2. Mesmo binário: 3 trechos de 4 KiB sobrescritos.
    let mut b = bin.clone();
    for (k, off) in [64 * MIB, 128 * MIB, 192 * MIB].into_iter().enumerate() {
        b[off..off + 4096].copy_from_slice(&noise(&format!("w{k}"), 4096));
    }
    write(&dir.join("binario-3-trechos.old"), &bin);
    write(&dir.join("binario-3-trechos.new"), &b);
    // 3. Log: 64 MiB + 1 MiB acrescentado no fim.
    let log = log_lines(0, 64 * MIB);
    let mut l2 = log.clone();
    l2.extend_from_slice(&log_lines(10_000_000, MIB));
    write(&dir.join("log-acrescimo.old"), &log);
    write(&dir.join("log-acrescimo.new"), &l2);
    // 4. Mídia (já comprimida = aleatória) com o cabeçalho de 64 KiB trocado.
    let media = noise("midia", 64 * MIB);
    let mut m2 = media.clone();
    m2[..64 * 1024].copy_from_slice(&noise("exif", 64 * 1024));
    write(&dir.join("midia-cabecalho.old"), &media);
    write(&dir.join("midia-cabecalho.new"), &m2);
    // 5. Banco SQLite real: 300 mil linhas; depois 1000 alterações
    //    espalhadas e 1000 linhas novas.
    let old = dir.join("sqlite-alteracoes.old");
    let new = dir.join("sqlite-alteracoes.new");
    let _ = std::fs::remove_file(&old);
    let c = sqlite_db(&old, 300_000);
    drop(c);
    std::fs::copy(&old, &new).unwrap();
    let c = rusqlite::Connection::open(&new).unwrap();
    let tx = c.unchecked_transaction().unwrap();
    for i in 0..1000u64 {
        tx.execute(
            "UPDATE t SET valor = valor + 1, nome = nome || ' (alterado)' WHERE id = ?1",
            [rnd("upd", i, 300_000) as i64 + 1],
        )
        .unwrap();
    }
    for i in 0..1000u64 {
        tx.execute(
            "INSERT INTO t (nome, valor, dados) VALUES (?1, 1.0, ?2)",
            rusqlite::params![format!("novo {i}"), noise(&format!("novo{i}"), 200)],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    drop(c);
    // 6. Muitos arquivos pequenos (1–20 KiB).
    let small = dir.join("pequenos");
    std::fs::create_dir_all(&small).unwrap();
    for i in 0..5000u64 {
        let n = (1 + rnd("tam", i, 20)) as usize * 1024;
        write(
            &small.join(format!("p{i:05}.dat")),
            &noise(&format!("p{i}"), n),
        );
    }
    println!("conjuntos gerados em {}", dir.display());
}

struct Measure {
    chunks: usize,
    bytes: u64,
    ids: HashSet<[u8; 32]>,
    sizes: Vec<(u32, [u8; 32])>,
    secs: f64,
}

fn chunk_file(c: &Chunker, key: &IndexKey, path: &Path, buf: &mut Vec<u8>) -> Measure {
    let mut f = std::fs::File::open(path).unwrap();
    let mut m = Measure {
        chunks: 0,
        bytes: 0,
        ids: HashSet::new(),
        sizes: Vec::new(),
        secs: 0.0,
    };
    let t = Instant::now();
    c.split::<()>(&mut f, buf, |p| {
        let id = key.chunk_id(p).0;
        m.chunks += 1;
        m.bytes += p.len() as u64;
        m.ids.insert(id);
        m.sizes.push((p.len() as u32, id));
        Ok(())
    })
    .unwrap()
    .unwrap();
    m.secs = t.elapsed().as_secs_f64();
    m
}

fn measure_pair(name: &str, old: &Path, new: &Path) {
    let key = IndexKey::from_bytes(&[7u8; 32]).unwrap();
    for (label, p) in SETS {
        p.validate().unwrap();
        let c = Chunker::new(p, key.cdc_seed());
        // Leitura de aquecimento (cache) para medir a divisão, não o disco.
        let _ = std::fs::read(old).unwrap();
        let mut buf = Vec::new();
        let a = chunk_file(&c, &key, old, &mut buf);
        let b = chunk_file(&c, &key, new, &mut buf);
        let reused: u64 = b
            .sizes
            .iter()
            .filter(|(_, id)| a.ids.contains(id))
            .map(|(n, _)| u64::from(*n))
            .sum();
        let new_bytes = b.bytes - reused;
        println!(
            "{name:<22} {label:<14} pedaços={:>6} médio={:>9} B  reaproveitado={:>12} de {:>12} B ({:>6.2}%)  novos={:>10} B  {:>7.0} MB/s",
            b.chunks,
            b.bytes / b.chunks.max(1) as u64,
            reused,
            b.bytes,
            100.0 * reused as f64 / b.bytes.max(1) as f64,
            new_bytes,
            a.bytes as f64 / 1e6 / a.secs.max(1e-9)
        );
    }
}

fn measure(dir: &Path) {
    for case in [
        "binario-insercao",
        "binario-3-trechos",
        "log-acrescimo",
        "midia-cabecalho",
        "sqlite-alteracoes",
    ] {
        measure_pair(
            case,
            &dir.join(format!("{case}.old")),
            &dir.join(format!("{case}.new")),
        );
    }
    // Pequenos: cada arquivo cabe num pedaço (menor que o mínimo).
    let key = IndexKey::from_bytes(&[7u8; 32]).unwrap();
    let files: Vec<PathBuf> = std::fs::read_dir(dir.join("pequenos"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    for (label, p) in SETS {
        let c = Chunker::new(p, key.cdc_seed());
        let t = Instant::now();
        let (mut chunks, mut bytes) = (0usize, 0u64);
        // Mesmo buffer para todos (como o gravador do repositório).
        let mut buf = Vec::new();
        for f in &files {
            let m = chunk_file(&c, &key, f, &mut buf);
            chunks += m.chunks;
            bytes += m.bytes;
        }
        println!(
            "{:<22} {label:<14} arquivos={} pedaços={chunks} bytes={bytes} {:>7.0} MB/s",
            "pequenos",
            files.len(),
            bytes as f64 / 1e6 / t.elapsed().as_secs_f64()
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("gerar") => generate(Path::new(&args[2])),
        Some("medir") => measure(Path::new(&args[2])),
        Some("par") => measure_pair("par", Path::new(&args[2]), Path::new(&args[3])),
        _ => eprintln!("uso: cdc-poc gerar|medir <pasta> | par <antigo> <novo>"),
    }
}
