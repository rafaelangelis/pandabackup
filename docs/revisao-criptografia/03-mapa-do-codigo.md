# 03 — Mapa do código

Workspace Rust (`Cargo.toml:1-21`). Lints do workspace: `unsafe_code =
"deny"` (só módulos de FFI com `#[allow]` local e comentário `SAFETY`),
`unwrap_used = "deny"`, `undocumented_unsafe_blocks = "deny"`
(`Cargo.toml:93-104`). Release com `panic = "abort"` e LTO
(`Cargo.toml:117-122`).

## 1. Crates e módulos relevantes

| Crate / módulo | Papel na criptografia | Pontos de entrada principais |
|---|---|---|
| `crates/panda-crypto/src/lib.rs` | **Única** crate que chama as primitivas de cifra/KDF. AEAD, Argon2id, HKDF, chave de recuperação, slots, keyset | `seal`/`open` (104, 134), `KdfParams::validate`/`calibrate` (183, 203), `derive_kek` (235), `RecoveryKey::display`/`parse` (272, 299), `wrap_master`/`slot_info`/`unwrap_master` (396, 458, 490), `Keyset::seal`/`open`/`rotate_data_key` (653, 661, 581) |
| `crates/panda-crypto/src/tests.rs` | vetores e testes de propriedade das primitivas | ver `04-testes-e-vetores.md` |
| `crates/panda-repository/src/envelope.rs` | envelope v1 (claro, BLAKE3) e v2 (cifrado); contexto autenticado | `context` (176), `seal_encrypted` (189), `parse_encrypted` (247), `EncryptedView::decrypt` (233) |
| `crates/panda-repository/src/lib.rs` | criação, abertura, credenciais, troca de senha/recuperação, regra de chave por tipo, anti-rebaixamento | `init_encrypted` (682), `unlock_master` (771), `open_keyset` (810), `open_with` (861), `change_password` (950), `replace_recovery_key` (990), `seal_record` (1045), `open_record` (1073), `decode_object` (1113), `recheck_key` (1163), `refuse_encrypted_traces` (1551) |
| `crates/panda-repository/src/chunker.rs` | HMAC dos ids de pedaço, semente do CDC, divisão FastCDC | `IndexKey::chunk_id`/`cdc_seed`/`check_value` (99, 110, 105), `Chunker::new`/`cut`/`split` (138, 156, 180) |
| `crates/panda-repository/src/codec.rs` | Zstandard antes da cifra; descompressão limitada | `encode` (12), `decode` (24) |
| `crates/panda-repository/src/writer.rs` | gravação de objetos (id antes, cifra só se novo, releitura antes de publicar, comparação byte a byte) | `put_object` (227), `check_object` (278) |
| `crates/panda-repository/src/verify.rs` | verificação completa, auditoria de nonces, reconferência das chaves | `nonce_audit` (529); chamadas em 430 e 508 |
| `crates/panda-repository/src/format.rs` | cabeçalho (JSON estrito), limites de tamanho | `RepoHeader::validate` (337), `Algorithms::v3` (293), limites (113-115) |
| `crates/panda-repository/src/fuzzing.rs` | portas para o fuzzing (mesma leitura que o repositório faz) | 1-70 |
| `crates/panda-keystore/src/lib.rs` | chave do catálogo, chave mestra lembrada, segredos de destinos (formatos de arquivo e entropias DPAPI) | `create_new`/`load` (265, 294), `remember_repo_key`/`load_repo_key` (135, 159), `remember_destination_secret`/`load_destination_secret` (206, 236), `CatalogKey::sqlcipher_raw_key` (79) |
| `crates/panda-keystore/src/dpapi.rs` | FFI mínima de `CryptProtectData`/`CryptUnprotectData` (escopo do usuário, sem UI); zera a cópia do sistema antes do `LocalFree` | `protect` (21), `unprotect` (59) |
| `crates/panda-catalog/src/lib.rs` | catálogo SQLCipher: chave bruta, pragmas, verificação, cópia recifrada (adoção) | `open_keyed` (496), `apply_key` (515, `unsafe` com `sqlite3_key_v2`), `configure` (530), `cipher_integrity_check` (586), `copy_rekeyed`/`export_rekeyed`/`import_rekeyed` (732, 786, 802) |
| `crates/panda-fs-windows` | não tem DPAPI (a DPAPI está em `panda-keystore`). Fornece gravação atômica e leitura limitada usadas pelos arquivos de chave, e leitura de senha sem eco | `atomic.rs`: `write_replace` (18), `write_new` (24), `read_limited` (30), `rename_no_replace` (55); `console.rs`: `read_line_no_echo` (62) |
| `crates/panda-engine/src/lib.rs` | criação de repositório cifrado pelo motor, recusa de rebaixamento pelo catálogo, aviso "experimental" | `ENCRYPTED_WARNING` (52), `init_repository_encrypted` (212), `refuse_downgrade` (246) |
| `crates/panda-engine/src/destination.rs` | cópias: fatias de chave, auditoria de troca de chaves, trava S3 | `add_s3_destination_with` (678), `keep_lock` (1307), `KEYS_SENT` (1378), `copy_history` (1424), `send_mutable` (1678), `download_keys_differ` (2200) |
| `crates/panda-storage/src/s3/` | S3: SigV4 própria, HTTPS, gravação condicional, Object Lock | `sigv4.rs` (1-140; testes 143-246); `mod.rs`: `is_loopback` (115), análise do endereço (119-208), `require_lock` (941), `prove_lock` (973), `extend_retention`/`ensure_retention` (1123, 1139), `list_versions` (1188), `view_as_of` (1227) |
| `crates/panda-monitor/src/runner.rs` | monitor recebe só a chave mestra em memória; recusa repositório trocado | `monitor.repository_replaced` (1085) |
| `apps/panda-cli/src/secrets.rs` | leitura de senha (console sem eco ou `--senha-stdin`), escolha da credencial (recuperação → chave lembrada → senha), caminhos dos arquivos DPAPI | `read_secret` (52), `new_password` (104), `remembered_path` (121), `read_recovery_key` (125), `credentials_for_encrypted` (146), `destination_secret_path` (176) |
| `apps/panda-cli/src/repo_cmds.rs` | `repo init`, `repo senha trocar/redefinir/nova-recuperacao/lembrar/esquecer`; calibração; exibição da chave de recuperação; opções ocultas `--kdf-minimo` e `--formato 2` | `kdf_params` (130), `remember` (161), `show_recovery_key` (176), `run_senha` (948) |
| `apps/panda-cli/src/agente_cmds.rs` | adoção pelo serviço: chave de transporte, HKDF, pacote AEAD | `PACKAGE_AAD` (489), `transport_keys` (541), envio (725-760), recebimento (860-930) |
| `crates/panda-fuzz`, `fuzz/` | fuzzing estável e guiado (9 alvos) | `crates/panda-fuzz/src/targets.rs`, `fuzz/fuzz_targets/*.rs` |

## 2. Entradas não confiáveis e onde são verificadas

| Entrada | Quem controla | Verificação (ordem) |
|---|---|---|
| Arquivo de cabeçalho `PANDA-REPOSITORY` | A1, A3 | leitura limitada a 64 KiB (`format.rs:113`; `lib.rs:871`) → envelope v1 (magic, versão, tamanho, BLAKE3) → JSON com `deny_unknown_fields` → `RepoHeader::validate` (`format.rs:337-387`) → no formato 3, **autenticado** quando o keyset abre (BLAKE3 do arquivo no contexto, `lib.rs:872, 879`) |
| Pasta sem cabeçalho cifrado, mas com rastros de formato 3 | A1 | `refuse_encrypted_traces` antes de qualquer recuperação ou gravação (`lib.rs:896-899, 1551-1585`); catálogo: `refuse_downgrade` (`crates/panda-engine/src/lib.rs:246-261`); monitor: id do repositório (`crates/panda-monitor/src/runner.rs:1085`) |
| `keys\password`, `keys\recovery` | A1, A3 | leitura limitada a 1 MiB, recusa de reparse point, envelope v1 (`lib.rs:459-470`) → `slot_info`: tamanho exato 104, versão, reservado, tipo, **parâmetros do Argon2id dentro dos limites antes de rodar** (`crates/panda-crypto/src/lib.rs:458-486, 183-199`) → KEK → AEAD com AAD que cobre versão, tipo, parâmetros, sal e id do repositório (`lib.rs:490-514`) |
| `keys\keyset` | A1, A3 | envelope v1 → AEAD com subchave da mestra e contexto do cabeçalho → `Keyset::decode` (tamanho exato, 1–1024 chaves, ids ≥ 1 únicos, atual presente) (`crates/panda-crypto/src/lib.rs:605-643, 661-668`) |
| Objetos, manifests, commits, journal | A1, A3 | `parse_encrypted` sem chave: tamanho mínimo, magic, versão 2, codec ∈ {0,1}, cripto = 1, reservado = 0, tamanho declarado = real, BLAKE3 (`envelope.rs:247-296`) → regra da chave por tipo (`lib.rs:1088-1095`) → AEAD (AAD = prefixo ‖ contexto) → descompressão limitada (`codec.rs:24-39`) → objetos: tamanho do manifest e **HMAC recalculado = nome** (`lib.rs:1113-1125`); manifests: validação do JSON e dos campos (SDDL, nomes, hard links, `SECURITY.md:261-264`) |
| Pacotes `packs\xx\<hex>` e índices `index\<hex>` (formato 4) | A1, A3 | sem chave: leitura limitada a 64 MiB, nome = BLAKE3 do arquivo (pacote) ou do envelope (índice), rodapé e entradas contíguas, `parse_encrypted` de cada envelope (`pack.rs`, `check_pack_bytes`, `layout`) → com chave: índice do pacote `PBPX` autenticado com o BLAKE3 dos bytes anteriores, cada pedaço autenticado e com HMAC = id (`open_pack`); índice do repositório `PBIX` autenticado, quantidades declaradas limitadas pelos bytes restantes antes de alocar (`decode_repo_index`); fuzzing `repo_pack` |
| Nome dos arquivos de objeto | A1, A3 | só a forma canônica de 64 hex minúsculos, dentro da subpasta dos 2 primeiros caracteres (`envelope.rs:129-136`; `verify.rs:587-610`) |
| Chave de recuperação digitada | usuário | alfabeto, 56 caracteres, conferência de 24 bits antes de abrir (`crates/panda-crypto/src/lib.rs:297-338`) |
| Senha digitada | usuário | UTF-8 válido, ≥ 10 caracteres (`crates/panda-repository/src/lib.rs:429-440`); BOM do PowerShell removido no `--senha-stdin` (`apps/panda-cli/src/secrets.rs:79-84`) |
| Arquivos DPAPI (`catalog.key`, `<id>.key`, `destino-<id>.segredo`) | A2 (mesmo usuário) | leitura limitada a 16 KiB, magic, versão, proteção, reservado, tamanho do blob exato → `CryptUnprotectData` com a entropia da finalidade → tamanho da chave (`crates/panda-keystore/src/lib.rs:159-186, 236-261, 294-331`) |
| Pacote e catálogo da adoção | pasta dos dados do serviço (só SYSTEM, administradores e serviço) | leitura limitada, AEAD com chave derivada de K, versão do pacote, ids e tamanhos das chaves conferidos antes de gravar (`apps/panda-cli/src/agente_cmds.rs:860-912`); catálogo importado só se abrir com a chave derivada e passar no `quick_check` (`crates/panda-catalog/src/lib.rs:732-782`) |
| Respostas do servidor S3 (XML, cabeçalhos HTTP, datas) | A3 | parser próprio (`crates/panda-storage/src/s3/xml.rs`), fuzzing `s3_listing`; prova de trava por comportamento (`s3/mod.rs:973`) |
| Quadros do pipe do serviço | A4 | quadros até 1 MiB, lista fechada de comandos (`SECURITY.md:130-131`); fuzzing `agent_frame`/`agent_control` (fora do escopo principal) |

## 3. Dependências criptográficas

Versões conferidas em `Cargo.toml` (requisito) e `Cargo.lock` (resolvido).
As de criptografia do repositório são fixadas com `=` (`DECISIONS.md:546-547`).

| Crate | Requisito (`Cargo.toml`) | Resolvido (`Cargo.lock`) | Para quê |
|---|---|---|---|
| `chacha20poly1305` | `=0.11.0`, sem padrões, `alloc` + `zeroize` (linha 52) | 0.11.0 (com `chacha20` 0.10.2, `poly1305` 0.9.1, `aead` 0.6.1, `cipher` 0.5.2, `universal-hash` 0.6.1) | AEAD de objetos, metadados, slots, keyset e pacote da adoção |
| `argon2` | `=0.6.0`, sem padrões, `alloc` + `zeroize` (linha 50) | 0.6.0 (com `blake2` 0.11.0) | KEK da senha (Argon2id v19) |
| `hkdf` | `=0.13.0` (linha 56) | 0.13.0 | subchave do keyset, KEK da recuperação, chaves da adoção |
| `hmac` | `=0.13.0` (linha 57) | 0.13.0 | id dos pedaços, semente do CDC, conferência da chave (formato 2), SigV4 |
| `sha2` | `0.11.3` (linha 74) | 0.11.3 (com `digest` 0.11.3) | base do HKDF e do HMAC; SHA-256 do SigV4 e do checksum S3 |
| `blake3` | `1.8.9` (linha 51) | 1.8.9 | integridade sem chave dos envelopes; conferência da chave de recuperação; hash do cabeçalho no contexto do keyset; ids no formato 1 |
| `getrandom` | `0.4.3` (linha 55) | 0.4.3 (o lock também tem 0.2.17 e 0.3.4, puxadas por outras crates) | chaves, sais e nonces (`crates/panda-crypto/src/lib.rs:57-59`) |
| `zeroize` | `1.9.2` com `zeroize_derive` (linha 91) | 1.9.2 | zeragem de chaves, senhas e buffers |
| `fastcdc` | `=5.0.0` (linha 54) | 5.0.0 | função de corte FastCDC 2020 e tabela GEAR com semente |
| `zstd` | `=0.14.5`, sem padrões (linha 90) | 0.14.5 (`zstd-sys` 2.2.0+zstd.1.6.0) | compressão antes da cifra |
| `rusqlite` | `0.43.0`, `bundled-sqlcipher-vendored-openssl` + `backup` (linha 71) | 0.43.0 (`libsqlite3-sys` 0.40.0, `openssl-sys` 0.9.118, `openssl-src` 300.6.1+3.6.3) | catálogo SQLCipher com OpenSSL estático, sem DLL externa (ADR-007). Versão do SQLCipher 4.20.0 só documentada (N5) |
| `windows-sys` | `0.61.2` (linha 85), features `Win32_Security_Cryptography` em `panda-keystore` | 0.61.2 | DPAPI |
| `rustls` | `0.23.48`, provedor `ring` (linha 70) | 0.23.48 | TLS do S3 (certificados do Windows via `ureq` `platform-verifier`) |
| `ring` | (transitiva de `rustls`/`russh`) | 0.17.14 | primitivas do TLS e do SSH |
| `russh` | `=0.66.1`, `ring` + `key-encryption`, sem `key-rsa` (linha 64) | 0.66.1 | SFTP (fora do escopo principal) |

Por que cada uma (resumo de `DECISIONS.md` ADR-016 e ADR-017, linhas
478-490 e 546-560): bibliotecas RustCrypto reconhecidas, licenças
MIT/Apache-2.0, versões exatas para que nada mude sem decisão;
`fastcdc` fixada porque qualquer mudança no corte mudaria as fronteiras
(teste "golden" falha); `zstd` preferida a `lz4_flex` (comprime menos texto)
e a `ruzstd` (só descompressão estável); SQLCipher com OpenSSL embutido para
não depender de DLL externa (ADR-007, `DECISIONS.md:108-152`).
Política de dependências e licenças: `deny.toml`, `cargo deny check` na CI
(`.github/workflows/ci.yml:218-228`).
