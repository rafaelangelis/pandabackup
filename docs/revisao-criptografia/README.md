# Pacote para revisão independente da criptografia — PANDA BACKUP

Este pacote é para uma empresa de auditoria de segurança orçar e fazer uma
revisão independente da criptografia do PANDA BACKUP, um aplicativo de
backup para Windows 10/11 escrito em Rust (motor e CLI) com interface Tauri 2.

A criptografia **nunca passou por revisão profissional independente**. O
próprio projeto registra isso como risco aberto que bloqueia o uso com dados
reais (`docs/RISKS.md`, R45; `SECURITY.md` §3 e §10; cabeçalho dos
repositórios marcado `experimental-encrypted`, `crates/panda-repository/src/format.rs:47`).

## Documentos do pacote

| Arquivo | Conteúdo |
|---|---|
| `README.md` (este) | objetivo, escopo, como compilar e testar, versão a revisar, divergências código × documentos |
| `01-desenho.md` | desenho criptográfico completo, com arquivo:linha de cada parte |
| `02-modelo-de-ameacas.md` | atacantes, objetivos e não objetivos, ligação com `docs/RISKS.md` |
| `03-mapa-do-codigo.md` | crates e módulos, entradas não confiáveis, dependências criptográficas com versão |
| `04-testes-e-vetores.md` | testes existentes (vetores, adulteração, mutação, fuzzing, quedas) e como rodar |
| `05-perguntas-abertas.md` | perguntas específicas para os revisores |
| `06-revisao-interna-2026-12-11.md` | revisão interna (não independente) e o que já foi corrigido |
| `07-pedido-de-orcamento.md` | kit para pedir orçamentos (escopo, e-mails, empresas) |

Todas as referências `arquivo:linha` são relativas à raiz do repositório e
foram conferidas no código da versão `1.0.0` (`main` `0a7f563`). Exceção: na
tabela de divergências (§6), as citações do texto errado dos documentos
apontam para o texto de antes da correção (commit `106c3d8`, Fase 13c).
Se o commit entregue for outro, as linhas podem ter mudado; os nomes de
funções e constantes citados continuam servindo de âncora.

## 1. Objetivo da revisão

Obter uma opinião independente sobre:

1. **Correção do desenho**: os formatos 3 e 4 do repositório (cifrados; o 4, padrão desde a 1.0.0-rc.2, guarda os
   pedaços em pacotes, `01-desenho.md` §15) cumprem os objetivos declarados em `02-modelo-de-ameacas.md`?
2. **Uso correto das bibliotecas**: as primitivas são todas de bibliotecas
   reconhecidas (RustCrypto, BLAKE3, SQLCipher, DPAPI do Windows); o projeto
   afirma não implementar nenhuma primitiva (`crates/panda-crypto/src/lib.rs:3-5`).
   Queremos saber se a **composição** está correta (nonces, AAD/contexto,
   separação de domínio, derivação de chaves, ordem de verificação,
   tratamento de erros, zeragem de segredos).
3. **Robustez dos leitores** diante de arquivos de repositório e respostas
   de servidor controlados pelo atacante.
4. **Decisões não óbvias** listadas em `05-perguntas-abertas.md`.

Resultado esperado: relatório com achados classificados por severidade,
recomendações e, se possível, uma nova rodada de reteste das correções.

## 2. Escopo

### 2.1 Dentro do escopo (prioridade)

| Área | Onde |
|---|---|
| Primitivas e composição: XChaCha20-Poly1305, Argon2id, HKDF-SHA-256, slots, keyset, chave de recuperação | `crates/panda-crypto/src/lib.rs` (672 linhas) |
| Envelope cifrado v2, contexto autenticado, regra de chave por tipo, compressão antes da cifra, descompressão limitada | `crates/panda-repository/src/envelope.rs`, `codec.rs`, `lib.rs` (`seal_record`, `open_record`, `decode_object`) |
| Criação, abertura, troca de senha, nova chave de recuperação, rotação (só no formato), proteção contra rebaixamento | `crates/panda-repository/src/lib.rs` (linhas 461-1263 e 1686-1734) |
| Formato 4: pacotes, índice de cada pacote, índice do repositório, leitura sem chave dos pacotes, coleta e reempacotamento | `crates/panda-repository/src/pack.rs`, `gc.rs` (`01-desenho.md` §15) |
| Identificador de pedaço por HMAC-SHA-256, semente da divisão FastCDC, reaproveitamento (deduplicação) | `crates/panda-repository/src/chunker.rs`, `writer.rs` |
| Verificação completa, auditoria de nonces, reconferência das chaves | `crates/panda-repository/src/verify.rs` |
| Chave do catálogo SQLCipher protegida por DPAPI; chave mestra lembrada (DPAPI); segredos de destinos (DPAPI) | `crates/panda-keystore/src/lib.rs`, `dpapi.rs`; `crates/panda-catalog/src/lib.rs:495-552, 728-815` |
| Entrada de senha e de chave de recuperação, escolha das credenciais | `apps/panda-cli/src/secrets.rs`, `apps/panda-cli/src/repo_cmds.rs` |
| Chave de transporte da adoção pelo serviço (catálogo recifrado + pacote AEAD) | `apps/panda-cli/src/agente_cmds.rs:489-548, 756-791, 891-961` |

### 2.2 Dentro do escopo (secundário, se o orçamento permitir)

| Área | Onde |
|---|---|
| Fatias de chave nas cópias (pasta, SFTP, S3) e o que a troca de senha faz nelas | `crates/panda-engine/src/destination.rs` (`send_mutable`, 1707-1742) |
| Destino S3 imutável: prova de Object Lock, extensão da trava, leitura num ponto no tempo | `crates/panda-storage/src/s3/mod.rs:941-1392` |
| Assinatura SigV4 própria (HMAC-SHA-256) e HTTPS obrigatório | `crates/panda-storage/src/s3/sigv4.rs`, `s3/mod.rs:115-162` |
| Fuzzing dos leitores (alvos e propriedades) | `crates/panda-fuzz/`, `fuzz/` |

### 2.3 Fora do escopo

- Teste de invasão do aplicativo inteiro (serviço do Windows, pipe nomeado,
  ACLs, instalador, interface Tauri). Há uma revisão interna em
  `docs/REVISAO_SEGURANCA_13C.md`; um pentest pode ser orçado à parte
  (`SECURITY.md` §10 pede os dois).
- Detecção de ransomware (heurística, `SECURITY.md` §8.0).
- Formatos 1 e 2 do repositório (sem criptografia; detectam corrupção
  acidental, não adulteração — `SECURITY.md` §6). Só entram no escopo como
  alvo de **rebaixamento** de um repositório formato 3.
- Implementação interna das bibliotecas de terceiros (RustCrypto, BLAKE3,
  SQLCipher/OpenSSL, `ring`, `rustls`, `russh`, `zstd`). O escopo é o uso que
  o projeto faz delas.
- SFTP (a criptografia de transporte é do `russh`/`ring`); só a guarda do
  segredo (DPAPI) está no escopo, junto com os outros segredos.

## 3. Versão a revisar

O commit a revisar é **o commit indicado no pedido de orçamento**. O pacote
foi escrito para a versão `0.13.0`, atualizado na `1.0.0-rc.2` (Fase 14c:
formato 4 com pacotes, `01-desenho.md` §15 e perguntas P26–P29) e de novo
na **`1.0.0`** (`main` `0a7f563`, a versão publicada). A versão do
workspace fica em `Cargo.toml` (`[workspace.package]`).

O que mudou da `1.0.0-rc.2` até a `1.0.0`, do ponto de vista da
criptografia:

- **Revisão interna de 2026-12-11** (`06-revisao-interna-2026-12-11.md`;
  `DECISIONS.md` ADR-042, juntado no `main` em `f7ad268`). Feita por
  agentes de IA, **não** substitui esta revisão (R45 continua aberto).
  Corrigidos no código, cada um com teste que falha sem a correção: A1
  (pacote plantado com tamanho perto de 2^64 derrubava o processo), A2
  (coleta confiava numa cópia não conferida), A3 (fuzzing não chegava à
  estrutura do pacote), A4 (auditoria de nonces), A5 (adoção sem conferir
  a pasta), A6 (recusa de rebaixamento sem olhar objetos e pacotes).
  Documentados como riscos abertos: R139 (DPAPI da conta do serviço sem
  BitLocker), R140 (semente de 64 bits da divisão por conteúdo), R141
  (leitura sem plano B no formato 4); e, nos riscos que já existiam, R89
  (prova do Object Lock), R46 (volta de versão do keyset, pré-requisito
  da rotação) e R133 (zeragem). Formatos do repositório não mudaram.
- **Depois da `1.0.0` — formato 5 (R140, ADR-044)**: tabela GEAR inteira
  derivada da chave e preenchimento Padmé dos objetos, padrão dos
  repositórios novos (`01-desenho.md` §16; P1 e P29 atualizadas). Se o
  commit do pedido de orçamento for posterior, ele está no escopo.
- **R142** (não é criptografia): o runtime do Visual C++ passou a ser
  embutido nos executáveis (`+crt-static` em `.cargo/config.toml`,
  `main` `6ef40d8`); antes a CLI e a bandeja não abriam num Windows sem
  o Visual C++ Redistributable.
- **ADR-043**: a 1.0.0 sai sem certificado de assinatura de código; o
  instalador não é assinado e a conferência é pelo SHA-256 publicado na
  release (R125 aceito). Os testes do S3 imutável passaram a usar o
  SeaweedFS em Docker local (`scripts/s3-teste/docker/`, o mesmo servidor
  da CI); a conta de teste na AWS deixou de ser usada (`TESTING.md` §31).
- Também no período: destino S3 imutável validado na AWS S3 (2026-12-12,
  R89, `TESTING.md` §29) e queda de energia real em VM executada, 75
  quedas sem falha (R122, `TESTING.md` §28).
- Nenhuma dependência externa mudou de versão (`Cargo.lock` igual ao da
  rc.2, fora a versão das crates do próprio projeto).

## 4. Ambiente, compilação e testes

Fonte: `docs/ENVIRONMENT.md`, `TESTING.md`, `.github/workflows/ci.yml`,
`.github/workflows/robustez.yml`, `.cargo/config.toml`.

### 4.1 Pré-requisitos (Windows 10/11 x64)

| Item | Versão / origem |
|---|---|
| Rust | 1.100.1 `x86_64-pc-windows-msvc` com rustfmt e clippy, fixado em `rust-toolchain.toml` |
| MSVC + Windows SDK | Visual Studio (Build Tools) com o toolset C++ (o projeto usou MSVC 14.52 e SDK 10.0.22621/10.0.26100) |
| Perl nativo | Strawberry Perl em `C:\Strawberry\perl\bin\perl.exe` (necessário para compilar o OpenSSL embutido do SQLCipher; `.cargo/config.toml` aponta para ele; a variável `PERL` tem precedência). O Perl do Git/MSYS **quebra** o build |
| Node.js / pnpm | 24.x / 10.34.5 — só para a interface; não é necessário para revisar a criptografia |
| cargo-deny | 0.22.3 (`cargo install cargo-deny --locked`) |
| Fuzzing guiado | `nightly-x86_64-pc-windows-msvc`, `cargo-fuzz` 0.13.2 e o componente "C++ AddressSanitizer" do Visual Studio |

O primeiro build compila o OpenSSL (cerca de 10 minutos na máquina de
desenvolvimento, `docs/ENVIRONMENT.md` §4).

### 4.2 Comandos

Todos na raiz do repositório, em PowerShell:

```powershell
# Formatação, lint e testes como na CI (job Windows)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked

# Só a área de criptografia (mais rápido)
cargo test --locked -p panda-crypto
cargo test --locked -p panda-repository
cargo test --locked -p panda-keystore
cargo test --locked -p panda-catalog
cargo test --locked -p panda-engine --test encrypted
cargo test --locked -p panda-cli --test crypto

# Fuzzing estável (mutações determinísticas; a CI usa 2 000 000 por alvo)
$env:PANDA_FUZZ_ITERS = "200000"; cargo test --release --locked -p panda-fuzz --test alvos -- --nocapture

# Quedas sorteadas (formatos 2, 3 e 4; a CI usa 60 rodadas por formato)
$env:PANDA_QUEDAS = "12"; cargo test --release --locked -p panda-cli --test quedas -- --nocapture

# Fuzzing guiado por cobertura (libFuzzer + AddressSanitizer), todos os alvos
scripts/robustez/fuzz.ps1 -Segundos 300

# Dependências: licenças, alertas de segurança, origens
cargo deny check
```

`scripts/ci-local.ps1` reproduz localmente os passos da CI.

Observações:

- Testes de destino S3 e SFTP precisam de servidores de teste locais
  (`scripts/s3-teste/windows-ci.ps1`, `scripts/sftp-teste/windows-ci.ps1`).
  Desde a 1.0.0 o S3 de teste local é o SeaweedFS em Docker, o mesmo
  servidor da CI (`scripts/s3-teste/docker/docker.ps1 subir`; ADR-043,
  `TESTING.md` §31).
  Sem as variáveis `PANDA_S3_TEST_*` os testes de S3 avisam e passam, a
  menos que `PANDA_REQUIRE_S3_TESTS=1` (`crates/panda-engine/tests/destinations_s3.rs:6-8`);
  o mesmo vale para SFTP (`PANDA_REQUIRE_SFTP_TESTS`) e para os testes que
  exigem administrador (`PANDA_REQUIRE_ADMIN_TESTS`).
- Em compilação `debug`, as crates `argon2`, `blake2`, `chacha20` e
  `poly1305` já são otimizadas (`Cargo.toml:107-116`), porque o Argon2id com
  64 MiB levaria segundos sem otimização.
- Os testes usam `KdfParams::FLOOR` (64 MiB, t=3, p=1) para não calibrar a
  cada teste. A calibração real (256 MiB) só roda na CLI.

## 5. Contato

A definir pelo dono do projeto.

## 6. Divergências encontradas (código × documentos)

O código foi tomado como fonte da verdade. D1, D2, D3, D4, D5, D6 e D7
foram corrigidos nos documentos do projeto na Fase 13d (SECURITY.md §3–§4,
REPOSITORY_FORMAT.md §6 e §12.6, RISKS R39/R43, DECISIONS ADR do agente,
comentário de `chunker.rs`); nenhuma mudança de código ou de formato. A
lista fica aqui porque mostra onde a documentação errou. As referências da
coluna "Documento diz" e as citações de documentos do D3 valem para o
texto de antes da correção (commit `106c3d8`); as demais foram conferidas
na 1.0.0.

| # | Documento diz | Código faz | Gravidade (opinião do autor do pacote) |
|---|---|---|---|
| D1 | O pacote da adoção (chaves lembradas e senhas de destino entregues ao serviço) vai "num pacote AES-GCM" — `DECISIONS.md:1497` (ADR-025) | O pacote é selado com `panda_crypto::seal`, isto é, **XChaCha20-Poly1305** com nonce aleatório de 24 bytes e AAD fixa `"PANDA BACKUP / agente / adocao / v1"` — `apps/panda-cli/src/agente_cmds.rs:489, 775, 916`; `crates/panda-crypto/src/lib.rs:104-130` | Só documentação |
| D2 | A tabela GEAR do FastCDC é "embaralhada" com uma semente de 64 bits — `REPOSITORY_FORMAT.md:485-490`; `crates/panda-repository/src/chunker.rs:6-8` | Não há embaralhamento (permutação): `fastcdc::v2020::get_gear_with_seed` faz **XOR de cada entrada da tabela com a mesma semente** (e da tabela deslocada com `semente << 1`) — código da dependência `fastcdc` 5.0.0, `src/v2020/mod.rs:268-285`, chamada em `crates/panda-repository/src/chunker.rs:141` | Relevante para o vazamento por tamanho (ver `05-perguntas-abertas.md`, P1) |
| D3 | As fronteiras dependem da chave, então "os tamanhos dos pedaços não identificam conteúdo conhecido" — `REPOSITORY_FORMAT.md:488-490`, `DECISIONS.md:493-495`, mitigação do R43 em `docs/RISKS.md:49` | Os próprios documentos dizem o contrário noutro ponto: "a sequência de tamanhos pode servir para reconhecer um arquivo conhecido (ataque publicado contra divisão por conteúdo com chave, mesmo com a semente secreta)" — `REPOSITORY_FORMAT.md:776-779` e a descrição do R43 (`docs/RISKS.md:49`). O código não tem nada além da semente (D2) | Contradição entre documentos; o código não resolve |
| D4 | "Packs e preenchimento ficam para a Fase 9" — `REPOSITORY_FORMAT.md:516, 779-780`; `docs/RISKS.md:45` (R39), `docs/RISKS.md:49` (R43); `DECISIONS.md:476, 539` | A Fase 9 (destinos) foi concluída sem packs nem preenchimento: cada pedaço continua sendo um objeto (`crates/panda-repository/src/writer.rs:228-290`) e a compressão não acrescenta preenchimento (`crates/panda-repository/src/codec.rs:12-21`). Nenhuma ocorrência de "pack"/"padding" no código das crates (situação da 13d; os pacotes vieram depois, no formato 4 das Fases 14b/14c, `01-desenho.md` §15; preenchimento continua sem existir) | Documentação desatualizada; o vazamento R43 continua (no formato 4, ganho parcial) |
| D5 | Da chave mestra saem "subchaves HKDF-SHA-256 por finalidade" — `SECURITY.md:43-44`; `DECISIONS.md:552` | Da chave mestra sai **uma** subchave HKDF (rótulo `panda-backup/keyset-wrap/v1`), que só cifra o keyset — `crates/panda-crypto/src/lib.rs:519, 655, 663`. As chaves de índice, metadados e dados são **aleatórias e independentes**, não derivadas — `crates/panda-crypto/src/lib.rs:549-556`. Os outros usos de HKDF são a KEK da recuperação (`lib.rs:441`) e as duas chaves da adoção (`apps/panda-cli/src/agente_cmds.rs:544, 547`). `REPOSITORY_FORMAT.md` §12.3 e `DECISIONS.md:563-565` descrevem corretamente | Imprecisão |
| D6 | A chave de recuperação é "mostrada uma vez e digitada de volta" — `SECURITY.md:64-65`; `DECISIONS.md:530-531` | Só é pedida de volta no console interativo — `apps/panda-cli/src/repo_cmds.rs:189-199`. Com `--senha-stdin` ou `--json` não há conferência (`REPOSITORY_FORMAT.md:796-798, 816-817` diz "no console"); na janela, o usuário só confirma que guardou (`SECURITY.md:218-220`) | Imprecisão |
| D7 | "Argon2id calibrado (~1 s, mínimo 64 MiB/t=3)" — `SECURITY.md:40-41`; `DECISIONS.md:528` | A calibração usa **sempre 256 MiB** e escolhe t entre 3 e 16 (`crates/panda-crypto/src/lib.rs:173, 203-221`); 64 MiB/t=3/p=1 é o **piso aceito ao abrir** (`lib.rs:167-171, 183-199`) e o que a opção oculta `--kdf-minimo` grava (`apps/panda-cli/src/repo_cmds.rs:31-34, 143-148`). `REPOSITORY_FORMAT.md:702-708` descreve corretamente | Imprecisão |

## 7. Itens "não encontrado"

| # | O que se procurou | Resultado |
|---|---|---|
| N1 | Script dos testes de mutação da Fase 7 (21 de 21 detectadas, `TESTING.md:259-283`) | Não está no repositório (a pasta `scripts/` só tem `agente-teste`, `ensaio`, `instalador`, `robustez`, `s3-teste`, `sftp-teste`). Só o relatório em `TESTING.md` |
| N2 | Procedimento/script da conferência com o libsodium (PyNaCl 1.6.2) e com o `hmac` do Python | Não encontrado; só os valores esperados fixados nos testes (`crates/panda-crypto/src/tests.rs:19-20, 51-52`; `crates/panda-repository/src/chunker.rs:403-404`) |
| N3 | Vetor oficial do Argon2id (RFC 9106) | Não encontrado; o teste compara com um valor produzido pelo libsodium nos parâmetros mínimos (`crates/panda-crypto/src/tests.rs:51-60`) |
| N4 | Vetores oficiais de BLAKE3 nos testes do projeto | Não encontrado (BLAKE3 é usado para integridade do envelope, conferência da chave de recuperação e hash do cabeçalho no contexto do keyset) |
| N5 | Versão do SQLCipher e algoritmos efetivos da cifra do catálogo conferidos no código | O código só fixa `cipher_compatibility = 4` (`crates/panda-catalog/src/lib.rs:63, 506`) e passa chave bruta. A versão 4.20.0 (SQLite 3.54.1, OpenSSL 3.6.3) consta só em `DECISIONS.md:125-127` e `docs/ENVIRONMENT.md` §3; "AES-256 + HMAC por página" só em `DATABASE.md:129`. A fonte do SQLCipher embutida não estava disponível para conferência |
| N6 | Fuzzing direto do leitor de slots (`slot_info`/`unwrap_master`) e do decodificador do keyset | Não encontrado: o alvo `envelope` só exercita o envelope v1 dos arquivos de chave (`crates/panda-repository/src/fuzzing.rs:58-66`); `RecoveryKey::parse` é exercitado pelo alvo `text_inputs` (`crates/panda-fuzz/src/targets.rs:442`) |
| N7 | Comparação em tempo constante de chaves e da chave de recuperação | Não encontrado: igualdade derivada (`#[derive(PartialEq)]`) em `crates/panda-crypto/src/lib.rs:62, 254, 525`, usada em `crates/panda-repository/src/lib.rs:794, 798, 1047, 1078` e `apps/panda-cli/src/repo_cmds.rs:205` (ver P14) |
| N8 | Validação do destino S3 imutável num serviço real (AWS S3, R2, B2) | Feita na AWS S3 em 2026-12-12 (`docs/RISKS.md:96`, R89; `TESTING.md` §29); B2, R2 e Wasabi continuam sem teste. O ADR-024 ainda diz "pendente" (`DECISIONS.md:1286-1288`). Desde a 1.0.0 os testes locais usam o SeaweedFS em Docker (ADR-043) |
| N9 | Comando de rotação da chave de dados | Não existe por decisão (só o formato e um teste: `crates/panda-repository/src/lib.rs:1093-1109`; `REPOSITORY_FORMAT.md:826-829`) |
