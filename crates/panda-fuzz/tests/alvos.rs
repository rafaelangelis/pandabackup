//! Executor estável do fuzzing (Fase 13a): cada alvo sobre as sementes, as
//! regressões guardadas e N mutações determinísticas. `PANDA_FUZZ_ITERS`
//! aumenta a rodada (o job de robustez da CI usa bem mais).
#![allow(clippy::print_stderr)]

use panda_fuzz::{Options, run, targets};

fn rodar(name: &str) {
    let (_, f) = targets::ALL
        .iter()
        .find(|(n, _)| *n == name)
        .copied()
        .unwrap_or_else(|| panic!("alvo {name} não existe"));
    let opts = Options::from_env();
    let s = run(name, f, opts);
    eprintln!(
        "fuzz {name}: {} semente(s), {} regressão(ões), {} mutação(ões), PANDA_FUZZ_SEED={}",
        s.seeds, s.regressions, s.mutations, opts.seed
    );
}

#[test]
fn todos_os_alvos_tem_teste() {
    let testados = [
        "repo_record",
        "repo_header",
        "codec",
        "envelope",
        "agent_frame",
        "agent_control",
        "s3_listing",
        "text_inputs",
        "usn_records",
        "repo_pack",
    ];
    let todos: Vec<&str> = targets::ALL.iter().map(|(n, _)| *n).collect();
    assert_eq!(todos, testados);
}

#[test]
fn repo_record() {
    rodar("repo_record");
}
#[test]
fn repo_header() {
    rodar("repo_header");
}
#[test]
fn codec() {
    rodar("codec");
}
#[test]
fn envelope() {
    rodar("envelope");
}
#[test]
fn agent_frame() {
    rodar("agent_frame");
}
#[test]
fn agent_control() {
    rodar("agent_control");
}
#[test]
fn s3_listing() {
    rodar("s3_listing");
}
#[test]
fn text_inputs() {
    rodar("text_inputs");
}
#[test]
fn usn_records() {
    rodar("usn_records");
}

/// As sementes valem: cada uma passa pelo alvo sem defeito e, nos
/// registros do repositório, a leitura das sementes aceita o que foi
/// gravado (senão a propriedade "alterado nunca é aceito" seria vazia).
#[test]
fn as_sementes_do_repositorio_sao_aceitas() {
    use panda_repository::fuzzing as repo;
    targets::with_fixture(|fx| {
        for f in &fx.repos {
            for o in &f.objects {
                assert_eq!(
                    repo::object(&f.repo, o.id, o.len, &o.file).unwrap(),
                    o.plain
                );
            }
            assert_eq!(
                repo::commit(&f.repo, &f.snapshot, &f.commit).unwrap(),
                f.commit_rec
            );
            assert_eq!(
                repo::manifest(&f.repo, f.manifest_id, &f.snapshot, &f.manifest).unwrap(),
                f.manifest_rec
            );
            repo::header(&f.header).unwrap();
            assert!(f.objects.len() >= 3, "poucos objetos: {}", f.objects.len());
        }
    });
}

/// Grava as sementes em `fuzz/corpus/<alvo>/` (corpus inicial do
/// cargo-fuzz). Rodado pelo job de robustez.
#[test]
#[ignore = "usado pelo job de robustez antes do cargo-fuzz"]
fn exportar_sementes() {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fuzz")
        .join("corpus");
    for (name, _) in targets::ALL {
        let dir = base.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        for (i, s) in targets::seeds(name).iter().enumerate() {
            std::fs::write(dir.join(format!("semente-{i}")), s).unwrap();
        }
    }
}
#[test]
fn repo_pack() {
    rodar("repo_pack");
}
