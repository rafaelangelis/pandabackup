# REPOSITORY FORMAT --- Formato persistente

## 1. Objetivos

Formato versionado, independente do catálogo, verificável, recuperável
após crash e extensível sem quebrar repositórios existentes.

## 2. Componentes lógicos

-   Header: UUID do repositório, versão de formato, parâmetros de
    KDF/crypto e identificadores de algoritmo.
-   Key envelope: chave mestra protegida, salts e parâmetros de
    derivação.
-   Objects: blocos comprimidos e criptografados, identificados por
    HMAC.
-   Manifests: lista autenticada de caminhos/versões e sequência de
    chunks.
-   Commit records: publicação de snapshots concluídos.
-   Journal: operações pendentes e recuperação.
-   Catalog: índice local reconstruível.

## 3. Imutabilidade

Objetos e manifests publicados são imutáveis. Atualizações geram novos
objetos/manifests. Um commit referencia uma raiz de manifest e somente é
publicado quando dependências necessárias estão persistidas.

## 4. Identificador de chunk

`chunk_id = HMAC-SHA-256(index_key, domain || plaintext_chunk)`. Usar
truncamento somente após análise de risco e especificação. O ID não deve
expor hash público do conteúdo. Repositórios distintos devem ter chaves
distintas.

## 5. Pipeline de objeto

1.  Receber bytes do chunk.
2.  Calcular identificador HMAC.
3.  Consultar índice.
4.  Se existente e íntegro, reutilizar referência.
5.  Se novo, comprimir com Zstandard quando houver ganho.
6.  Criar envelope com codec/versão/tamanho.
7.  Criptografar com AEAD e nonce único.
8.  Persistir como objeto temporário.
9.  Flush/sync conforme suporte do destino.
10. Verificar leitura e autenticação quando exigido.
11. Promover para objeto imutável.
12. Referenciar no manifest.

Não comprimir dados já comprimidos se o resultado não for menor.
Registrar codec por objeto.

## 6. Manifests

Manifest deve conter: - versão de formato; - repository UUID; - snapshot
UUID; - timestamps UTC; - entradas de arquivos e diretórios; - metadados
necessários à restauração; - sequência de chunk IDs e comprimentos; -
tombstones para exclusões; - hash do conteúdo completo; - política de
preservação de atributos; - autenticação criptográfica.

Caminhos e nomes devem ser criptografados. Definir política para ACLs
NTFS, streams alternativos, hard links, junctions, symlinks, reparse
points e permissões.

## 7. Commit e recuperação

Estados: pending → committed ou failed/degraded. - Escrever objetos. -
Escrever manifest temporário. - Persistir e validar. - Publicar
manifest. - Escrever commit record. - Atualizar catálogo. Após crash,
recovery deve detectar operações incompletas, verificar dependências e
concluir ou abandonar sem publicar snapshot falso.

## 8. Destinos não POSIX

Não assumir rename atômico ou fsync equivalente em SMB, SFTP ou object
storage. Definir estratégia por provider: upload de objeto temporário,
verificação, commit marker final e leitura de confirmação.

## 9. Compatibilidade

-   Versionar formato e algoritmo.
-   Rejeitar versões desconhecidas com erro claro, sem sobrescrever.
-   Migração deve ser explícita, testada e reversível quando possível.
-   Manter ferramenta de verificação e exportação.
-   Não alterar formato silenciosamente.

## 10. Formato v1 implementado (Fases 2–3) — experimental, sem criptografia

> **Não guarde dados reais num repositório v1.** Ele não tem criptografia
> nem autenticação com chave (Fases 6–7). O cabeçalho declara
> `stability = "experimental-unencrypted"` e a CLI avisa em toda gravação.
> Compatibilidade prometida: versões futuras continuarão **lendo** o v1
> para verificar e restaurar. Desde a Fase 6, repositórios novos nascem no
> formato 2 (§11); um repositório v1 continua v1 (sem migração automática).

### 10.1 Layout

```
<repositório>\
  PANDA-REPOSITORY      cabeçalho (gravado uma vez; nunca alterado)
  repo.lock             lock exclusivo entre processos (nunca apagado)
  objects\ab\<id>       pedaços de conteúdo; <id> = 64 hex, "ab" = 2 primeiros
  manifests\<id>        lista de arquivos de um snapshot
  commits\<snapshot>    registro de commit (nome = UUID do snapshot)
  journal\<snapshot>    snapshot em andamento
  tmp\                  gravações temporárias
```

A pasta recebe DACL protegida (usuário + SYSTEM) quando o sistema de
arquivos permite; a CLI informa se não foi possível. Junctions/symlinks
como raiz ou subpastas do repositório são recusados.

### 10.2 Envelope (todos os arquivos, exceto `repo.lock`)

| Offset | Tamanho | Campo |
|---|---|---|
| 0 | 4 | magic: `PBRH` cabeçalho, `PBOB` objeto, `PBMF` manifest, `PBCR` commit, `PBJN` journal, `PBIK` chave (formato 2, §11.3) |
| 4 | 2 | versão do formato, u16 LE = 1 |
| 6 | 1 | codec: 0 = nenhum |
| 7 | 1 | criptografia: 0 = nenhuma |
| 8 | 8 | tamanho do payload n, u64 LE |
| 16 | n | payload |
| 16+n | 32 | BLAKE3-256 dos bytes [0, 16+n) |

O BLAKE3 final é o **identificador** de objetos e manifests (nome do
arquivo). Ele detecta corrupção e truncamento; não detecta falsificação
deliberada (quem altera pode recalcular). Versão, codec ou criptografia
desconhecidos → erro `repo.unsupported_format`, nada é alterado.

### 10.3 Payloads

- **Objeto:** bytes do pedaço, sem transformação. Segmentação fixa de
  8 MiB (8 388 608 bytes): todos os pedaços de um arquivo têm esse tamanho,
  menos o último; arquivo vazio = zero pedaços.
- **Cabeçalho, manifest, commit, journal:** JSON UTF-8, `camelCase`,
  campos desconhecidos recusados.
  - Cabeçalho: `format = "panda-backup-repository"`, `formatVersion`,
    `repositoryId`, `createdAt`, `createdByAppVersion`, `stability`,
    `algorithms` (`envelopeHash = blake3-256`,
    `objectId = blake3-256-of-envelope`, `contentHash = blake3-256`,
    `segmentation = fixed`, `segmentSize = 8388608`, `codec = none`,
    `crypto = none`).
  - Manifest **versão 1** (Fase 2): `formatVersion = 1`, `repositoryId`,
    `snapshotId`, `createdAt`, `preservation = "content-only"`, `entries[]`
    com `path` (lista de componentes), `kind = "file"`, `size`,
    `contentHash` (BLAKE3 do arquivo inteiro) e `segments[]` (`objectId`,
    `len`). Manifest **versão 2** (Fase 3, gravada agora): §10.8.
  - Commit: `formatVersion`, `repositoryId`, `snapshotId`, `manifestId`,
    `startedAt`, `committedAt`, `entryCount`, `logicalBytes`, `objectCount`.
  - Journal: `formatVersion`, `repositoryId`, `snapshotId`, `startedAt`,
    `appVersion`.
- **Nomes:** string JSON quando o nome é UTF-16 válido; senão
  `{"wtf16": [unidades UTF-16]}` (nomes do Windows com surrogates isolados),
  sem perdas. A forma `wtf16` de um nome válido é recusada (forma canônica
  única). Recusados também: vazio, `.`, `..`, `\ / : * ? " < > |`,
  caracteres de controle e mais de 255 unidades. Caminhos repetidos
  (sem diferenciar maiúsculas) são recusados.
- **Política de preservação:** manifest v1 = só conteúdo; manifest v2 =
  conteúdo, datas de criação/modificação e atributos somente leitura,
  oculto e sistema (§10.8). ACLs, dono, streams alternativos e hard links
  ficam para a Fase 8; a entrada `preservation` registra a política.
- **Limites de leitura:** cabeçalho, commit e journal 64 KiB; manifest
  256 MiB; objeto = tamanho do pedaço + 48.

### 10.4 Protocolo de commit (disco local)

Toda publicação: arquivo novo em `tmp\` → `FlushFileBuffers` → `MoveFileExW`
com `MOVEFILE_WRITE_THROUGH` e **sem** substituir → releitura e conferência.

1. Catálogo: snapshot `pending`.
2. `journal\<snapshot>`.
3. Cada pedaço vira objeto. Objeto já existente com o mesmo id é relido e
   conferido antes de ser reaproveitado; se estiver corrompido, erro
   `repo.object_corrupt` e **nada é sobrescrito**.
4. Manifest publicado, relido e validado.
5. `commits\<snapshot>` publicado e relido. **O snapshot existe a partir
   daqui, e só daqui.**
6. Journal removido; catálogo `committed`.

### 10.5 Recuperação (ao abrir, sob o lock)

- Journal com commit válido → concluído (journal removido).
- Journal sem commit → abandonado (journal removido); objetos e manifest
  que ele chegou a publicar ficam **órfãos e nunca são apagados** (a coleta
  é da Fase 10); `repo verify` os conta.
- Journal com commit ilegível → mantido; `repo verify` acusa.
- Arquivos em `tmp\` são de gravações não publicadas e são removidos
  (contados no relatório e na auditoria).
- O catálogo é então sincronizado com os commits (`catalog sync`): sem
  commit válido → `failed`; commit com algo faltando → `degraded`.

### 10.6 Verificação

- **Rápida** (`repo verify`): cabeçalho, cada commit, cada manifest (hash
  e validação) e presença/tamanho de cada objeto referenciado. **Não**
  relê o conteúdo dos objetos: uma alteração do mesmo tamanho só é vista
  pela completa.
- **Completa** (`repo verify --full`): relê cada objeto, confere o hash do
  envelope e recalcula o BLAKE3 de cada arquivo a partir dos pedaços.
- No catálogo, a sincronização rápida pode rebaixar um snapshot para
  `degraded`, mas só uma verificação completa sem problemas o devolve a
  `committed`.

### 10.7 Limites conhecidos do v1

- Sem criptografia/autenticação (Fase 7); ids BLAKE3 sem chave revelam
  igualdade de conteúdo a quem lê o repositório (o formato 2, §11, usa
  HMAC com chave por repositório).
- O Windows não oferece flush de diretório sem privilégios; a durabilidade
  do rename depende de `MOVEFILE_WRITE_THROUGH` (NTFS local).
- Um processo por vez: leitores (`list`, `verify`) também tomam o lock.
- Só disco local; destinos de rede/nuvem terão protocolo próprio (§8, Fase 9).

### 10.8 Manifest versão 2 (Fase 3)

O cabeçalho do repositório, o envelope, os objetos, o commit e o journal
**não mudaram**. Só o manifest ganhou versão nova (`formatVersion = 2`,
`preservation = "content-times-basic-attributes"`):

| Campo | Onde | Conteúdo |
|---|---|---|
| `sourceLabel` | manifest, opcional | nome da pasta de origem (o caminho completo fica só no catálogo cifrado) |
| `kind` | entrada | `"file"` ou `"directory"` |
| `contentHash`, `segments` | entrada | só em arquivos (pastas: tamanho 0, sem os dois campos) |
| `times` | entrada, opcional | `{created, modified}` em FILETIME (100 ns desde 1601, UTC), sem conversão |
| `attributes` | entrada, opcional | só os bits 0x1 (somente leitura), 0x2 (oculto), 0x4 (sistema) |
| `skipped[]` | manifest, opcional | itens da origem **não copiados**: `path`, `reason`, `detail` (≤ 256 caracteres) |

Regras extras de validação: cada pasta vem antes do que está dentro dela
(toda entrada com mais de um componente precisa da pasta-mãe já listada);
arquivo e pasta não podem ter o mesmo caminho (sem diferenciar
maiúsculas). Motivos de `skipped`: `link`, `cloudOnly`, `inUse`,
`accessDenied`, `changedDuringRead`, `invalidName`, `nameCollision`,
`tooDeep`, `vanished`, `repository`, `unsupported`, `readError`. Itens
de `skipped` nunca são restaurados; servem para que nada seja descartado
em silêncio.

**Leitura de versões.** O leitor olha `formatVersion` antes do resto:
versão desconhecida gera `repo.unsupported_format` ("atualize o
aplicativo") e, na verificação, `manifest.unsupported_version`; nunca é
tratada como corrupção.

**Compatibilidade.** Esta versão lê manifests v1 e v2. O teste
`phase_2_repository_v1_still_lists_verifies_and_restores` usa um
repositório gravado pelo binário da Fase 2 (`crates/panda-restore/tests/
fixtures/repo-v1-fase2`, imutável) e confere listar, verificar e
restaurar byte a byte.

**Rollback.** Não há migração de dados: snapshots v1 continuam v1;
snapshots novos são v2. Se o aplicativo da Fase 2 for usado de novo, ele
mostra os snapshots v2 como `degraded` ("versão de formato não
suportada"), mas não apaga nem altera nada; voltar ao aplicativo atual e
rodar `repo verify --full` devolve o estado `committed`.

### 10.9 Restauração (Fase 3)

1. Confere o snapshot (rápida); `degraded` é recusado.
2. Cria `<destino>.panda-parcial-<8 hex>` ao lado do destino. O destino
   não pode existir e não pode ficar dentro do repositório.
3. Cada arquivo é criado com `create_new` (nunca sobrescreve), montado a
   partir dos objetos (cada um conferido pelo envelope e pelo id),
   recebe flush, é **relido do disco** e comparado com o `contentHash`.
4. Datas e atributos dos arquivos; das pastas por último, das mais fundas
   para as mais rasas. Falha de metadado vira aviso no relatório (o
   conteúdo já foi conferido).
5. A pasta parcial é renomeada para o destino (`MoveFileExW` sem
   substituir). Só então a restauração está concluída.

Se algo falhar ou o processo cair, o destino não aparece; a pasta parcial
fica no disco (nunca é apagada automaticamente) e a CLI avisa dela.
Manifests v1 não listam pastas: as pastas intermediárias são criadas
conforme necessário.

### 10.10 Manifest versão 3 (Fase 5)

Só o manifest mudou (`formatVersion = 3`; `preservation` continua
`"content-times-basic-attributes"`). Cabeçalho, envelope, objetos, commit
e journal são os mesmos.

| Campo | Onde | Conteúdo |
|---|---|---|
| `sourceIdentity` | manifest, opcional | identidade da pasta de origem: `"<volume 16 hex>:<File ID 32 hex>"` (49 caracteres, hex minúsculo) |
| `fileId` | entrada, opcional | File ID NTFS de 128 bits do arquivo ou pasta (32 hex minúsculos) |

Os dois campos são **recusados** em manifests v1/v2 (versão que não os
define não pode trazê-los). Ausência é permitida (identidade que não
pôde ser lida). Uso: reconhecer renomeação e movimentação na linha do
tempo (DATABASE.md §8.9); o caminho continua sendo o fio da história e o
File ID só liga caminho antigo → caminho novo quando o ID **saiu** do
caminho antigo e era único no snapshot anterior (hard links são
ambíguos e não contam). Gravações por arquivo temporário + troca (Word,
Excel) mudam o ID mas mantêm o caminho: continuam a mesma história.

**Compatibilidade.** Esta versão lê v1, v2 e v3. Testes com repositórios
gravados pelos binários antigos (imutáveis):
`phase_2_repository_v1_still_lists_verifies_and_restores`
(`fixtures/repo-v1-fase2`) e
`phase_3_repository_v2_still_lists_verifies_and_restores`
(`fixtures/repo-v2-fase3`, dois snapshots da mesma pasta com subpasta,
pasta vazia, Unicode e junction não copiada); os dois também são
indexados na linha do tempo (`snapshots_from_earlier_phases_are_indexed`).

**Rollback** (conferido com o binário da Fase 3 em 2026-12-04):
- Repositório: o aplicativo antigo mostra snapshots v3 como `DEGRADADO`
  (`manifest.unsupported_version`, "atualize o aplicativo"), recusa
  restaurá-los e **não altera nada** (SHA-256 de todos os arquivos igual
  antes e depois). Snapshots v1/v2 continuam normais. Voltar ao
  aplicativo atual e rodar `repo verify --full` devolve `Resultado: OK`.
- Catálogo: o aplicativo antigo recusa o catálogo v5
  (`catalog.newer_than_app`) sem alterá-lo. Para voltar de verdade, usar
  a cópia feita antes da migração (`catalog-v4-pre-v5-….db`) ou criar um
  catálogo novo e sincronizar o repositório.
- Não há migração de dados no repositório: snapshots antigos continuam
  na versão em que foram gravados.

## 11. Formato 2 (Fase 6) — pedaços por conteúdo e identificador HMAC

> Continua **experimental e sem criptografia**
> (`stability = "experimental-unencrypted"`): a Fase 7 traz a criptografia.
> Repositórios novos (`repo init`) nascem no formato 2. Repositórios do
> formato 1 continuam funcionando como antes (leitura, verificação,
> restauração, histórico **e backups novos**, com pedaços fixos de 8 MiB e
> ids BLAKE3); não há migração automática de formato 1 para 2.

### 11.1 O que muda em relação ao formato 1

Igual ao formato 1 (§10): envelope, manifest (continua na versão 3),
registro de commit, journal, protocolo de commit, recuperação e layout de
pastas. Diferente:

| | Formato 1 | Formato 2 |
|---|---|---|
| `formatVersion` do cabeçalho | 1 | 2 |
| Divisão do conteúdo | blocos fixos de 8 MiB | FastCDC 2020 (pedaços de tamanho variável) |
| Nome do objeto (`objectId`) | BLAKE3 do envelope | HMAC-SHA-256(chave, domínio ‖ pedaço) |
| Arquivo de chave | — | `index.key` |
| Regra dos pedaços no manifest | todos = 8 MiB, menos o último | todos entre mínimo e máximo, menos o último (1..máximo) |

### 11.2 Cabeçalho

`algorithms` no formato 2:

```json
{
  "envelopeHash": "blake3-256",
  "objectId": "hmac-sha256-of-chunk",
  "contentHash": "blake3-256",
  "segmentation": "fastcdc-2020",
  "segmentSize": 4194304,
  "codec": "none",
  "crypto": "none",
  "chunking": {
    "algorithm": "fastcdc-2020",
    "normalization": 1,
    "minSize": 262144,
    "avgSize": 1048576,
    "maxSize": 4194304,
    "gearSeed": "hmac-sha256-of-index-key"
  },
  "indexKey": {
    "check": "<64 hex>",
    "protection": "none"
  }
}
```

- `segmentSize` = `maxSize` (maior pedaço aceito).
- Tamanhos fixos **por repositório** (gravados uma vez). Padrão
  256 KiB / 1 MiB / 4 MiB, escolhido pela prova de conceito (§11.6).
  Limites aceitos: mínimo 64 B–1 MiB, médio 256 B–4 MiB, máximo
  1 KiB–8 MiB (teto de 8 MiB para manter a memória limitada), todos
  pares e `mínimo < médio < máximo`. Fora disso: `repo.invalid_chunk_params`.
- `indexKey.check` = HMAC-SHA-256(chave, `"panda-backup/key-check/v1\0"`):
  reconhece a chave certa sem revelá-la; uma chave de outro repositório
  é recusada.
- Campos desconhecidos continuam recusados; um aplicativo que não
  conhece o formato 2 recusa o repositório sem alterar nada (§11.7).

### 11.3 Chave (`index.key`)

- 256 bits do gerador seguro do Windows (`getrandom` → `ProcessPrng`),
  criada no `repo init`, num envelope com magic `PBIK` (32 bytes de
  payload, BLAKE3 de integridade). Gravada **antes** do cabeçalho
  (temporário → flush → rename sem sobrescrever) e relida; o cabeçalho,
  gravado por último, continua sendo o que marca o repositório.
- Criação interrompida entre a chave e o cabeçalho: um novo `repo init`
  na mesma pasta **reaproveita** a chave já gravada (nunca a apaga nem a
  troca); chave ilegível nessa situação → `repo.not_empty`.
- **Nunca é recriada.** Ausente → `repo.key_missing`; corrompida,
  truncada ou de outro repositório → `repo.key_invalid`. Em ambos os
  casos nada é alterado. Sem a chave os pedaços não podem ser conferidos
  pelo nome; o conteúdo ainda pode ser lido (o envelope tem BLAKE3), mas
  o aplicativo recusa abrir o repositório.
- **Sem proteção nesta fase** (`protection = "none"`): quem tem a pasta
  do repositório tem a chave (RISKS R38). Não usa DPAPI de propósito:
  isso impediria restaurar noutra máquina. A Fase 7 a coloca sob a senha.
- Na memória, a chave fica em buffer apagado ao ser liberado
  (`zeroize`); `Debug` nunca a mostra.

### 11.4 Divisão por conteúdo

- Função de corte e máscaras do crate `fastcdc` 5.0.0 (`v2020::cut_gear`,
  `select_masks`, normalização nível 1), versão **fixada exata**; a
  leitura do arquivo é nossa, com buffer do tamanho máximo do pedaço
  (memória limitada: 1 pedaço por vez).
- A tabela GEAR é embaralhada com uma semente de 64 bits =
  primeiros 8 bytes (little-endian) de
  HMAC-SHA-256(chave, `"panda-backup/cdc-seed/v1\0"`) (nunca 0, que
  seria a tabela pública). Assim as fronteiras dependem da chave e, com
  a criptografia da Fase 7, os tamanhos dos pedaços não identificam
  conteúdo conhecido.
- As fronteiras não dependem de como a origem é lida (teste com leituras
  de 1000 bytes). Fronteiras, semente, valor de conferência e primeiro
  identificador são fixados por teste "golden"
  (`golden_boundaries_and_ids`; semente e conferência conferidas também
  com o `hmac` do Python): mudar qualquer um exige formato novo.

### 11.5 Identificador do pedaço e reaproveitamento

- `objectId = HMAC-SHA-256(chave, "panda-backup/chunk-id/v1\0" ‖ pedaço)`,
  64 hex minúsculos, **sem truncamento**. Não é o hash público do
  conteúdo; mesmo conteúdo em repositórios diferentes tem ids diferentes.
- Um pedaço que já existe no repositório só é reaproveitado depois de
  **relido e comparado byte a byte** com o pedaço novo (envelope íntegro
  e conteúdo idêntico). Diferente ou corrompido → `repo.object_corrupt`;
  o objeto existente nunca é sobrescrito. A comparação byte a byte cobre
  também uma colisão de identificador, por improvável que seja.
- Quem grava sempre confere o próprio repositório; o índice de pedaços
  do catálogo (DATABASE.md §8.10) nunca decide que um objeto existe.
- Arquivos sem mudança trazidos do snapshot anterior pelo monitor
  (Fase 4) continuam conferidos por existência, como no formato 1.
- Verificação completa: relê cada objeto, confere o envelope, **recalcula
  o HMAC** e compara com o nome, e recalcula o BLAKE3 de cada arquivo.
  A leitura de objeto (restauração) faz a mesma conferência. A
  verificação também relê `index.key` (`key.invalid` se mudou).
- Arquivos pequenos (menores que o mínimo) continuam um objeto cada, sem
  agrupamento (packs ficam para a Fase 9; RISKS R39).

### 11.6 Prova de conceito (escolha dos tamanhos)

Ferramenta fora do aplicativo: `tools/cdc-poc` (`cdc-poc gerar <pasta>`,
`cdc-poc medir <pasta>`, `cdc-poc par <antigo> <novo>`), com a mesma
divisão e o mesmo identificador do repositório, sobre dados **gerados**
(nenhum arquivo do usuário). Medido em 2026-12-04 (build release, arquivo
já no cache do Windows, i.e. só divisão + HMAC; "reaproveitado" = bytes
da versão nova cujos pedaços já existiam na antiga):

| Caso (versão antiga → nova) | Tamanhos | Pedaços | Médio real | Reaproveitado | Novos |
|---|---|---|---|---|---|
| Binário 256 MiB + inserção de 100 B no meio | A 64K/256K/1M | 827 | 317 KiB | 99,83% | 454 KiB |
| | **B 256K/1M/4M** | 210 | 1,22 MiB | 99,57% | 1,09 MiB |
| | C 512K/2M/8M | 105 | 2,44 MiB | 98,76% | 3,16 MiB |
| Mesmo binário, 3 trechos de 4 KiB sobrescritos | A | 827 | | 99,37% | 1,60 MiB |
| | **B** | 210 | | 98,45% | 3,98 MiB |
| | C | 105 | | 96,64% | 8,60 MiB |
| Log 64 MiB + 1 MiB acrescentado | A | 150 | 444 KiB | 98,05% | 1,27 MiB |
| | **B** | 37 | 1,76 MiB | 98,05% | 1,27 MiB |
| | C | 19 | 3,42 MiB | 94,79% | 3,38 MiB |
| Mídia 64 MiB (aleatória) com cabeçalho de 64 KiB trocado | A | 214 | | 99,51% | 324 KiB |
| | **B** | 56 | | 97,69% | 1,48 MiB |
| | C | 27 | | 97,22% | 1,78 MiB |
| SQLite real 74 MiB (300 mil linhas) + 1000 alterações espalhadas + 1000 linhas novas | A | 230 | | 3,61% | 71,0 MiB |
| | **B** | 63 | | 0% | 73,6 MiB |
| | C | 30 | | 0% | 73,6 MiB |
| .zip do Windows (444 MiB, `Compress-Archive`) com 1 linha a mais num dos arquivos | A | 1585 | | 99,77% | 1,00 MiB |
| | **B** | 405 | | 99,38% | 2,75 MiB |
| | C | 165 | | 98,80% | 5,31 MiB |
| 5000 arquivos de 1–20 KiB | todos | 5000 (1 por arquivo) | | — | — |

Velocidade de divisão + HMAC: 720–960 MB/s nos arquivos grandes (as três
combinações empatam: o custo é o HMAC-SHA-256 de todos os bytes);
69–104 MB/s nos arquivos pequenos (dominado por abrir arquivos).

**Escolha: B (256 KiB / 1 MiB / 4 MiB).** A reaproveita um pouco mais
(diferenças de 1–3 MiB por edição nos casos acima), mas gera ~4× mais
objetos — cada objeto é um arquivo com flush e rename (§10.4) — e o
índice e os manifests crescem na mesma proporção. C perde
reaproveitamento visivelmente (log, inserção, 3 trechos). O banco SQLite
com alterações **espalhadas** quase não se beneficia com nenhuma das três
(cada alteração toca uma página de 4 KiB em pontos diferentes do
arquivo): é a limitação conhecida de CDC com pedaços grandes, registrada
em RISKS R40.

Custo de reler para reaproveitar: ver §11.8.

### 11.7 Compatibilidade e rollback

- Esta versão lê e grava os formatos 1 e 2. Testes:
  `repositories_of_earlier_phases_keep_working_in_format_1` (fixture da
  Fase 3: backup novo com pedaços de 8 MiB e ids BLAKE3, restauração dos
  snapshots antigos e do novo, cabeçalho intacto, nenhuma chave criada),
  `version_1_repositories_keep_fixed_segments_and_blake3_ids`, e os
  testes das fixtures das Fases 2 e 3 continuam passando sem mudança.
- Aplicativo antigo diante de um repositório formato 2: ver o resultado
  do teste de rollback em §11.9.

### 11.8 Medições com o aplicativo (custo de reler para reaproveitar)

Build release, NTFS local no disco D:, 2026-12-04, repositório formato 2
padrão. Os arquivos estavam no cache do Windows (acabados de gravar):
os tempos medem o aplicativo, não o disco frio.

| Operação | Medido |
|---|---|
| 1 GiB aleatório, 1º backup (tudo novo) | 830 objetos (médio 1,23 MiB), 1 073 741 824 bytes gravados, 7,0 s |
| Mesmo 1 GiB de novo (`snapshot create --dir`: relê a origem e **relê e compara** cada um dos 830 pedaços no repositório) | 0 novos, 830 reaproveitados, 3,5 s |
| Verificação completa (recalcula HMAC e BLAKE3) | 4,2 s |
| Restauração de 1 GiB | 3,2 s; idêntico ao original (`cmp`) |
| 5000 arquivos de 1–20 KiB (51 MiB), 1º backup | 5000 objetos, 17,6 s (≈ 3,5 ms por objeto: flush + rename de cada um; R39) |
| Os mesmos 5000 de novo | 0 novos, 5000 reaproveitados, 3,3 s |
| Coleta simulada | 4 snapshots, 5830 objetos em uso, 0 sem uso, nada apagado |

Reaproveitar custa reler o pedaço do repositório (R41): no caso de
1 GiB igual, 3,5 s contra 7,0 s de gravar tudo. O monitor (Fase 4) não
relê arquivos sem mudança (traz do snapshot anterior, conferindo só a
existência dos objetos).

### 11.9 Rollback (conferido em 2026-12-04)

Repositório formato 2 e catálogo v6 criados pela versão atual; depois,
os binários das Fases 3 (694e664) e 5 (6897cc9):

- Repositório: os dois recusam `snapshot list`, `repo verify --full` e
  `restore` com `repo.invalid_record` ("cabeçalho com JSON inválido:
  unknown field `chunking`" — o aplicativo antigo não conhece os campos
  novos do cabeçalho e para antes de ler qualquer outra coisa); o destino
  da restauração não é criado. **Nada muda**: SHA-256 de todos os
  arquivos do repositório igual antes e depois. A mensagem do aplicativo
  antigo fala em "JSON inválido" em vez de "formato mais novo": não há
  como corrigir versões já publicadas; registrado aqui.
- Catálogo: os dois recusam o catálogo v6 (`catalog.newer_than_app`)
  sem alterá-lo (SHA-256 dos arquivos do catálogo igual). Para voltar de
  verdade: usar a cópia feita antes da migração
  (`catalog-v5-pre-v6-….db`) ou um catálogo novo; repositórios formato 2
  só abrem nesta versão em diante.
- Voltando à versão atual: `repo verify --full` → `Resultado: OK`.
- Repositórios formato 1 continuam abrindo nas versões antigas (nada no
  formato 1 mudou).
