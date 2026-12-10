//! Detecção de atividade suspeita (Fase 11) num backup incremental real:
//! os quatro ataques do laboratório (cifragem XChaCha20 de verdade) são
//! apontados; o corpus de atividades legítimas não.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::lab::{self, Attack, Rng, file_for, noise, prose, user_folder};
use common::{APP, Env};
use panda_catalog::Sensitivity;
use panda_engine::activity::{ActivityExclusions, Assessment, Thresholds, assess};
use panda_engine::*;
use panda_fs_windows::identity::identity_of;
use std::collections::HashSet;
use std::path::Path;

/// Backup da pasta como `setup` deixou, `change`, e o incremental com a
/// medição. `None` = nada mudou.
fn measure(
    setup: impl Fn(&Path),
    change: impl Fn(&Path),
    exclusions: &ActivityExclusions,
) -> Option<panda_engine::activity::ActivitySignals> {
    let env = Env::new();
    let cat = env.catalog();
    let src = env.base().join("origem");
    setup(&src);
    init_repository(&cat, &env.repo_path(), APP).unwrap();
    let mut repo = open_repository(&cat, &env.repo_path()).unwrap().repo;
    let none = HashSet::new();
    let req = |base| FolderBackup {
        folder: &src,
        base,
        dirty: &none,
        expected_root: Some(identity_of(&src).unwrap()),
        only_if_changed: true,
        stop: None,
        vss: VssMode::Never,
        activity: Some(exclusions),
        scope: None,
    };
    let first = match backup_folder(&cat, &mut repo, &req(None), APP).unwrap() {
        FolderBackupResult::Committed(o) => o,
        other => panic!("{other:?}"),
    };
    // Sem snapshot-base nada é medido.
    assert!(first.activity.is_none());
    let base = repo.read_snapshot(&first.snapshot_id).unwrap().1;
    change(&src);
    match backup_folder(&cat, &mut repo, &req(Some(&base)), APP).unwrap() {
        FolderBackupResult::Committed(o) => {
            Some(o.activity.expect("incremental com medição pedida"))
        }
        FolderBackupResult::Unchanged { .. } => None,
    }
}

fn verdict(
    setup: impl Fn(&Path),
    change: impl Fn(&Path),
    exclusions: &ActivityExclusions,
    s: Sensitivity,
) -> Assessment {
    let signals = measure(setup, change, exclusions).expect("houve mudança");
    assess(&signals, Thresholds::for_sensitivity(s))
}

fn no_exclusions() -> ActivityExclusions {
    ActivityExclusions::new(&[], &[])
}

fn write_all(dir: &Path, names: impl IntoIterator<Item = (String, Vec<u8>)>) {
    std::fs::create_dir_all(dir).unwrap();
    for (n, d) in names {
        std::fs::write(dir.join(n), d).unwrap();
    }
}

#[test]
fn every_lab_attack_is_flagged_at_every_sensitivity() {
    for kind in Attack::ALL {
        let signals = measure(
            |src| user_folder(src, 7),
            |src| {
                lab::attack(src, kind);
            },
            &no_exclusions(),
        )
        .unwrap();
        for s in [Sensitivity::Low, Sensitivity::Medium, Sensitivity::High] {
            let a = assess(&signals, Thresholds::for_sensitivity(s));
            assert!(a.suspicious, "{kind:?} {s:?}: {a:#?}");
            assert!(!a.reasons.is_empty(), "{kind:?}");
        }
        let a = assess(&signals, Thresholds::for_sensitivity(Sensitivity::Medium));
        // Os 60 arquivos atingidos aparecem nas contagens.
        assert_eq!(a.suspicious_files, 60, "{kind:?}: {a:#?}");
        match kind {
            Attack::InPlace | Attack::Partial => {
                // 36 com assinatura de tipo, 24 de texto.
                assert_eq!(
                    (signals.type_mismatch, signals.text_random),
                    (36, 24),
                    "{kind:?}"
                );
                assert_eq!(signals.files_gone, 0);
            }
            Attack::NewExtension => {
                let g = signals.new_extension.as_ref().unwrap();
                assert_eq!((g.extension.as_str(), g.appended), ("cifrado", 60));
                assert_eq!(signals.files_gone, 60);
            }
            Attack::RandomNamesWithNote => {
                let g = signals.new_extension.as_ref().unwrap();
                assert_eq!((g.extension.as_str(), g.unseen), ("xq7", 60));
                assert_eq!(signals.note_folders, 6);
                assert!(signals.note_example.is_some());
            }
        }
        // Exemplos com o caminho relativo, no máximo 20 por sinal.
        assert!(signals.type_mismatch_examples.len() <= 20);
    }
}

/// Uma única pasta de 10 arquivos cifrada: abaixo dos limites padrão
/// (limite conhecido, documentado em RISKS).
#[test]
fn a_small_attack_stays_below_the_default_limits() {
    let a = verdict(
        |src| user_folder(src, 3),
        |src| {
            lab::attack(&src.join("Notas"), Attack::InPlace);
        },
        &no_exclusions(),
        Sensitivity::Medium,
    );
    assert_eq!(a.suspicious_files, 10);
    assert!(!a.suspicious);
    // Na sensibilidade alta, 10 arquivos (100% dos lidos) bastam.
    let a = assess(&a.signals, Thresholds::for_sensitivity(Sensitivity::High));
    assert!(a.suspicious);
}

#[test]
fn unzipping_an_archive_is_not_suspicious() {
    let a = verdict(
        |src| user_folder(src, 11),
        |src| {
            let mut rng = Rng::new(5);
            let files = (0..150).map(|i| {
                let ext = ["jpg", "png", "pdf", "docx", "txt"][i % 5];
                (format!("arquivo {i:03}.{ext}"), file_for(ext, &mut rng))
            });
            write_all(&src.join("Downloads").join("extraido"), files);
        },
        &no_exclusions(),
        Sensitivity::High,
    );
    assert!(!a.suspicious, "{a:#?}");
    assert_eq!(a.suspicious_files, 0);
}

#[test]
fn a_clean_rebuild_is_not_suspicious() {
    let outputs = |seed: &str| {
        (0..80)
            .flat_map(|i| {
                [
                    (format!("modulo{i}-{seed}.o"), noise(8192)),
                    (format!("libmodulo{i}-{seed}.rlib"), noise(4096)),
                ]
            })
            .collect::<Vec<_>>()
    };
    let a = verdict(
        |src| {
            let mut rng = Rng::new(1);
            write_all(
                &src.join("projeto").join("src"),
                (0..40).map(|i| (format!("m{i}.rs"), prose(&mut rng, 3000))),
            );
            write_all(&src.join("projeto").join("target"), outputs("a1b2"));
        },
        |src| {
            // `cargo clean` + build: tudo some e volta com outro hash no nome.
            std::fs::remove_dir_all(src.join("projeto").join("target")).unwrap();
            write_all(&src.join("projeto").join("target"), outputs("c3d4"));
            let mut rng = Rng::new(2);
            for i in 0..40 {
                std::fs::write(
                    src.join("projeto").join("src").join(format!("m{i}.rs")),
                    prose(&mut rng, 3500),
                )
                .unwrap();
            }
        },
        &no_exclusions(),
        Sensitivity::High,
    );
    assert!(!a.suspicious, "{a:#?}");
    assert_eq!(a.signals.files_gone, 160);
}

#[test]
fn a_first_build_with_new_binary_types_is_not_suspicious() {
    let a = verdict(
        |src| {
            let mut rng = Rng::new(1);
            write_all(
                &src.join("app").join("src"),
                (0..30).map(|i| (format!("m{i}.cs"), prose(&mut rng, 3000))),
            );
        },
        |src| {
            write_all(
                &src.join("app").join("obj"),
                (0..120).flat_map(|i| {
                    [
                        (format!("m{i}.obj"), noise(6000)),
                        (format!("m{i}.pdb"), noise(6000)),
                    ]
                }),
            );
        },
        &no_exclusions(),
        Sensitivity::High,
    );
    assert!(!a.suspicious, "{a:#?}");
}

#[test]
fn a_git_checkout_and_gc_is_not_suspicious() {
    let loose = |seed: u64, n: usize| {
        let mut rng = Rng::new(seed);
        (0..n)
            .map(|_| {
                let h = format!(
                    "{:016x}{:016x}{:08x}",
                    rng.next(),
                    rng.next(),
                    rng.below(1 << 31)
                );
                (h[..2].to_owned(), h[2..40].to_owned())
            })
            .collect::<Vec<_>>()
    };
    let a = verdict(
        |src| {
            let mut rng = Rng::new(3);
            write_all(
                &src.join("repo").join("src"),
                (0..60).map(|i| (format!("f{i}.js"), prose(&mut rng, 2500))),
            );
            for (d, f) in loose(1, 60) {
                write_all(
                    &src.join("repo").join(".git").join("objects").join(d),
                    [(f, noise(700))],
                );
            }
            write_all(
                &src.join("repo").join(".git").join("objects").join("pack"),
                [
                    ("pack-1111.pack".to_owned(), noise(200_000)),
                    ("pack-1111.idx".to_owned(), noise(4000)),
                ],
            );
        },
        |src| {
            // checkout: muda os fontes; gc: soltos viram um pack novo.
            let mut rng = Rng::new(4);
            for i in 0..60 {
                std::fs::write(
                    src.join("repo").join("src").join(format!("f{i}.js")),
                    prose(&mut rng, 2700),
                )
                .unwrap();
            }
            std::fs::remove_dir_all(src.join("repo").join(".git").join("objects")).unwrap();
            write_all(
                &src.join("repo").join(".git").join("objects").join("pack"),
                [
                    ("pack-2222.pack".to_owned(), noise(260_000)),
                    ("pack-2222.idx".to_owned(), noise(5000)),
                ],
            );
            for (d, f) in loose(9, 40) {
                write_all(
                    &src.join("repo").join(".git").join("objects").join(d),
                    [(f, noise(700))],
                );
            }
        },
        &no_exclusions(),
        Sensitivity::High,
    );
    assert!(!a.suspicious, "{a:#?}");
}

#[test]
fn renaming_a_batch_of_photos_is_not_suspicious() {
    let a = verdict(
        |src| {
            let mut rng = Rng::new(8);
            write_all(
                &src.join("Fotos Viagem"),
                (0..120).map(|i| (format!("IMG_{i:04}.jpg"), file_for("jpg", &mut rng))),
            );
        },
        |src| {
            let d = src.join("Fotos Viagem");
            for i in 0..120 {
                std::fs::rename(
                    d.join(format!("IMG_{i:04}.jpg")),
                    d.join(format!("2026-07-{:02} praia {i:03}.jpg", i % 28 + 1)),
                )
                .unwrap();
            }
        },
        &no_exclusions(),
        Sensitivity::High,
    );
    assert!(!a.suspicious, "{a:#?}");
    assert_eq!(a.signals.files_gone, 120);
}

/// O usuário cifra os próprios arquivos com outro programa e apaga os
/// originais: para a detecção é igual a um ataque. A exceção (extensão ou
/// subpasta) resolve.
#[test]
fn user_encryption_is_flagged_unless_excluded() {
    let setup = |src: &Path| {
        let mut rng = Rng::new(6);
        write_all(
            &src.join("Cofre"),
            (0..40).map(|i| (format!("segredo {i:02}.txt"), prose(&mut rng, 4000))),
        );
    };
    let encrypt = |src: &Path| {
        let key = panda_crypto::SecretKey::generate().unwrap();
        for p in lab::files(&src.join("Cofre")) {
            let data = std::fs::read(&p).unwrap();
            let mut name = p.file_name().unwrap().to_os_string();
            name.push(".gpg");
            std::fs::write(
                p.with_file_name(name),
                panda_crypto::seal(&key, b"", &data).unwrap(),
            )
            .unwrap();
            std::fs::remove_file(&p).unwrap();
        }
    };
    let a = verdict(setup, encrypt, &no_exclusions(), Sensitivity::Medium);
    assert!(a.suspicious, "{a:#?}");
    for ex in [
        ActivityExclusions::new(&["gpg".into()], &[]),
        ActivityExclusions::new(&[], &["cofre".into()]),
    ] {
        let a = verdict(setup, encrypt, &ex, Sensitivity::High);
        assert!(!a.suspicious, "{a:#?}");
        assert_eq!(a.suspicious_files, 0);
    }
}

#[test]
fn downloading_archives_is_not_suspicious() {
    let a = verdict(
        |src| user_folder(src, 12),
        |src| {
            write_all(
                &src.join("Downloads"),
                (0..40).flat_map(|i| {
                    let mut zip = b"PK\x03\x04".to_vec();
                    zip.extend(noise(30_000));
                    let mut sz = b"7z\xBC\xAF\x27\x1C".to_vec();
                    sz.extend(noise(30_000));
                    [
                        (format!("pacote {i}.zip"), zip),
                        (format!("backup {i}.7z"), sz),
                        // Download em andamento: sem assinatura nenhuma.
                        (format!("video {i}.mp4.crdownload"), noise(50_000)),
                    ]
                }),
            );
        },
        &no_exclusions(),
        Sensitivity::High,
    );
    assert!(!a.suspicious, "{a:#?}");
}

#[test]
fn editing_spreadsheets_and_office_lock_files_are_not_suspicious() {
    let a = verdict(
        |src| {
            let mut rng = Rng::new(13);
            write_all(
                &src.join("Financeiro"),
                (0..60).map(|i| (format!("planilha {i:02}.xlsx"), file_for("xlsx", &mut rng))),
            );
        },
        |src| {
            let mut rng = Rng::new(14);
            let d = src.join("Financeiro");
            for i in 0..60 {
                std::fs::write(
                    d.join(format!("planilha {i:02}.xlsx")),
                    file_for("xlsx", &mut rng),
                )
                .unwrap();
                // Arquivo de trava do Office (binário, mesma extensão).
                std::fs::write(d.join(format!("~$planilha {i:02}.xlsx")), noise(165)).unwrap();
            }
        },
        &no_exclusions(),
        Sensitivity::High,
    );
    assert!(!a.suspicious, "{a:#?}");
    assert_eq!(a.suspicious_files, 0);
}

#[test]
fn zipping_a_folder_and_deleting_it_is_not_suspicious() {
    let a = verdict(
        |src| user_folder(src, 21),
        |src| {
            let mut zip = b"PK\x03\x04".to_vec();
            zip.extend(noise(400_000));
            std::fs::write(src.join("Projeto X.zip"), zip).unwrap();
            std::fs::remove_dir_all(src.join("Projeto X")).unwrap();
        },
        &no_exclusions(),
        Sensitivity::High,
    );
    assert!(!a.suspicious, "{a:#?}");
}

/// Muitas pastas recebendo o mesmo arquivo pequeno (instalar dependências:
/// o mesmo LICENSE em cada pacote) não basta sem sinais de conteúdo.
#[test]
fn the_same_small_file_in_many_folders_is_not_suspicious() {
    let a = verdict(
        |src| user_folder(src, 31),
        |src| {
            let mut rng = Rng::new(17);
            for i in 0..80 {
                let d = src.join("node_modules").join(format!("pacote{i}"));
                write_all(
                    &d,
                    [
                        (
                            "LICENSE".to_owned(),
                            b"MIT License\r\nCopyright (c)\r\n".to_vec(),
                        ),
                        ("index.js".to_owned(), prose(&mut rng, 2000)),
                    ],
                );
            }
        },
        &no_exclusions(),
        Sensitivity::High,
    );
    assert!(a.signals.note_folders >= 80, "{a:#?}");
    assert!(!a.suspicious, "{a:#?}");
}

/// Só as datas mudaram (ferramenta de sincronização, `git checkout`): o
/// conteúdo é igual ao do snapshot-base e nada é medido, mesmo em arquivos
/// que já não conferiam com o tipo (planilha de banco que é HTML).
#[test]
fn a_timestamp_only_change_is_not_measured() {
    let a = verdict(
        |src| {
            let mut rng = Rng::new(41);
            write_all(
                &src.join("Banco"),
                (0..40).map(|i| {
                    let mut html = b"<html><body><table>".to_vec();
                    html.extend(prose(&mut rng, 3000));
                    (format!("extrato {i:02}.xls"), html)
                }),
            );
        },
        |src| {
            let t = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
            for p in lab::files(&src.join("Banco")) {
                let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
                f.set_times(std::fs::FileTimes::new().set_modified(t))
                    .unwrap();
            }
        },
        &no_exclusions(),
        Sensitivity::High,
    );
    assert_eq!(a.signals.files_read, 0, "{a:#?}");
    assert!(!a.suspicious, "{a:#?}");
}

/// Compactar registros (`x.log` → `x.log.gz`, apagando o original): o
/// arquivo novo tem a assinatura certa do tipo, não é "extensão nova".
#[test]
fn compressing_logs_is_not_suspicious() {
    let a = verdict(
        |src| {
            let mut rng = Rng::new(42);
            write_all(
                &src.join("logs"),
                (0..60).map(|i| (format!("app {i:02}.log"), prose(&mut rng, 8000))),
            );
        },
        |src| {
            for p in lab::files(&src.join("logs")) {
                let mut gz = b"\x1F\x8B\x08\x00".to_vec();
                gz.extend(noise(3000));
                let mut name = p.file_name().unwrap().to_os_string();
                name.push(".gz");
                std::fs::write(p.with_file_name(name), gz).unwrap();
                std::fs::remove_file(&p).unwrap();
            }
        },
        &no_exclusions(),
        Sensitivity::High,
    );
    assert!(!a.suspicious, "{a:#?}");
    assert_eq!(a.suspicious_files, 0);
}

/// Arquivos que somem de uma subpasta excluída não "justificam" extensões
/// nunca vistas no resto da pasta.
#[test]
fn files_gone_from_excluded_subfolders_do_not_count() {
    let setup = |src: &Path| {
        let mut rng = Rng::new(43);
        write_all(
            &src.join("Cofre"),
            (0..60).map(|i| (format!("s{i}.txt"), prose(&mut rng, 2000))),
        );
        write_all(
            &src.join("Docs"),
            [("a.txt".to_owned(), prose(&mut rng, 2000))],
        );
    };
    let change = |src: &Path| {
        std::fs::remove_dir_all(src.join("Cofre")).unwrap();
        write_all(
            &src.join("Docs"),
            (0..25).map(|i| (format!("pacote{i}.dat"), noise(5000))),
        );
    };
    // Sem exceção, 60 sumidos "explicam" 25 .dat aleatórios novos.
    let a = verdict(setup, change, &no_exclusions(), Sensitivity::Medium);
    assert!(a.suspicious, "{a:#?}");
    let ex = ActivityExclusions::new(&[], &["Cofre".into()]);
    let a = verdict(setup, change, &ex, Sensitivity::Medium);
    assert_eq!(a.signals.files_gone, 0, "{a:#?}");
    assert!(!a.suspicious, "{a:#?}");
}
