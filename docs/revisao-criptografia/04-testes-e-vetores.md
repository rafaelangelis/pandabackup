# 04 — Testes e vetores existentes

Fontes: `TESTING.md` §5 (plano), §10 (cobertura até a Fase 11b, linhas
127-131 e 259-283), §20 (Fase 13a, robustez, linhas 907-972); código dos
testes. Comandos para rodar no `README.md` §4.2.

## 1. Vetores conhecidos e comparação com outra implementação

| Primitiva | Teste | Referência | Onde |
|---|---|---|---|
| XChaCha20-Poly1305 | `xchacha20poly1305_matches_the_published_vector` | vetor A.3.1 do draft-irtf-cfrg-xchacha-03 (chave, nonce, AAD e texto do draft); o comentário diz que o resultado foi conferido também com o libsodium via PyNaCl 1.6.2 | `crates/panda-crypto/src/tests.rs:19-37` |
| HKDF-SHA-256 | `hkdf_sha256_matches_rfc5869` | RFC 5869, caso de teste 1 | `crates/panda-crypto/src/tests.rs:39-50` |
| Argon2id v19 | `argon2id_matches_libsodium` | valor produzido pelo libsodium (`nacl.pwhash.argon2id.kdf`, PyNaCl 1.6.2) com 64 MiB, t=3, p=1, sal `0x5a × 16` — **não** é vetor da RFC 9106 (N3) | `crates/panda-crypto/src/tests.rs:51-60` |
| HMAC-SHA-256 | `hmac_matches_rfc_4231` | RFC 4231, caso 2 | `crates/panda-repository/src/chunker.rs:408-419` |
| Semente do CDC, valor de conferência e primeiro id (formato 2) | `golden_boundaries_and_ids` | valores fixos; semente e conferência conferidas com o `hmac` do Python (comentário) | `crates/panda-repository/src/chunker.rs:385-406` |
| SigV4 (S3) | `official_vector_get_vanilla`, `official_vector_s3_get_object_with_range`, `official_vector_s3_list_objects_query`, `encodings` | suíte oficial da AWS (get-vanilla) e exemplos da documentação do S3 | `crates/panda-storage/src/s3/sigv4.rs:143-246` |

O procedimento usado para gerar os valores do libsodium/PyNaCl e do Python
não está no repositório (N2). Não há vetores oficiais de BLAKE3 nos testes
do projeto (N4).

## 2. Testes de propriedade das primitivas (`panda-crypto`)

`crates/panda-crypto/src/tests.rs`:

| Teste (linha) | O que confere |
|---|---|
| `subkeys_are_deterministic_and_separated_by_purpose` (63) | HKDF determinístico, rótulos diferentes → chaves diferentes, subchave ≠ mestra |
| `seal_open_rejects_any_change_wrong_key_and_wrong_context` (72) | **todo** bit invertido (nonce, texto, tag), chave errada e AAD diferente → recusado |
| `every_seal_uses_a_fresh_nonce` (102) | 20 000 cifragens do mesmo texto: nenhum nonce nem texto cifrado repetido |
| `kdf_params_bounds` (114) | parâmetros do Argon2id fora dos limites recusados antes de rodar |
| `recovery_key_text_roundtrip_and_typos` (152), `recovery_key_last_bit_is_checked` (176) | ida e volta, caixa/espaços/hífens, erro de digitação percebido pela conferência |
| `password_slot_opens_only_with_the_right_password_and_context` (187) | slot da senha: senha errada, contexto (repositório) errado, parâmetros alterados |
| `recovery_slot_every_change_is_refused` (243) | qualquer byte alterado no slot da recuperação é recusado |
| `keyset_roundtrip_rotation_and_binding` (271) | ida e volta, rotação, ligação ao contexto |
| `keyset_decode_refuses_malformed_content` (300) | keyset malformado recusado |
| `unlock_debug_never_shows_the_secret` (323) | `Debug` não mostra segredo |

## 3. Formato 3 no repositório (adulteração, contexto, rebaixamento)

`crates/panda-repository/src/tests_crypto.rs` (resumo em `TESTING.md:128`):

| Teste (linha) | O que confere |
|---|---|
| `init_creates_format_3_with_keys_and_no_secret_in_clear` (118) | nada em claro (conteúdo marcado, nome de arquivo, senha, chave de recuperação) em nenhum arquivo do repositório |
| `weak_password_and_bad_params_create_nothing` (147) | senha curta e parâmetros fracos não criam nada |
| `opening_requires_the_right_secret_and_changes_nothing_when_refused` (162) | `repo.locked`, `repo.wrong_password`, `repo.wrong_recovery_key`; nada alterado |
| `content_and_names_are_encrypted_compressed_and_restore_byte_for_byte` (193) | cifra, compressão e restauração idêntica |
| `same_content_reuses_the_object_after_decrypting_and_comparing` (240) | deduplicação decifrando e comparando |
| `altered_ciphertext_is_refused_everywhere_and_never_overwritten` (252) | texto cifrado alterado com BLAKE3 recalculado → `repo.auth_failed`; nunca sobrescrito |
| `files_moved_between_names_or_repositories_fail_authentication` (304) | arquivo trocado de nome, tipo ou repositório recusado (inclusive com a mesma chave) |
| `manifest_and_commit_tampering_degrade_the_snapshot` (354) | manifest/commit adulterados degradam o snapshot |
| `header_tampering_and_downgrade_are_refused` (377), `forged_unencrypted_header_is_refused_and_changes_nothing` (424) | cabeçalho alterado → `repo.keys_invalid`; cabeçalho formato 2 forjado (com e sem `keys\`, outro id; estendido na correção A6: sem `keys\` nem registros, mas com objetos cifrados) → `repo.downgraded`, nada alterado |
| `recovery_key_can_be_replaced` (489) | nova chave de recuperação: a antiga deixa de abrir, só `keys\recovery` muda |
| `key_files_missing_altered_or_foreign_are_refused_and_never_recreated` (519) | arquivos de `keys\` ausentes, alterados ou de outro repositório |
| `changing_the_password_touches_only_the_password_file` (560) | troca de senha regrava só `keys\password` |
| `interrupted_init_is_replaced_but_unknown_files_are_not` (601) | criação interrompida |
| `data_key_rotation_keeps_old_objects_readable` (623) | rotação da chave de dados |
| `object_with_wrong_key_slot_or_oversized_content_is_refused` (646) | objeto com id de chave errado (inclusive **corretamente cifrado com a chave de metadados**) e conteúdo maior que o declarado |
| `nonce_audit_covers_every_encrypted_file_and_finds_repeats` (702) | auditoria de nonces acusa repetição forjada |
| `crash_before_commit_leaves_only_orphans_and_recovers` (732) | queda antes do commit |

Também: envelope (`crates/panda-repository/src/envelope.rs:370-476`:
contexto separa tipo/repositório/nome, todo bit invertido detectado,
truncamento/extensão, tipo/versão/codec/cripto desconhecidos recusados, id
canônico); descompressão limitada com "bomba" e "logo acima do limite"
(`crates/panda-repository/src/codec.rs:67-80`); ids com chave por
repositório e objeto com nome certo e outro conteúdo nunca reaproveitado
(`crates/panda-repository/src/tests_cdc.rs:377, 405`).

Testes das correções da revisão interna de 2026-12-11 (`06-revisao-interna-2026-12-11.md`;
cada um falha sem a correção, `DECISIONS.md` ADR-042):

| Achado | Teste |
|---|---|
| A1 | `a_huge_sealed_size_is_rejected_without_crashing` (`crates/panda-repository/src/pack.rs:1362`); regressão do fuzzing `crates/panda-fuzz/regressoes/repo_pack/tamanho-enorme-r45.bin` |
| A2 | `a_damaged_copy_never_counts_as_the_safe_copy_when_deleting` (`crates/panda-repository/src/tests_pack.rs:697`) |
| A3 | alvo `repo_pack` com o nome certo para os bytes (§7.1) |
| A5 | `system_folders_and_roots_are_refused_but_user_folders_are_not` (`apps/panda-cli/src/agente_cmds.rs:1203`) |
| A6 | `forged_unencrypted_header_is_refused_and_changes_nothing` (estendido) |

## 4. Chaves no computador (DPAPI) e catálogo

- `crates/panda-keystore/src/lib.rs:333-503`: chave lembrada presa ao id do
  repositório (outra entropia → DPAPI recusa; chave não aparece em claro no
  arquivo), segredo de destino preso ao id, arquivos de finalidades
  diferentes não são confundidos, formato bruto do SQLCipher, nunca
  sobrescreve, truncado/adulterado/versão futura recusados, DPAPI exige a
  entropia do app.
- `crates/panda-catalog/src/tests.rs`: `files_on_disk_contain_no_plaintext`
  (106), `ffi_key_matches_textual_raw_key_pragma` (136),
  `wrong_key_is_rejected_and_catalog_untouched` (147),
  `missing_key_never_generates_a_new_one` (159),
  `plaintext_sqlite_file_is_not_accepted` (170),
  `corrupted_page_is_detected` (367),
  `copy_with_another_key_keeps_everything_and_old_key_no_longer_opens` (2142),
  `copy_with_wrong_source_key_creates_nothing` (2176).

## 5. Motor, monitor, CLI e destinos

| Onde | O que confere |
|---|---|
| `crates/panda-engine/tests/encrypted.rs:22, 54, 91` | backups, histórico e índice refeitos de um repositório cifrado; repositório conhecido como cifrado que aparece sem cifra → `engine.repository_downgraded`; cabeçalho de outro id no mesmo local recusado |
| `crates/panda-monitor/tests/encrypted.rs` | monitor sem credencial não grava; com a mestra em memória grava, verifica e restaura (`TESTING.md:129`) |
| `apps/panda-cli/tests/crypto.rs:69, 295, 323, 401` | ponta a ponta com `--senha-stdin`; chave de recuperação mostrada uma vez (69 caracteres); senha e chave ausentes de catálogo, logs e configuração; trocar/redefinir/lembrar/esquecer; `--json`; BOM do PowerShell |
| `crates/panda-engine/tests/destinations.rs:234, 726` | senha nova chega à cópia e a antiga deixa de abrir; fatia de chave que falha na substituição interrompe o envio (a antiga fica íntegra) |
| `crates/panda-engine/tests/destinations_s3.rs:603, 940` | ataque com a credencial do app desfeito lendo a cópia "como estava" (Object Lock real no SeaweedFS); troca de senha não confundida com ataque |

## 6. Testes de mutação (Fase 7)

`TESTING.md:259-283`: **21 de 21 mutações detectadas** (nonce fixo,
cabeçalho do envelope fora da AAD, senha curta aceita, nome lógico fora do
contexto, HKDF que ignora o rótulo, slot sem o id do repositório, Argon2
sem validação, conferência da chave de recuperação ignorada, rotação que não
troca a atual, keyset sem o hash do cabeçalho, comprimir quando aumenta,
auditoria de nonces que não acusa, rebaixamento aceito, monitor gravando em
repositório trocado, nova chave de recuperação não gravada). Três mutações
sobreviveram na primeira rodada e geraram testes novos (id do repositório
fora do contexto com a mesma chave; objeto cifrado com a chave de metadados;
limite de descompressão). **O script não está no repositório** (N1).

## 7. Fuzzing

### 7.1 Estável (toda a suíte de testes)

`crates/panda-fuzz` (`TESTING.md:911`): 10 alvos — `repo_record`,
`repo_header`, `codec`, `envelope`, `agent_frame`, `agent_control`,
`s3_listing`, `text_inputs`, `usn_records` e `repo_pack` (formato 4; `crates/panda-fuzz/tests/alvos.rs:23-126`).
Sementes + regressões guardadas + mutações determinísticas
(`PANDA_FUZZ_ITERS`, padrão 2 000; `PANDA_FUZZ_SEED`).

Propriedades ligadas à criptografia (`crates/panda-fuzz/src/targets.rs`):

- `repo_record` (257-302): sobre repositórios reais formatos 2, 3 **e** 4 numa
  pasta temporária (os cifrados criados com `KdfParams::FLOOR`,
  `targets.rs:144-153`): objeto alterado nunca é aceito com conteúdo diferente
  do gravado; no formato 3, commit e manifest alterados nunca são aceitos
  diferentes do gravado.
- `repo_pack` (304-353): pacote alterado nunca é aceito, com ou sem chave;
  com o nome certo para os bytes (terceiro modo, correção A3) a entrada
  chega à leitura da estrutura; arquivo de `index\` alterado nunca é
  aceito com conteúdo diferente. Regressão do defeito A1 em
  `crates/panda-fuzz/regressoes/repo_pack/tamanho-enorme-r45.bin`.
- `codec` (360-368): descompressão nunca passa do limite.
- `envelope` (370-373): leitores de envelope claro e cifrado em todos os
  tipos, inclusive os de chave (só o envelope v1 dos arquivos de chave).
- `text_inputs` (433-448): inclui `RecoveryKey::parse` (`targets.rs:442`).
- Não há alvo para `slot_info`/`unwrap_master` nem para o keyset (N6).

### 7.2 Guiado por cobertura

`fuzz/` (cargo-fuzz, libFuzzer + AddressSanitizer), mesmos 10 alvos
(`fuzz/fuzz_targets/`); `scripts/robustez/fuzz.ps1` (exporta as sementes do
executor estável e roda cada alvo com `-rss_limit_mb=2048 -timeout=20`).
Na CI: 300 s por alvo (`.github/workflows/robustez.yml:34-56`).

### 7.3 Resultados registrados (`TESTING.md:919-951`)

- Máquina de desenvolvimento: 1 000 000 de mutações por alvo com três
  sementes; cargo-fuzz 45 s por alvo (12,8 milhões de execuções); um
  defeito achado e corrigido (data HTTP anterior a 1601 numa resposta do
  S3, regressão `crates/panda-fuzz/regressoes/s3_listing/`).
- CI: cargo-fuzz com ASan 300 s por alvo e 2 000 000 de mutações estáveis
  por alvo, sem defeitos.

## 8. Quedas e robustez

- Quedas reais nos 11 pontos do protocolo de commit em formato 2 e 3; depois
  de cada queda no formato 3, verificação completa OK e nenhum nonce
  repetido (`TESTING.md:130`).
- Quedas sorteadas do executável real (`TerminateProcess`) em backup,
  coleta e restauração, formatos 2, 3 e 4 (`apps/panda-cli/tests/quedas.rs:272, 426, 431`;
  `PANDA_QUEDAS`, `PANDA_QUEDAS_SEED`).
- Queda de energia real em VM (`scripts/robustez/queda-de-energia-vm.ps1`):
  **executado** em 2026-12-11/12 numa VM Hyper-V com Windows 11 limpo, 50
  quedas no formato 4 e 25 no formato 3, nenhuma falha (verificação
  completa, nenhum snapshot pela metade, restaurações iguais aos estados
  gravados) (R122, `TESTING.md:916` e §28).

## 9. Lacunas que os revisores podem querer cobrir

- Vetor oficial do Argon2id (RFC 9106) e de BLAKE3 (N3, N4).
- Fuzzing do leitor de slots e do decodificador do keyset (N6).
- Teste de tempo constante nas comparações de chaves (N7, P14).
- Teste do destino imutável em outros serviços S3 (B2, R2, Wasabi); feito
  só no SeaweedFS e na AWS S3 (N8, R89).
- Teste de interoperabilidade independente: decifrar um repositório formato
  3 com uma implementação escrita só a partir de `01-desenho.md` (não
  existe hoje).
