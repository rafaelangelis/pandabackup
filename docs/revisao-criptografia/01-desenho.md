# 01 — Desenho criptográfico

Tudo o que está aqui foi conferido no código. Onde o código e os documentos
do projeto divergem, vale o código, e a divergência está em `README.md` §6.
Referências `arquivo:linha` relativas à raiz do repositório.

Abreviações: `‖` = concatenação; `LE` = little-endian; `\0` = byte zero.

## 1. Visão geral

Repositório **formato 3** (`formatVersion = 3`, `stability =
"experimental-encrypted"`; `crates/panda-repository/src/format.rs:28, 47, 396-403`).
Desde a Fase 14c os repositórios novos nascem no **formato 4**
(`formatVersion = 4`, mesma `stability`, `format.rs:32`), que usa a mesma
cifra do formato 3 com os pedaços guardados em pacotes (§15); o formato 3
só é criado por opção oculta. Tudo o que este documento diz do formato 3
vale para o 4, salvo o que está no §15. Os formatos 1 e
2 (sem criptografia) continuam legíveis; o formato 2 só é criado por uma
opção oculta de compatibilidade (`apps/panda-cli/src/repo_cmds.rs:35-37`).

```text
senha ──Argon2id(sal 16 B, m,t,p)──► KEK_senha ─┐
                                                ├─ XChaCha20-Poly1305 ─► chave mestra (32 B aleatórios)
chave de recuperação ─HKDF-SHA-256(sal)─► KEK_rec ┘                        │
                                                        HKDF-SHA-256(info = "panda-backup/keyset-wrap/v1")
                                                                           ▼
                                                     keyset cifrado (XChaCha20-Poly1305):
                                                       chave de índice  (HMAC dos pedaços + semente do CDC)
                                                       chave de metadados (manifests, commits, journal)
                                                       chaves de dados [id ≥ 1] (objetos; a "atual" grava)
```

Todas as chaves (mestra, índice, metadados, dados, recuperação) são 32 bytes
do gerador do sistema (`getrandom::fill`, que no Windows usa
`ProcessPrng`/`BCryptGenRandom` segundo o comentário em
`crates/panda-crypto/src/lib.rs:55-59`). Uma chave toda zero é recusada como
falha do gerador (`lib.rs:66-74`). Nenhuma chave de dados é derivada da senha.

Primitivas (todas em `crates/panda-crypto/src/lib.rs`, que só compõe
bibliotecas — `lib.rs:3-5`):

| Uso | Primitiva | Biblioteca |
|---|---|---|
| AEAD de tudo que é cifrado | XChaCha20-Poly1305, chave 32 B, nonce 24 B, tag 16 B (`lib.rs:30-35`) | `chacha20poly1305` =0.11.0 |
| KEK da senha | Argon2id versão 0x13 (19), saída 32 B (`lib.rs:224-232`) | `argon2` =0.6.0 |
| Subchave do keyset, KEK da recuperação, chaves da adoção | HKDF-SHA-256 (`lib.rs:87-93, 441-444`) | `hkdf` =0.13.0 + `sha2` 0.11.3 |
| Id dos pedaços, semente do CDC, valor de conferência (formato 2) | HMAC-SHA-256 (`crates/panda-repository/src/chunker.rs:89-97`) | `hmac` =0.13.0 |
| Integridade sem chave do envelope, conferência da chave de recuperação, hash do cabeçalho | BLAKE3-256 | `blake3` 1.8.9 |
| Compressão antes da cifra | Zstandard nível 3, só quando reduz | `zstd` =0.14.5 |
| Catálogo local | SQLCipher (compatibilidade 4), chave bruta | `rusqlite` 0.43.0 (`bundled-sqlcipher-vendored-openssl`) |
| Guarda de segredos no computador | DPAPI, escopo do usuário, com entropia adicional | Windows (`CryptProtectData`) |

## 2. AEAD e nonces

- `seal(key, aad, plaintext)` gera nonce novo de 24 bytes do gerador do
  sistema a cada chamada e devolve `nonce ‖ texto cifrado ‖ tag`
  (`crates/panda-crypto/src/lib.rs:102-130`).
- `open` recusa entrada menor que 40 bytes e devolve o texto em
  `Zeroizing<Vec<u8>>`; qualquer falha vira `CryptoError::Auth`, sem expor
  conteúdo (`lib.rs:132-145`).
- Não há contador: a justificativa é não depender de estado que se perca
  numa queda e não sincronizar processos (`lib.rs:18-20`;
  `DECISIONS.md:524-527`).
- **Auditoria de nonces**: a verificação completa lê o nonce de **todo**
  arquivo cifrado (objetos, manifests, commits, journal, `keys\keyset`,
  `keys\password`, `keys\recovery`; no formato 4, também cada pedaço, o
  índice de cada pacote e os arquivos de `index\`: `pack.rs`, `pack_nonces`)
  e acusa repetição como
  `crypto.nonce_reused` (`crates/panda-repository/src/verify.rs:517-530, 535-625`).
  A auditoria junta nonces de chaves diferentes num só conjunto (o que só
  pode gerar alarme a mais, nunca a menos).

## 3. Envelope cifrado (versão 2)

Usado por objetos (`PBOB`), manifests (`PBMF`), commits (`PBCR`) e entradas
do journal (`PBJN`). Definição em `crates/panda-repository/src/envelope.rs:19-38`,
construção em `envelope.rs:199-224`, leitura em `envelope.rs:257-306`.

```text
offset tam  campo
0      4    magic (PBOB, PBMF, PBCR, PBJN)
4      2    versão do envelope = 2 (u16 LE)
6      1    codec (0 nenhum, 1 zstd)
7      1    cripto (1 = XChaCha20-Poly1305)
8      4    id da chave (u32 LE; 0 = metadados, ≥ 1 = dados)
12     4    reservado (= 0)
16     8    tamanho do selado (u64 LE)
24     n    selado = nonce (24) ‖ texto cifrado ‖ tag (16)
24+n   32   BLAKE3-256 dos bytes [0, 24+n)
```

- **AAD** = bytes `[0, 16)` do envelope ‖ contexto (`envelope.rs:214-216`,
  `envelope.rs:249-251`). Os bytes 16..24 (tamanho) **não** entram na AAD; o
  tamanho é conferido contra o arquivo antes (`envelope.rs:287-293`).
- **Contexto autenticado** (`envelope.rs:184-195`):
  `"panda-backup/envelope/v2\0" ‖ rótulo do tipo ‖ 0x00 ‖ id do repositório ‖ 0x00 ‖ nome lógico`.
  Rótulos: `header`, `object`, `manifest`, `commit`, `journal`, `index-key`,
  `keyset`, `password-slot`, `recovery-slot` e, no formato 4, `pack-index`,
  `repo-index` (`envelope.rs:112-127`). O id
  do repositório é um UUID canônico (`format.rs:393-395`). O nome lógico é o
  id do objeto em hex (objetos) ou o id do snapshot (manifest, commit,
  journal) (`crates/panda-repository/src/lib.rs:1111-1138`; `REPOSITORY_FORMAT.md:749-753`).
  Logo, o contexto autentica: **tipo, id do repositório, nome lógico**; e a
  AAD do prefixo autentica: **magic, versão do envelope, codec, algoritmo e
  id da chave**.
- **Ordem de verificação na leitura** (`lib.rs:1142-1169`): estrutura e
  BLAKE3 sem chave (`parse_encrypted`) → regra da chave → AEAD → descompressão
  limitada a `max_plain`.
- **Regra da chave por tipo** (`lib.rs:1157-1164`): objeto exige id ≥ 1 e
  usa a chave de dados com esse id; qualquer outro registro exige id 0 e usa
  a chave de metadados. Outra combinação → `UnknownKey`, antes de decifrar.
- **BLAKE3 externo**: separa "arquivo corrompido" (sem chave) de "conteúdo
  alterado/chave errada" (tag) (`envelope.rs:34-38`). Não é autenticação.
- **Gravação**: só objeto novo é comprimido e cifrado; o id vem antes
  porque entra no contexto (`crates/panda-repository/src/writer.rs:228-269`).
  Depois do flush e **antes** de publicar, o objeto é relido do
  temporário (mesmo handle) e decifrado para conferir; só então o rename
  (Fase 13e, ADR-038; `writer.rs`, `put_object`, e `lib.rs`,
  `stage_new`/`finish_publish`).

### 3.1 Compressão antes da cifra

`crates/panda-repository/src/codec.rs`: Zstandard nível 3 (`codec.rs:9`),
guardado comprimido **só se ficar menor** (`codec.rs:12-21`); a
descompressão nunca produz mais que o tamanho esperado (`codec.rs:24-39`),
que vem do manifest (objetos) ou do limite do tipo de registro
(`format.rs:120-122`: cabeçalho e registros 64 KiB, manifest 256 MiB). Isso
torna o tamanho cifrado dependente da compressibilidade (vazamento aceito,
R43; ver `02-modelo-de-ameacas.md`).

## 4. Cabeçalho

Arquivo `PANDA-REPOSITORY`, **em claro**, envelope v1 com BLAKE3 (sem
chave), JSON com campos desconhecidos recusados (`format.rs:361-436`). No
formato 3, `algorithms` precisa ser exatamente
`Algorithms::v3(min, avg, max)` (`format.rs:322-331, 404-419`):

```json
"codec": "zstd-3-if-smaller",
"crypto": "xchacha20poly1305",
"keys": { "kdf": "argon2id-v19", "subkeys": "hkdf-sha256",
          "keyset": "panda-keyset-v1", "recovery": "required" }
```

(`format.rs:48-49, 205-214`). O cabeçalho é **autenticado pelo keyset**: o
BLAKE3 dos bytes do arquivo de cabeçalho entra no contexto do keyset (§6).
Trocar qualquer campo faz o keyset não abrir (`repo.keys_invalid`)
(`crates/panda-repository/src/lib.rs:917-930`).

## 5. Chaves no repositório (`keys\`)

Cada arquivo é um **envelope v1** (BLAKE3, sem chave) cujo payload é o
conteúdo selado; gravação atômica por temporário + rename com
substituição, seguida de releitura (`lib.rs:474-501`). Limite de leitura
1 MiB (`lib.rs:89`).

| Arquivo | Magic | Conteúdo |
|---|---|---|
| `keys\password` | `PBKP` | slot da senha (104 bytes) |
| `keys\recovery` | `PBKR` | slot da chave de recuperação (104 bytes) |
| `keys\keyset` | `PBKY` | keyset cifrado |

(`crates/panda-repository/src/lib.rs:83-86`; magics em `envelope.rs:80-94`.)

### 5.1 Slot (arquivo de acesso)

`crates/panda-crypto/src/lib.rs:347-514`.

```text
0   1  versão = 1             1   1  tipo (1 senha, 2 recuperação)
2   2  reservado = 0          4  12  m_kib, t, p (3 × u32 LE; zeros na recuperação)
16 16  sal                   32  24  nonce
56 48  chave mestra cifrada (32) + tag (16)          total 104 bytes
```

- **AAD do slot** = `"panda-backup/key-slot/v1\0"` ‖ bytes `[0, 32)` do slot
  (versão, tipo, parâmetros **e sal**) ‖ contexto (`lib.rs:352, 386-395, 449-455`).
  O contexto é `envelope::context(tipo do slot, id do repositório, "")`
  (`crates/panda-repository/src/lib.rs:461-464`). Um slot com parâmetros
  trocados ou vindo de outro repositório não abre.
- **Sal**: 16 bytes novos a cada `wrap_master` (`lib.rs:402-403`).
- **Leitura** (`slot_info`, `lib.rs:457-486`): tamanho exato 104; versão 1;
  reservado zero; tipo 1 exige parâmetros válidos (§5.2), tipo 2 exige os
  três zeros. Tipo diferente do segredo oferecido → erro de formato
  (`lib.rs:496-502`).
- Senha errada ou slot alterado → `CryptoError::Auth`, traduzido em
  `repo.wrong_password` / `repo.wrong_recovery_key` (`crates/panda-repository/src/lib.rs:825-852`).

### 5.2 Argon2id (KEK da senha)

`crates/panda-crypto/src/lib.rs:152-242`.

- Argon2id, versão 0x13, saída 32 bytes, sal de 16 bytes, sem segredo nem
  dado associado do Argon2 (`hash_password_into`) (`lib.rs:224-232`).
- **Limites aceitos** (conferidos **antes** de rodar o Argon2, que roda
  antes de a tag do slot ser conferida — `lib.rs:174-199, 235-242`):

  | Parâmetro | Mínimo | Máximo |
  |---|---|---|
  | memória `m_kib` | 65 536 (64 MiB) | 1 048 576 (1 GiB) |
  | passadas `t` | 3 | 16 |
  | paralelismo `p` | 1 | 4 |

  O mínimo segue a segunda recomendação da RFC 9106 §4 (comentário em
  `lib.rs:166`). Os tetos existem para que um slot alterado não consiga
  pedir memória/tempo sem fim.
- **Calibração** (`lib.rs:201-221`): uma passada com 256 MiB, p=1, sal fixo
  `0x5a × 16` e senha fixa `"calibracao"`; `t = ceil(1 s / tempo de uma
  passada)`, limitado a [3, 16]. A CLI chama com alvo de 1 s
  (`apps/panda-cli/src/repo_cmds.rs:143-148`) no `repo init`, na troca e na
  redefinição de senha (`repo_cmds.rs:1027-1038`). Medido na máquina de
  desenvolvimento: 256 MiB, 6 passadas, 0,96–0,99 s por abertura
  (`REPOSITORY_FORMAT.md:866`).
- A opção oculta `--kdf-minimo` grava 64 MiB / t=3 / p=1 sem calibrar
  (`repo_cmds.rs:31-34, 143-146`); é usada pelos testes.
- **Política de senha**: só um mínimo de 10 caracteres Unicode (escalares,
  sem normalização) (`crates/panda-repository/src/lib.rs:88, 444-455`).

### 5.3 Chave de recuperação

`crates/panda-crypto/src/lib.rs:244-345`.

- **Geração**: 32 bytes aleatórios (`lib.rs:258-260`), obrigatória no
  formato 3 (`init_encrypted`, `crates/panda-repository/src/lib.rs:759`).
- **Formato de exibição**: 32 bytes da chave ‖ 3 bytes de conferência =
  35 bytes = 280 bits, em base32 RFC 4648 (alfabeto `A–Z2–7`, sem `=`),
  56 caracteres em 14 grupos de 4 separados por `-` (69 caracteres)
  (`lib.rs:246-249, 271-295`).
- **Conferência** = 3 primeiros bytes de
  `BLAKE3("panda-backup/recovery-check/v1\0" ‖ chave)` (`lib.rs:262-269`).
  Serve só contra erro de digitação (24 bits).
- **Leitura** (`lib.rs:297-338`): ignora hífens, espaços e caixa; exige 56
  caracteres do alfabeto e a conferência certa antes de qualquer tentativa
  de abrir.
- **KEK da recuperação** = `HKDF-SHA-256(sal = sal do slot, IKM = chave de
  recuperação, info = "panda-backup/recovery-kek/v1")`, 32 bytes
  (`lib.rs:353, 440-445`). Sem Argon2: a chave já tem 256 bits.
- **Exibição**: uma vez, logo depois de o repositório existir e antes de
  passos que podem falhar (`REPOSITORY_FORMAT.md:813-817`); no console é
  pedida de volta até conferir (`apps/panda-cli/src/repo_cmds.rs:187-217`);
  com `--json` vai no campo `recoveryKey`.
- **Troca** (`repo senha nova-recuperacao`): a nova é gerada, mostrada e
  conferida **antes** de gravar; só `keys\recovery` é substituído e relido
  (`crates/panda-repository/src/lib.rs:1054-1083`). A antiga deixa de abrir
  **este** repositório, mas continua abrindo cópias antigas (R46).

### 5.4 Keyset

`crates/panda-crypto/src/lib.rs:516-669`.

- **Conteúdo binário, versão 1** (`lib.rs:591-603, 605-643`):
  `versão u16 ‖ id da chave de dados atual u32 ‖ quantidade u32 ‖
  chave de índice (32) ‖ chave de metadados (32) ‖ (id u32 ‖ chave 32) × quantidade`,
  tudo LE. Decodificação exige tamanho exato, 1 a 1024 chaves de dados
  (`MAX_DATA_KEYS`, `lib.rs:521`), ids ≥ 1 sem repetição e a chave atual
  presente.
- **Cifra**: XChaCha20-Poly1305 com a subchave
  `HKDF-SHA-256(sem sal, IKM = chave mestra, info = "panda-backup/keyset-wrap/v1")`
  (`lib.rs:85-93, 519, 651-668`).
- **AAD** = `"panda-backup/keyset/v1\0"` ‖ contexto, com contexto =
  `envelope::context(keyset, id do repositório, hex(BLAKE3(bytes do arquivo de cabeçalho)))`
  (`crates/panda-crypto/src/lib.rs:520, 645-649`;
  `crates/panda-repository/src/lib.rs:466-472`).
- A chave mestra **só** cifra o keyset. Ela não cifra dados diretamente.

### 5.5 Criação (`init_encrypted`)

`crates/panda-repository/src/lib.rs:688-814`. Ordem: valida parâmetros e
senha → monta o cabeçalho e calcula o BLAKE3 dele (ainda sem gravar) → gera
mestra, keyset e chave de recuperação → sela keyset, slot de senha e slot de
recuperação → grava `keys\keyset`, `keys\recovery`, `keys\password` →
**abre de novo pelos dois caminhos** (senha e recuperação lidas do disco) e
reabre o keyset, exigindo a mesma mestra e o mesmo keyset → só então grava o
cabeçalho (sem substituir). Criação interrompida antes do cabeçalho deixa
`keys\` sem valor; um novo `init` na mesma pasta substitui esses arquivos
(`REPOSITORY_FORMAT.md:799-800`).

### 5.6 Abertura (`open_with`)

`crates/panda-repository/src/lib.rs:906-1010`. Lock exclusivo → lê o
cabeçalho (até 64 KiB) e calcula o BLAKE3 dos bytes → valida o JSON → no
formato 3: obtém a mestra pela credencial (§5.1/§5.3 ou chave lembrada §9)
→ abre o keyset com o contexto do cabeçalho → monta a chave de índice e o
divisor de pedaços → confere as pastas → recuperação de operações
interrompidas. Com a chave lembrada, falha do keyset vira
`repo.remembered_key_rejected` (`lib.rs:925-930`).

## 6. HKDF e subchaves por finalidade

Usos de HKDF-SHA-256 no código (lista completa, conferida por busca):

| Uso | Sal | IKM | info | Onde |
|---|---|---|---|---|
| Subchave que cifra o keyset | nenhum | chave mestra | `panda-backup/keyset-wrap/v1` | `crates/panda-crypto/src/lib.rs:87-93, 519, 655, 663` |
| KEK da chave de recuperação | sal do slot (16 B) | chave de recuperação | `panda-backup/recovery-kek/v1` | `lib.rs:353, 440-445` |
| Chave do catálogo em trânsito (adoção) | nenhum | chave de transporte K | `panda-agente/adocao/catalogo` | `apps/panda-cli/src/agente_cmds.rs:544` |
| Chave do pacote de segredos (adoção) | nenhum | chave de transporte K | `panda-agente/adocao/segredos` | `apps/panda-cli/src/agente_cmds.rs:547` |

As chaves de índice, metadados e dados **não** são subchaves: são
aleatórias e independentes, guardadas no keyset (`lib.rs:549-556`). Ver
divergência D5 no `README.md`.

## 7. Identificador dos pedaços (HMAC) e divisão por conteúdo (CDC)

`crates/panda-repository/src/chunker.rs`.

- **Chave**: a chave de índice do keyset (`crates/panda-repository/src/lib.rs:931-937`).
- **Id do pedaço** = `HMAC-SHA-256(chave de índice, "panda-backup/chunk-id/v1\0" ‖ pedaço em claro)`,
  32 bytes, 64 hex, sem truncamento (`chunker.rs:25, 89-102`). É o nome do
  arquivo do objeto e entra no contexto AEAD do objeto.
- **Semente do CDC** = 8 primeiros bytes (LE) de
  `HMAC-SHA-256(chave de índice, "panda-backup/cdc-seed/v1\0")`, com 0
  trocado por 1 (`chunker.rs:27, 110-116`).
- **Divisão**: FastCDC 2020 do crate `fastcdc` =5.0.0 (`cut_gear`,
  `select_masks`, normalização nível 1), leitura própria com buffer do
  tamanho máximo do pedaço (`chunker.rs:137-213`). A semente entra pela
  função `get_gear_with_seed`, que faz **XOR de cada entrada da tabela GEAR
  com a semente** (e da tabela deslocada com `semente << 1`) — código da
  dependência, `fastcdc` 5.0.0 `src/v2020/mod.rs:268-285`. Ver D2 e P1.
- **Tamanhos**: padrão 256 KiB / 1 MiB / 4 MiB; limites aceitos 64 B–1 MiB,
  256 B–4 MiB, 1 KiB–8 MiB, pares e em ordem (`chunker.rs:41-60`); fixos
  por repositório e gravados no cabeçalho (autenticado pelo keyset).
- **Reaproveitamento (deduplicação)**: se o objeto já existe, ele é lido,
  decifrado e **comparado byte a byte** com o pedaço novo; diferente →
  `repo.object_corrupt`, nunca sobrescrito (`writer.rs:256-262, 300-317`).
- **Leitura**: decifra, descomprime, exige o tamanho do manifest e
  **recalcula o HMAC** e compara com o nome (`lib.rs:1181-1194, 1222-1229`).
- Com a mesma chave de índice se calculam id e semente (separados por
  domínio). A chave de índice **nunca muda** (mudaria todos os nomes)
  (`REPOSITORY_FORMAT.md:828-829`).

## 8. Rotação, troca de senha e o que não é revogado

- **Rotação da chave de dados**: só no formato. `rotate_data_key` acrescenta
  uma chave (id = maior + 1) e a torna atual; as antigas continuam no keyset
  para ler (`crates/panda-crypto/src/lib.rs:579-589`). Não há comando; só um
  método de teste (`crates/panda-repository/src/lib.rs:1093-1109`). Objetos
  já existentes são reaproveitados com a chave antiga (não recifrados).
- **Rotação das chaves de índice, metadados ou mestra**: não existe.
- **Troca de senha** (`repo senha trocar`): gera um slot novo (sal novo,
  Argon2id recalibrado) para a **mesma chave mestra** e substitui só
  `keys\password`, com releitura (`lib.rs:1017-1052`). Nenhum dado é recifrado.
- **Redefinição** (`repo senha redefinir`): abre com a chave de recuperação e
  grava um slot de senha novo (mesmo caminho).
- **O que a troca de senha NÃO revoga** (R46, `docs/RISKS.md:52`):
  - qualquer cópia antiga do repositório, ou só do arquivo `keys\password`
    antigo, continua abrindo com a senha antiga (a chave mestra é a mesma);
  - cópias em destinos até o próximo envio (`SECURITY.md:450-452`);
  - no destino S3 imutável, a fatia antiga fica como versão travada e
    continua sendo estendida (R87, `docs/RISKS.md:94`);
  - a chave mestra lembrada em outro computador;
  - quem já leu a chave mestra ou o keyset (memória, chave lembrada) lê tudo,
    antes e depois.
  Revogação real exigiria nova chave mestra e recifrar o keyset e os dados;
  está fora do produto atual.

## 9. "Lembrar neste computador" (chave mestra lembrada)

- Guarda a **chave mestra** (não a senha) fora do repositório, em
  `<pasta de chaves do usuário>\<id do repositório>.key`
  (`apps/panda-cli/src/secrets.rs:120-123`; a pasta padrão documentada é
  `%LOCALAPPDATA%\PandaBackup\keys`, `REPOSITORY_FORMAT.md:820-825`).
- Arquivo: `PBMK` ‖ versão 1 ‖ proteção 1 (DPAPI usuário) ‖ reservado 0 ‖
  tamanho u32 LE ‖ blob DPAPI (`crates/panda-keystore/src/lib.rs:119-186`).
- DPAPI escopo do usuário, `CRYPTPROTECT_UI_FORBIDDEN`, entropia adicional
  `"PANDA BACKUP / repository master key / v1 / " ‖ id do repositório`
  (`crates/panda-keystore/src/lib.rs:121-129`; `dpapi.rs:21-94`). Gravação
  com substituição e releitura (`lib.rs:135-156`).
- Uso: a CLI tenta a chave lembrada antes de pedir a senha
  (`apps/panda-cli/src/secrets.rs:146-172`) e abre com
  `Credentials::Master` (`crates/panda-repository/src/lib.rs:429-436, 824`).
  Não há outra prova além de o keyset abrir com ela.
- É opcional e desligada por padrão; é o que permite o monitor e as tarefas
  do serviço rodarem sem senha. Qualquer programa rodando como o usuário
  consegue usá-la (R42). Pelo serviço, operações que reduzem proteção
  ignoram a chave lembrada e exigem administrador + senha (`SECURITY.md:138-140`).
- `repo senha esquecer` apaga o arquivo; o repositório não muda.

## 10. Catálogo SQLCipher e chave protegida por DPAPI

- O catálogo (`catalog.db`) guarda caminhos, nomes, histórico, alertas,
  destinos e auditoria. Cifrado com SQLCipher embutido (`rusqlite` 0.43.0,
  feature `bundled-sqlcipher-vendored-openssl`, `Cargo.toml:72`).
- **Chave**: 32 bytes aleatórios (`crates/panda-keystore/src/lib.rs:65-75`),
  passados como **chave bruta** `x'<64 hex>'` (sem PBKDF2 do SQLCipher)
  montada sem cópias em `String` (`lib.rs:77-89`) via `sqlite3_key_v2`
  (`crates/panda-catalog/src/lib.rs:514-528`). Depois: `cipher_log_level =
  NONE` e `cipher_compatibility = 4` (`crates/panda-catalog/src/lib.rs:63, 495-512`);
  a primeira leitura falha com chave errada.
- **Arquivo `catalog.key`**: `PBCK` ‖ versão 1 ‖ proteção 1 ‖ reservado ‖
  tamanho u32 LE ‖ blob DPAPI (`crates/panda-keystore/src/lib.rs:9-18, 263-331`).
  Entropia adicional DPAPI: `"PANDA BACKUP / catalog key / v1"`
  (`lib.rs:33-36`). Nunca sobrescrito; nunca regenerado se faltar
  (`lib.rs:263-291`).
- **Integridade**: `PRAGMA cipher_integrity_check` (HMAC das páginas) na
  verificação (`crates/panda-catalog/src/lib.rs:586`).
- **Algoritmos efetivos** (cifra e HMAC por página, KDF interno): são os
  padrões da compatibilidade 4 do SQLCipher; o código não os fixa
  individualmente. `DATABASE.md:129` diz "AES-256 + HMAC por página". Ver N5.
- **Serviço do Windows**: o catálogo do serviço usa o mesmo código sob a
  conta virtual do serviço (DPAPI da conta do serviço) (`SECURITY.md:121-124`).
- O catálogo **não** guarda chave de repositório nem senha. A ideia de
  envelopar a chave do catálogo com a chave mestra do repositório
  (`DECISIONS.md:144-145`) não foi feita.

## 11. Senhas e segredos de destinos (DPAPI)

- Senha SFTP, frase da chave SSH, segredo de acesso S3 e senha da pasta de
  rede cadastrada pelo administrador: arquivo `destino-<id>.segredo` na
  pasta de chaves (`apps/panda-cli/src/secrets.rs:174-180`), formato `PBDS`
  igual ao de `catalog.key`, DPAPI usuário, entropia
  `"PANDA BACKUP / destination secret / v1 / " ‖ id do destino`, até 1024
  bytes de UTF-8, releitura depois de gravar
  (`crates/panda-keystore/src/lib.rs:188-261`).
- Pelo serviço, o mesmo código roda na conta do serviço (DPAPI dela)
  (`SECURITY.md:188-194`).
- O segredo S3 nunca trafega: só assina pedidos (SigV4 própria com HMAC-SHA-256,
  `crates/panda-storage/src/s3/sigv4.rs:89-136`). HTTPS obrigatório, HTTP só
  para `127.0.0.1`/`localhost`/`[::1]` (`crates/panda-storage/src/s3/mod.rs:115, 126-162`).

## 12. Adoção pelo serviço (chave de transporte)

`apps/panda-cli/src/agente_cmds.rs`. Ao entregar os backups ao serviço:

1. A CLI do usuário gera uma chave de transporte K de 32 bytes
   (`agente_cmds.rs:764-765`).
2. Deriva por HKDF a chave do catálogo em trânsito e a chave do pacote
   (`agente_cmds.rs:539-548`, ver §6).
3. Copia o catálogo SQLCipher para uma pasta de transferência, recifrado com
   a chave derivada (`crates/panda-catalog/src/lib.rs:728-797`).
4. Sela um pacote JSON com as chaves mestras lembradas (hex) e os segredos
   de destinos com `panda_crypto::seal` (XChaCha20-Poly1305), AAD fixa
   `"PANDA BACKUP / agente / adocao / v1"` (`agente_cmds.rs:489, 773-778`).
5. K só passa pelo pipe local para o serviço, que deriva as mesmas chaves,
   abre o pacote, importa o catálogo com uma chave nova DPAPI **dele** e
   regrava cada segredo com DPAPI da conta dele
   (`agente_cmds.rs:906-961`; `crates/panda-catalog/src/lib.rs:799-815`).
6. Antes de mudar permissões, cada pasta listada no catálogo tem de ser um
   repositório PANDA com o mesmo id do catálogo, sem junção, e fora das
   pastas do sistema e das raízes (correção A5 da revisão interna,
   `06-revisao-interna-2026-12-11.md`).

## 13. Cópias (destinos) e fatias de chave

- Uma cópia é o mesmo repositório, byte a byte; o envio **não usa a senha**
  (os arquivos já vão cifrados) (`SECURITY.md:439-440`).
- `keys\keyset`, `keys\password`, `keys\recovery` ("fatias de chave") são os
  únicos arquivos substituídos no lugar; todo o resto é criado sem
  sobrescrever (`REPOSITORY_FORMAT.md:949-954`;
  `crates/panda-engine/src/destination.rs:1707-1742`). Assim, depois de uma
  troca de senha, a cópia passa a abrir só com a senha nova **a partir do
  próximo envio**.
- O download nunca substitui chaves locais diferentes das da cópia
  (`destination.download_keys_differ`, `destination.rs:2406`).
- Troca de fatia é registrada na auditoria (`destination.keys_sent`,
  `destination.rs:1399`) para a linha do tempo do destino imutável não a
  confundir com ataque.

## 14. Destino S3 imutável (Object Lock)

`crates/panda-storage/src/s3/mod.rs`; `DECISIONS.md:1229-1384` (ADR-024);
`SECURITY.md` §8.4.

- A garantia é do servidor (versionamento + Object Lock); o app só **prova**
  e **mantém**. O app nunca configura o bucket.
- **Prova no cadastro** (`prove_lock`, `s3/mod.rs:973`): objeto de prova
  novo em `tmp/` (`If-None-Match: *`) precisa voltar com modo COMPLIANCE ou
  GOVERNANCE e data de retenção ≥ agora + N dias − 1 h; apagar a versão
  precisa dar **403**; em GOVERNANCE, tenta apagar com
  `x-amz-bypass-governance-retention: true` e recusa o cadastro se
  conseguir (`s3/mod.rs:1021`).
- **Cada envio** relê cada objeto e confere modo e data (`require_lock`,
  `s3/mod.rs:941`); falha = envio interrompido sem publicar commit.
- **Extensão** (`ensure_retention`/`extend_retention`, `s3/mod.rs:1123-1175`):
  quando a menor trava garantida chega a N/2 dias, estende todas as versões
  (inclusive fatias de chave antigas) para agora + 1,5 × N.
- **Leitura num ponto no tempo** (`view_as_of`, `s3/mod.rs:1227`) pela data
  do servidor (`LastModified`).
- Todo `PUT` leva `x-amz-checksum-sha256` e
  `x-amz-sdk-checksum-algorithm: SHA256` (`s3/mod.rs:613-617`); gravação
  condicional (`If-None-Match`/`If-Match`) é exigida e provada
  (`s3/mod.rs:1327-1392`).
- Fatias de chave antigas ficam travadas e continuam decifráveis com a
  senha antiga por quem lê o bucket (R87).

## 15. Formato 4: pedaços em pacotes (Fases 14b e 14c)

Padrão dos repositórios novos desde a 14c (`REPOSITORY_FORMAT.md` §15,
`DECISIONS.md` ADR-040 e ADR-041; código em
`crates/panda-repository/src/pack.rs` e `gc.rs`). **A cifra de cada pedaço
não muda**: o envelope de um pedaço dentro do pacote é byte a byte o objeto
do formato 3 (§3: chave de dados, contexto com o id do pedaço). O que muda
é onde ele fica.

- **Pacote** (`packs\xx\<64 hex>`): `"PBPK" ‖ versão u16 ‖ 0 u16 ‖
  envelopes dos pedaços ‖ índice do pacote ‖ I u64 ‖ n u32 ‖ "PBPT"`.
  **Nome = BLAKE3 do arquivo inteiro** (conferível sem chave, como os
  manifests). Leitura limitada a 64 MiB.
- **Índice do pacote**: envelope cifrado `PBPX` (chave de **metadados**,
  id 0; rótulo de contexto `pack-index`; nome lógico = BLAKE3 hex dos bytes
  `[0, I)` do pacote, isto é, de tudo o que vem antes dele). Conteúdo:
  `(id do pedaço, posição, tamanho)` de cada envelope; as entradas têm de
  cobrir `[8, I)` em ordem, sem buraco, sobreposição nem id repetido
  (`decode_pack_index`, `entries_ok`).
- **Índice do repositório** (`index\<64 hex>`): envelope `PBIX` (chave de
  metadados, rótulo `repo-index`, nome lógico `index`; nome do arquivo =
  BLAKE3 do envelope) com as entradas de muitos pacotes. É só um mapa: pode
  ser refeito a partir dos índices dos pacotes (`repo indice --refazer`).
  Arquivo que não autentica não impede a abertura; os pedaços dele ficam
  ausentes e a coleta é bloqueada até refazer.
- **Leitura de um pedaço** (`read_packed`): localiza no índice → lê só o
  intervalo do envelope → mesmo caminho do formato 3 (estrutura e BLAKE3
  sem chave → regra da chave → AEAD com o contexto do id → descompressão
  limitada → HMAC recalculado = id). O pacote não precisa ser lido inteiro.
- **Conferência com a chave** de um pacote inteiro (`open_pack`, usada na
  verificação completa, no monitor, no reempacotamento e para refazer o
  índice): rodapé → índice do pacote autenticado (o contexto amarra o
  índice aos bytes anteriores) → cada envelope autenticado e com HMAC =
  id. **Sem chave** (`check_pack_bytes`, usado pelas cópias e pelo
  inventário): nome = BLAKE3, rodapé, estrutura de cada envelope
  (`parse_encrypted`) e do envelope do índice. O tamanho declarado de
  cada envelope é somado sem estouro e limitado a 64 MiB (`sealed_len_at`;
  correção A1: um pacote plantado com tamanho perto de 2^64 derrubava o
  processo).
- **Gravação**: igual aos objetos (temporário → flush → releitura pelo
  mesmo handle e comparação byte a byte → rename sem substituir).
- **Reempacotamento** (14c, coleta de lixo): copia **byte a byte** o
  envelope de cada pedaço em uso, depois de autenticá-lo, para um pacote
  novo. O mesmo envelope (mesmo nonce, mesmo texto cifrado) passa a
  existir em dois pacotes até o antigo ser apagado — e, nas cópias em
  destinos, que só acrescentam, para sempre. Como o id do pedaço é o HMAC
  do conteúdo, mesmo id + mesma chave + mesmo nonce = mesmo texto: é uma
  cópia do mesmo texto cifrado, não reuso de nonce. A auditoria de nonces
  (`nonce_audit`) conta esses casos à parte (`same_envelope`) só quando o
  id do pedaço **e** o BLAKE3 final do envelope são iguais (correção A4);
  acusa como reuso qualquer outro nonce repetido.
- **Coleta** (`gc.rs`, `pack_plan`, `repack`): antes de apagar um pacote
  fora do índice, e antes de deixar de copiar um pedaço no
  reempacotamento, a outra cópia do pedaço é conferida com a chave
  (`check_packed_chunk`); só existir o arquivo do outro pacote não basta
  (correção A2).
- **Visível sem a senha** (§3.1, R43): a listagem de arquivos mostra só
  pacotes de ~16 MiB, mas o prefixo em claro de cada envelope (bytes
  16..24, tamanho do selado) continua legível por quem tem o conteúdo do
  pacote: o ganho no R43 é **parcial**.

## 16. Formato 5 (R140): tabela da chave e preenchimento Padmé

Padrão dos repositórios novos depois da `1.0.0` (`REPOSITORY_FORMAT.md`
§16, `DECISIONS.md` ADR-044). Igual ao formato 4, com:

- **Tabela GEAR inteira da chave** (`IndexKey::cdc_gear`, `chunker.rs:125`;
  `Chunker::with_gear`, `chunker.rs:172`): entrada `i` = 8 primeiros
  bytes (LE) de `HMAC-SHA-256(chave de índice,
  "panda-backup/cdc-gear/v2\0" ‖ i)`; a segunda tabela do FastCDC 2020 é a
  primeira deslocada de 1 bit (como no `fastcdc`). Não há semente de 64
  bits. Golden da tabela conferido com o `hmac` do Python.
- **Padmé nos objetos** (`codec.rs:34-63`): conteúdo guardado (comprimido
  ou não) + `0x80` + zeros até `Padmé(n + 1)`; codecs `2`/`3` no prefixo
  (na AAD). Na leitura: forma única exigida (marca, só zeros, tamanho
  exato). Regra conferida antes de decifrar (`lib.rs:1187`): no formato 5
  todo objeto tem codec 2/3 e nenhum outro registro tem; nos formatos 3/4
  codec 2/3 é recusado.
- **Ainda visível**: tamanho arredondado de cada pedaço (prefixo em
  claro), quantidade de pedaços por pacote e deduplicação. Ver P1 e P29.
