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
  ficam para uma fase própria (adiados na Fase 8, ADR-018); a entrada `preservation` registra a política.
  A Fase 8 (VSS) não muda o formato: o snapshot lido de uma cópia de
  sombra é igual a qualquer outro (o uso fica na auditoria do catálogo).
- **Limites de leitura:** cabeçalho, commit e journal 64 KiB; manifest
  256 MiB; objeto = tamanho do pedaço + 48.

### 10.4 Protocolo de commit (disco local)

Toda publicação: arquivo novo em `tmp\` → `FlushFileBuffers` → `MoveFileExW`
com `MOVEFILE_WRITE_THROUGH` e **sem** substituir → releitura e conferência.
Objetos (Fase 13e, ADR-038): a releitura é feita **antes** do rename, pelo
mesmo handle do temporário, depois do flush; o objeto só é publicado se o
que ficou no arquivo confere (senão o temporário é apagado e nada o
referencia). Reabrir um arquivo recém-gravado de conteúdo cifrado faz o
antivírus examiná-lo antes de liberar a leitura (R124). O formato não
muda.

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
  que ele chegou a publicar ficam **órfãos**; `repo verify` os conta e só
  a coleta de lixo (`repo gc`, §14) os apaga.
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

### 10.11 Manifest versão 4 (Fase USN + R24, parte A, ADR-032)

Só o manifest mudou (`formatVersion = 4`; `preservation =
"content-times-attributes-security-streams-hardlinks"`). Cabeçalho,
envelope, objetos, commit e journal são os mesmos; vale nos formatos de
repositório 1, 2 e 3 (no 3 o manifest é cifrado).

| Campo | Onde | Conteúdo |
|---|---|---|
| `securityDescriptors` | manifest, opcional | tabela sem repetição de permissões em SDDL: dono, grupo e DACL, **sem SACL**; ASCII imprimível (espaço incluído), até 64 KiB cada |
| `security` | entrada, opcional | índice na tabela (ausente = não lida; o item vai para `skipped` com `metadataUnreadable`) |
| `streams` | entrada (arquivo ou pasta), opcional | fluxos alternativos `$DATA`: `name` (validado como nome de arquivo, sem repetição ignorando maiúsculas), `size`, `contentHash` (BLAKE3) e `segments` (mesmas regras de divisão do conteúdo); até 256 |
| `hardLink` | entrada (só arquivo), opcional | caminho de outro nome do mesmo arquivo (mesmo File ID), que **vem antes** no manifest com o mesmo hash e tamanho |
| `times.changed` | entrada, opcional | data de mudança NTFS (`ChangeTime`, 100 ns desde 1601) |
| motivo `metadataUnreadable` | `skipped` | o conteúdo **foi** copiado (o item está em `entries`); permissões ou fluxos não foram lidos, com o motivo em `detail` |

Todos são **recusados** em manifests v1–v3. Os objetos dos fluxos contam
no `objectCount` do commit, são relidos pela verificação completa (o
problema aparece como `caminho:fluxo`), entram no conjunto usado pela
coleta de lixo e na lista de pedaços do catálogo; as cópias levam a
pasta `objects` inteira, então os levam também.

**Leitura na origem.** Cada item é aberto com `FILE_READ_ATTRIBUTES |
READ_CONTROL` (sem seguir ponto de reanálise) para a data de mudança, o
número de nomes e a SDDL; os fluxos são listados por `FileStreamInfo` e
cada um é aberto como `item:nome` com o mesmo compartilhamento do
conteúdo e conferido antes e depois (tamanho); sob o serviço, só se o
dono da pasta pode ler o arquivo. Incremental: arquivo com tamanho,
criação e modificação iguais e não marcado pelo vigia tem o conteúdo
reaproveitado; se a data de mudança também é igual, permissões e fluxos
vêm do snapshot anterior, senão são relidos (o conteúdo não). Base v3 →
o primeiro v4 relê permissões e fluxos de tudo (sem reler conteúdo
igual).

**Restauração.** Fluxos depois do conteúdo e antes das datas, criados
sem sobrescrever, relidos e conferidos; hard link com `CreateHardLinkW`
se o alvo foi restaurado na mesma operação; permissões só com
`--permissoes` (só ACEs explícitas, proteção contra herança do
original, das pastas rasas para as fundas, como o usuário, antes de
publicar; dono só se o Windows deixar). Detalhes: RESTORE_AND_RETENTION.md
§7.

**Compatibilidade.** Esta versão lê v1–v4. Gabarito novo
`fixtures/repo-v3-fase12` (cifrado, gravado pelo binário da Fase 12c2 de
uma pasta com fluxo, hard link e permissão explícita):
`phase_12_repository_v3_still_verifies_and_restores_content_only`
verifica e restaura só o conteúdo (com e sem o pedido de permissões).

**Rollback** (conferido com o binário `bfaff1e` em 2026-12-09):
- O aplicativo antigo mostra o snapshot v4 como `DEGRADADO`
  (`manifest.unsupported_version`, "atualize o aplicativo"), recusa
  restaurá-lo (`restore.snapshot_degraded`) e **não altera nada** (MD5
  dos 11 arquivos do repositório igual antes e depois).
- `repo gc` antigo (simulado e de verdade, numa cópia) **recusa**: "não
  se sabe o que ele usa"; nada apagado. A verificação antiga lista os
  objetos do v4 como "não referenciados (não são apagados)".
- Backup pelo aplicativo antigo num repositório que já tem v4 grava um
  snapshot v3; o aplicativo atual lista os dois e `repo verify --full`
  dá `Resultado: OK`.
- Catálogo: nada mudou (sem migração).

**Medições** (2026-12-09, release, mesma máquina, pasta de 5.000
arquivos de 2–4 KB em 100 pastas, sem fluxos nem permissões explícitas,
manifest cifrado; código `bfaff1e` × parte A, pelo mesmo teste do motor
`backup_folder`):

| | v3 (`bfaff1e`) | v4 | diferença |
|---|---|---|---|
| Incremental sem mudança (média de 5) | 469 ms | 485 ms | +3,5% (uma abertura a mais por arquivo, para a data de mudança) |
| Manifest do snapshot | 1.883.164 bytes | 2.097.783 bytes | +11% (data de mudança e índice de permissão por item; a tabela tem poucas linhas) |
| Backup completo | 30,6 s | 26,0 s | dentro do ruído do disco (o v4 não é mais rápido) |
| Restauração completa (CLI release, 2 rodadas cada) | 31,4 / 26,3 s sem `--permissoes` | 28,4 / 28,0 s com `--permissoes` | aplicar permissões em 5.100 itens fica dentro do ruído |

Depois de restaurar com permissões numa pasta do usuário, os arquivos
ficam com o usuário como dono, sem entradas explícitas novas e com as
herdadas da pasta de destino (conferido).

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
- A tabela GEAR pública recebe um XOR de cada entrada com uma semente de
  64 bits = primeiros 8 bytes (little-endian) de
  HMAC-SHA-256(chave, `"panda-backup/cdc-seed/v1\0"`) (nunca 0, que
  seria a tabela pública), como faz `fastcdc::v2020::get_gear_with_seed`.
  Não é um embaralhamento (permutação) da tabela: a mesma semente entra
  em todas as entradas. As fronteiras dependem da chave, mas **isso não
  impede** reconhecer arquivos conhecidos pela sequência de tamanhos
  (§12.6, RISKS R43). *Correção (13d): versões anteriores diziam
  "embaralhada" e que os tamanhos não identificam conteúdo conhecido.*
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

## 12. Formato 3 (Fase 7) — repositório cifrado

> `stability = "experimental-encrypted"`. A criptografia ainda **não teve
> revisão profissional independente**: o aviso "não use para dados
> importantes" continua até essa revisão (ADR-017). Repositórios novos
> (`repo init`) nascem no formato 3; os formatos 1 e 2 continuam
> funcionando como antes (leitura, verificação, restauração e backups
> novos), sem migração nem cópia para o formato 3 nesta fase.

### 12.1 O que muda em relação ao formato 2

Igual ao formato 2 (§11): divisão FastCDC, `objectId` = HMAC-SHA-256 do
pedaço em claro, manifest versão 3, protocolo de commit, recuperação e
layout de pastas. Diferente:

| | Formato 2 | Formato 3 |
|---|---|---|
| `formatVersion` | 2 | 3 |
| Conteúdo e metadados | em claro | XChaCha20-Poly1305 (AEAD) |
| Compressão | nenhuma | Zstandard nível 3, só quando reduz |
| Chave do índice | `index.key` em claro | dentro do `keys\keyset`, cifrado |
| Acesso | — | senha (Argon2id) **ou** chave de recuperação |
| Envelope dos registros | versão 1 (§10.2) | versão 2 (§12.4) |
| Cabeçalho | `indexKey` | `keys` (só nomes de algoritmos; nenhum segredo) |

### 12.2 Cabeçalho

`algorithms` no formato 3 (o resto igual ao formato 2, sem `indexKey`):

```json
"codec": "zstd-3-if-smaller",
"crypto": "xchacha20poly1305",
"keys": {
  "kdf": "argon2id-v19",
  "subkeys": "hkdf-sha256",
  "keyset": "panda-keyset-v1",
  "recovery": "required"
}
```

O cabeçalho continua em claro (envelope v1, BLAKE3) e é **autenticado
pelo keyset**: o contexto do keyset inclui o BLAKE3 dos bytes do
cabeçalho (§12.3). Trocar qualquer campo do cabeçalho (tamanhos dos
pedaços, algoritmos, id) faz o keyset não abrir: `repo.keys_invalid`.

### 12.3 Chaves

```text
senha ──Argon2id(sal, m,t,p)──► KEK ─┐
                                     ├─ abre ─► chave mestra (256 bits, aleatória)
chave de recuperação ──HKDF──► KEK ──┘                │
                                     HKDF("panda-backup/keyset-wrap/v1")
                                                      ▼
                                            keyset: índice, metadados,
                                            dados[id ≥ 1] (todas aleatórias)
```

Pasta `keys\` do repositório (cada arquivo num envelope v1 com BLAKE3,
gravado por temporário → flush → rename e relido):

| Arquivo | Magic | Conteúdo |
|---|---|---|
| `keys\password` | `PBKP` | slot da senha (104 bytes) |
| `keys\recovery` | `PBKR` | slot da chave de recuperação (104 bytes) |
| `keys\keyset` | `PBKY` | keyset cifrado pela subchave da mestra |

**Slot** (104 bytes):

```text
0  1  versão (1)            1  1  tipo (1 senha, 2 recuperação)
2  2  reservado (0)         4 12  m_kib, t, p (u32 LE; zeros na recuperação)
16 16 sal                   32 24 nonce        56 48 chave mestra cifrada + tag
```

- KEK da senha: Argon2id v19 (sal de 16 bytes, saída 32 bytes). Os
  parâmetros ficam no slot; mínimo 64 MiB / t=3 / p=1, máximo 1 GiB /
  t=16 / p=4, perto do que o aplicativo grava (fora disso o slot é
  recusado antes de rodar o Argon2, que roda antes de a tag ser
  conferida: um arquivo alterado não pode travar o computador). No `repo init` e na
  troca de senha o custo é calibrado para ~1 s neste computador
  (memória 256 MiB, passadas entre 3 e 16).
- KEK da recuperação: HKDF-SHA-256(sal, chave de recuperação,
  `"panda-backup/recovery-kek/v1"`) — a chave já tem 256 bits
  aleatórios; Argon2 não acrescentaria nada.
- AAD do slot = `"panda-backup/key-slot/v1\0"` ‖ bytes 0..32 do slot ‖
  contexto (tipo + id do repositório): parâmetros trocados ou slot de
  outro repositório não abrem.
- Senha errada → `repo.wrong_password`; chave de recuperação errada →
  `repo.wrong_recovery_key`. Nada é alterado.

**Keyset** (binário, versão 1): versão u16, id da chave de dados atual
u32, quantidade u32, chave do índice (32), chave de metadados (32), e
`(id u32, chave 32)` por chave de dados (1 a 1024, ids ≥ 1 sem
repetição). Cifrado com XChaCha20-Poly1305 pela subchave
HKDF(mestra, `"panda-backup/keyset-wrap/v1"`); AAD =
`"panda-backup/keyset/v1\0"` ‖ contexto(keyset, id do repositório,
BLAKE3 do cabeçalho em hex).

**Chave de recuperação**: 32 bytes aleatórios + 3 bytes de conferência
(BLAKE3 com domínio `"panda-backup/recovery-check/v1\0"`), em base32
(RFC 4648, sem `=`): 56 caracteres em 14 grupos de 4
(`ABCD-EFGH-…`, 69 caracteres com os hífens). Maiúsculas/minúsculas,
espaços e hífens são ignorados ao digitar; um erro de digitação é
percebido pela conferência antes de qualquer tentativa de abrir.

### 12.4 Envelope cifrado (versão 2)

Objetos, manifests, commits e entradas do journal:

```text
0  4  magic (PBOB, PBMF, PBCR, PBJN)
4  2  versão = 2 (u16 LE)
6  1  codec (0 nenhum, 1 zstd)
7  1  cripto (1 = XChaCha20-Poly1305)
8  4  id da chave (u32 LE; 0 = metadados, ≥ 1 = dados)
12 4  reservado (0)
16 8  tamanho do selado (u64 LE)
24 n  selado = nonce (24) ‖ texto cifrado ‖ tag (16)
.. 32 BLAKE3 de tudo acima
```

- AAD = bytes 0..16 ‖ contexto; contexto =
  `"panda-backup/envelope/v2\0"` ‖ tipo ‖ `0` ‖ id do repositório ‖ `0` ‖
  nome lógico (id do objeto em hex; id do snapshot para manifest, commit
  e journal). Um arquivo copiado para outro nome, outro tipo ou outro
  repositório não abre (`repo.auth_failed`).
- Objetos usam a chave de dados indicada pelo id (≥ 1); os demais
  registros usam a chave de metadados (id 0). Outra combinação é
  recusada antes de decifrar.
- O BLAKE3 externo distingue **corrupção** (bytes estragados, sem
  precisar de chave) de **adulteração** (BLAKE3 recalculado, mas a tag
  AEAD não confere).
- Nonce: 24 bytes aleatórios novos a cada gravação (`ProcessPrng`). Com
  nonce de 192 bits a chance de repetição é desprezível; mesmo assim a
  verificação completa lê o nonce de todos os arquivos cifrados e acusa
  repetição (`crypto.nonce_reused`).
- Descompressão limitada ao tamanho declarado (no manifest ou no limite
  do registro): uma "bomba" de compressão é recusada.

### 12.5 Nome dos objetos e reaproveitamento

O `objectId` continua sendo HMAC-SHA-256(chave do índice, pedaço em
claro): o mesmo conteúdo gera o mesmo nome e é reaproveitado. A
gravação calcula o id, cifra com esse id no contexto, e a leitura
decifra, descomprime e **recalcula o HMAC** do conteúdo (objeto trocado
ou corrompido → `repo.object_corrupt`). Reaproveitar continua exigindo
reler e comparar (§11.5), agora decifrando.

### 12.6 O que fica visível sem a senha

- Nomes de arquivos, pastas, datas, tamanhos lógicos, conteúdo,
  manifests, commits e journal: **cifrados**.
- Visíveis: o cabeçalho (algoritmos, tamanhos dos pedaços, data de
  criação, id do repositório), quantidade de objetos e de snapshots,
  **tamanho de cada objeto no disco** (que é o tamanho comprimido do
  pedaço — a compressão antes da cifra revela quanto cada pedaço
  comprime) e datas dos arquivos no sistema de arquivos. A sequência de
  tamanhos pode servir para reconhecer um arquivo conhecido (ataque
  publicado contra divisão por conteúdo com chave, mesmo com a semente
  secreta), e quem consegue pôr um arquivo na origem e ver o repositório
  descobre se aquele conteúdo já estava lá (nenhum objeto novo). Packs e
  preenchimento **não foram implementados** (estavam previstos para a
  Fase 9, que terminou sem eles; RISKS R43, pergunta aos revisores em
  `docs/revisao-criptografia/`).

### 12.7 Senha, recuperação e "lembrar neste computador"

- `repo init`: pede a senha duas vezes (mínimo 10 caracteres), calibra o
  Argon2id, grava `keys\` (keyset, senha, recuperação), confere os três
  caminhos de abertura e só então grava o cabeçalho. Mostra a chave de
  recuperação **uma vez** e, no console, pede para digitá-la de volta.
  Criação interrompida antes do cabeçalho: um novo `repo init` substitui
  os arquivos de `keys\` (sem cabeçalho eles não protegem nada).
- A senha **nunca** é aceita como argumento nem variável de ambiente:
  console sem eco ou `--senha-stdin` (uma linha por segredo).
- `repo senha trocar`: regrava só `keys\password` (substituição atômica);
  nenhum dado é cifrado de novo; a chave de recuperação continua valendo.
  **Não é revogação**: a chave mestra é a mesma, então quem já tem uma
  cópia antiga do repositório (ou do arquivo `keys\password`) continua
  abrindo essa cópia com a senha antiga (a CLI avisa; RISKS R46).
- `repo senha nova-recuperacao`: gera uma chave de recuperação nova,
  mostra e confere **antes** de gravar, e só então substitui
  `keys\recovery` (atômico, relido). A anterior deixa de abrir este
  repositório; se a gravação falhar, a anterior continua valendo e a
  CLI diz que a nova não vale.
- No `repo init` a chave de recuperação é mostrada logo depois de o
  repositório existir, antes de qualquer passo que possa falhar
  ("lembrar", registro no catálogo); falhas nesses passos viram avisos.
  Com `--json` ela vai no campo `recoveryKey` da saída (para
  automação; quem usa `--json` é responsável por não gravá-la em log).
- `repo senha redefinir`: abre com a chave de recuperação e define nova
  senha.
- `repo senha lembrar` / `repo init --lembrar`: guarda a chave mestra
  **fora do repositório**, em `%LOCALAPPDATA%\PandaBackup\keys\<id>.key`,
  protegida por DPAPI (usuário atual, entropia com o id do repositório).
  É o que permite o monitor contínuo rodar sem pedir a senha. Qualquer
  programa rodando como esse usuário consegue usá-la (RISKS R42).
  `repo senha esquecer` apaga esse arquivo; o repositório não muda.
- Rotação: o formato suporta várias chaves de dados (ids); novas
  gravações usam a atual e as antigas continuam lendo (testado). Não há
  comando de rotação nesta fase. A chave do índice nunca muda (mudaria
  todos os nomes e acabaria com o reaproveitamento).

### 12.8 Rebaixamento

- Ao abrir, sob o lock e antes de qualquer recuperação ou gravação, um
  cabeçalho formato 1/2 numa pasta que tem `keys\` ou commits, journal
  ou manifests em envelope cifrado é recusado (`repo.downgraded`), **com
  qualquer id** e sem depender do catálogo. Pasta ou registro que não
  abre também é recusado (não dá para afirmar que não é cifrado); um
  registro truncado com menos de 6 bytes é ignorado aqui (a verificação o
  acusa), para um repositório formato 2 corrompido continuar abrindo. Achado da revisão interna:
  antes disso, um cabeçalho formato 2 com outro id fazia os backups
  seguintes serem gravados sem cifra.
- O catálogo também recusa (`engine.repository_downgraded`) um
  repositório conhecido como formato 3 — pelo id **ou pelo local** — que
  aparece com formato menor; a conferência é feita antes de abrir e de
  novo com o cabeçalho realmente aberto. O monitor só grava se o id do
  repositório aberto for o cadastrado para a pasta
  (`monitor.repository_replaced`).
- Testes: `forged_unencrypted_header_is_refused_and_changes_nothing`
  (com e sem a pasta `keys\`), `a_forged_header_with_another_id_at_a_known_location_is_refused`,
  `monitor_refuses_a_replaced_repository`.

### 12.9 Medições (formato 2 × formato 3)

Build release, NTFS local no disco D:, 2026-12-05, mesmos dados nos dois
formatos (arquivos no cache do Windows: os tempos medem o aplicativo, não
o disco frio). Formato 3 com a chave lembrada (sem Argon2 por comando).

| Operação | Formato 2 | Formato 3 |
|---|---|---|
| 1 GiB aleatório, 1º backup | 6,9 s (831 objetos) | 10,3 s (822 objetos) |
| Mesmo 1 GiB de novo (relê, decifra e compara cada pedaço) | 4,0 s | 4,5 s |
| 64 arquivos de texto, 235 MiB, 1º backup | 1,8 s | 3,6 s |
| Verificação completa (1,23 GiB de conteúdo) | 4,2 s | 7,9 s (1054 nonces conferidos, nenhum repetido) |
| Restauração de 1 GiB | 2,8 s, idêntico (`cmp`) | 4,0 s, idêntico (`cmp`) |
| Espaço no disco | 1 320 199 884 bytes | 1 160 614 932 bytes (o texto foi comprimido; o aleatório não) |
| Abrir com a senha (Argon2id calibrado: 256 MiB, 6 passadas) | — | 0,96–0,99 s por comando |
| Senha errada | — | recusada em 0,86 s, nada alterado |

- O 1º backup no formato 3 custa a tentativa de compressão (inútil em
  dados aleatórios: o resultado maior é descartado e o pedaço vai sem
  compressão) e a cifra.
- A primeira medição mostrou 10,8 s para reaproveitar 1 GiB no formato 3:
  cada pedaço era comprimido e cifrado **antes** de saber se já existia.
  Corrigido (só objeto novo é comprimido e cifrado): 4,5 s. A conferência
  do objeto existente (ler, decifrar, comparar) continua obrigatória.

### 12.10 Rollback (conferido em 2026-12-05)

Repositório formato 3 (com um snapshot) criado pela versão atual; depois,
o binário da Fase 6 (`main`, da4ebf3), compilado num worktree separado:

- `snapshot list`, `repo verify --full` e `restore` recusados com
  `repo.invalid_record` ("unknown field `keys`" — o aplicativo antigo não
  conhece o campo novo do cabeçalho e para antes de ler qualquer outra
  coisa); o destino da restauração não é criado.
- **Nada muda**: SHA-256 de todos os arquivos do repositório e do
  catálogo igual antes e depois (só o log do próprio binário antigo
  cresce). O catálogo continua no esquema v6 (a Fase 7 não muda o
  catálogo), então o binário antigo segue usando-o normalmente com os
  repositórios formato 1 e 2.
- Voltando à versão atual: `repo verify --full` → `Resultado: OK`;
  restauração idêntica à origem (`diff -r`).
- Senha de teste procurada em todos os arquivos de dados do aplicativo
  (catálogo, configuração, logs) depois das medições e do rollback:
  nenhuma ocorrência.


## 13. Cópias do repositório (Fase 9)

Uma **cópia** (destino) é o mesmo repositório, byte a byte, em outro
lugar: disco local, removível ou pasta de rede (SMB). **Nenhum formato
novo**: a cópia é aberta pelo mesmo código que abre o original e passa
pela mesma verificação completa. Formatos 1, 2 e 3 podem ser copiados;
formatos 1 e 2 (sem criptografia) são recusados em pasta de rede
(`destination.unencrypted_network`).

### 13.1 O que vai e o que não vai

| Vai (nesta ordem) | Não vai |
| --- | --- |
| 1. `PANDA-REPOSITORY` (cabeçalho) | `journal\` (estado local de gravação; a pasta é criada vazia) |
| 2. chaves: `INDEX-KEY` (formato 2), `keys\keyset`, `keys\password`, `keys\recovery` | `tmp\` do original (a pasta é criada vazia) |
| 3. `objects\xx\…` e `manifests\…` | `repo.lock` do original |
| 4. `commits\…` — **por último, e só se nada antes deu problema** | itens fora do padrão (avisados como "estranhos") |

O inventário (`panda-repository::inventory`) lista os registros de commit
**antes** de objetos e manifests. Como um commit só é publicado no
original depois de tudo de que depende, todo commit listado tem as
dependências na listagem feita depois dele — dá para enviar com um
backup rodando ao mesmo tempo, sem lock no original. Commits publicados
depois da listagem ficam para o próximo envio (teste
`a_backup_during_the_listing_never_leaves_a_commit_without_its_data`).
Uma coleta de lixo (Fase 10) entre as duas listagens apaga o commit
**antes** dos dados dele: o envio não consegue lê-lo
(`destination.local_unreadable`) e ele não vai para a cópia; os dados
apagados também não. A cópia nunca recebe commit sem os dados (teste
`a_send_during_a_collection_never_leaves_a_commit_without_its_pieces_in_the_copy`).

Itens fora do padrão do repositório **dentro** de `objects\`,
`manifests\` ou `commits\` não são enviados e **retêm os commits**
(`destination.local_foreign`): se um arquivo do repositório foi renomeado
(ex.: maiúsculas), um commit pode depender dele. Fora dessas pastas, só
aviso.

### 13.2 Gravação de cada arquivo na cópia

1. Antes de enviar, o arquivo local é lido de novo e conferido **sem
   chave** (estrutura e BLAKE3 do envelope; nome = hash para manifests e
   objetos do formato 1). Corrompido → não vai (`destination.local_corrupt`),
   e os commits do envio ficam retidos.
2. Grava em `tmp\<uuid>.panda-envio.tmp` na própria cópia; em pasta de
   rede com `FILE_FLAG_WRITE_THROUGH`; `FlushFileBuffers`.
3. Relê o temporário e compara com o que devia estar lá. Diferente →
   temporário apagado, nada publicado (`destination.verify_failed`).
4. Renomeia para o nome final **sem substituir** (`MoveFileExW` sem
   `REPLACE_EXISTING`). Se o nome já existe: conteúdo igual → "já
   estava lá"; diferente → `destination.conflict` e **nada é
   sobrescrito**.
5. Fatias de chave (`keys\keyset`, `keys\password`, `keys\recovery`) são
   os únicos arquivos substituídos no lugar (mesma sequência, com
   `REPLACE_EXISTING` no fim): depois de uma troca de senha, a cópia
   passa a abrir só com a senha nova. Qualquer falha nessa substituição
   **interrompe o envio** (o próximo grava de novo); falha antes de
   renomear deixa a fatia anterior intacta.
6. O **cabeçalho** que não chega íntegro interrompe o envio antes de
   qualquer outra gravação (`destination.header_failed`): sem ele, a pasta
   não seria reconhecida como cópia no envio seguinte.

Retomada: arquivo que já está na cópia com o mesmo tamanho não é enviado
de novo (só chega ao nome final depois de relido e conferido no passo 3);
os temporários `*.panda-envio.tmp` de um envio interrompido são apagados
no começo do próximo. **Só esses** arquivos (e as marcas de identidade,
§13.3) são apagados na cópia: nada mais (decisão 6 da Fase 9).

O envio **não relê** o que já está na cópia: um arquivo que se corrompeu
lá depois de gravado, com o mesmo tamanho, não é percebido pelo envio
(R59). Quem percebe é `destino verificar`: **sem senha**, relê cada
arquivo da cópia e confere estrutura e BLAKE3 do envelope (e nome ×
conteúdo dos manifests), compara as fatias de chave byte a byte e lista o
que falta; **com `--completo`**, abre a cópia com a senha e decifra tudo
o que os snapshots usam (a releitura sem senha não é repetida; objetos
que nenhum snapshot usa só são relidos sem a senha).

### 13.3 Proteções da pasta da cópia

- `repo.lock` **da cópia** (criado exclusivo; trava dois envios ao mesmo
  tempo no mesmo destino).
- Cabeçalho da cópia tem de ser igual byte a byte ao do original; outro
  repositório no mesmo caminho (ex.: outro disco na mesma letra) →
  `destination.other_repository`, nada alterado.
- Pasta sem cabeçalho só é usada se estiver vazia (ou com as pastas
  vazias que o próprio envio cria, e só temporários do envio em `tmp\`;
  `System Volume Information` e `$RECYCLE.BIN` são ignoradas na raiz de
  um disco); senão `destination.not_empty`. Links e junções na raiz
  contam como conteúdo.
- Pasta da cópia sumiu → `destination.root_missing` (não é recriada no
  envio); unidade/servidor fora do ar → `destination.unavailable`.
- Pontos de junção/links na raiz ou nas pastas da cópia são recusados
  (`destination.reparse_point`): uma junção plantada desviaria gravações
  para fora.
- A cópia nunca fica dentro do repositório nem o contém
  (`destination.overlaps_repository`).
- **Mesma pasta por outro nome.** Comparar caminhos não basta:
  `\\servidor\c$\x` e `C:\x`, IP e nome do servidor, letra mapeada e
  compartilhamento são o mesmo lugar. A identidade física é conferida com
  uma **marca**: um arquivo `tmp\<uuid>.panda-identidade` criado de um lado
  e procurado do outro, apagado em seguida. Usada para:
  - recusar destino que é o repositório ou fica dentro dele (cadastro,
    procurando nas pastas acima do destino) e enviar/conferir "para ele
    mesmo" (`destination.is_the_repository`);
  - recusar a mesma cópia cadastrada duas vezes
    (`destination.already_registered`);
  - a trava de §13.4, quando o caminho aberto não é o registrado.
- O repositório tem de ser informado pelo caminho registrado no catálogo
  (`destination.repository_location_mismatch`): uma cópia tem o mesmo
  cabeçalho, e argumentos trocados (cópia como repositório, repositório
  como destino) inverteriam os papéis.
- A detecção de rede resolve links acima da pasta: `C:\atalho\copia`,
  com `C:\atalho` apontando para um compartilhamento, é rede.

### 13.4 Restaurar da cópia

`restore … --copia <destino>` abre a cópia com a senha e restaura dela,
**sem** mudar no catálogo o local do repositório. Abrir a cópia como se
fosse o repositório (`snapshot list <pasta-da-cópia>` etc.) é recusado
(`engine.repository_is_a_copy`), por qualquer nome de caminho, enquanto
o destino estiver cadastrado. Pelo caminho registrado do repositório nada
nos destinos é acessado (eles podem estar fora do ar); por outro nome, a
marca de §13.3 confere. Sem essa trava, o catálogo passaria a apontar
para a cópia e os próximos backups iriam para ela. Removido o cadastro (ex.: o original se perdeu de vez), a
cópia vira um repositório normal.

### 13.5 Rollback

A Fase 9 não muda o formato do repositório: o binário da Fase 8 abre o
original e as cópias normalmente. O catálogo vai para o esquema v7 (ver
`DATABASE.md` §8.11); o binário anterior recusa o catálogo v7 e o
procedimento de §8.4 do `DATABASE.md` se aplica (a cópia prévia
`catalog-v6-pre-v7-….db` é feita automaticamente).

### 13.6 Cópia num servidor SFTP (Fase 9b)

O conteúdo da cópia é o mesmo de §13.1, byte a byte; o que muda é a
reserva. No Windows o `repo.lock` é travado pelo handle aberto; no SFTP
não há lock que o servidor libere quando o cliente some. Por isso, na
cópia SFTP, `repo.lock` é uma **reserva com prazo**, texto UTF-8:

```
PANDA BACKUP reserva v1
<uuid da reserva>
<nome do computador>
<MachineGuid do Windows>
<pid do processo>
```

- Criada com exclusividade (`CREATE|EXCL`): quem não consegue criar está
  `destination.busy`.
- Renovada a cada 30 s mudando só a **data de modificação** (para a
  hora do servidor, `SETSTAT`); o conteúdo nunca é reescrito, então a
  reserva nunca fica vazia nem pela metade. O dono confere a cada
  renovação, e de novo logo antes de substituir uma fatia de chave, que o
  conteúdo ainda é o seu. Se não for (outro assumiu), nada mais é
  publicado por ele.
- Abandonada: sem renovação há mais de 10 min pela **hora do servidor**
  (mtime de um arquivo de prova gravado na hora) — ou, se o computador
  da reserva é este (mesmo nome **e** mesmo `MachineGuid`), quando o
  processo dono já terminou (ou é este processo e ela já foi liberada,
  como depois de uma queda). A reserva abandonada é renomeada para `tmp/`
  (apagada pela limpeza) e criada de novo; se o que foi renomeado já não
  era a reserva lida (outro assumiu no meio), ela é devolvida.
- Liberada no fim (apagada se ainda for a mesma).

**Marca do destino** (`tmp/<id do destino>.panda-destino`), gravada no
cadastro, texto UTF-8:

```
PANDA BACKUP destino v1
<id do destino no catálogo>
<id do repositório>
```

Serve para reconhecer a mesma pasta do servidor cadastrada de novo por
outro nome (outro nome do servidor, link que o `realpath` do servidor
não resolve, como no OpenSSH do Windows): no cadastro, uma marca de um
destino que existe neste catálogo = `destination.already_registered`.
Fica em `tmp/`: envio, conferência e download a ignoram (não é arquivo
da cópia), a limpeza só apaga `*.panda-envio.tmp`, e ela não impede a
pasta de ser considerada vazia. Se não puder ser gravada, o cadastro é
desfeito. Apagá-la só tira essa proteção.

Uma cópia feita por pasta e depois levada para o servidor (ou o
contrário) continua válida: a reserva não guarda nada do repositório, e
`repo.lock` é ignorado no envio e no download. O cabeçalho, as chaves e
os dados não mudam. Uma reserva no formato de 4 linhas (versão de
desenvolvimento anterior a esta correção) nunca é tomada pelo atalho
"processo morto": vence pelo prazo.

**Rollback**: o binário da Fase 9 não conhece destino SFTP (catálogo v8
recusado; ver DATABASE §8.12). A cópia no servidor, baixada por qualquer
programa SFTP para uma pasta, abre com o binário da Fase 9 como
repositório: o lock do Windows só mantém o `repo.lock` aberto (sem
truncar) e ignora o texto da reserva.

### 13.7 Cópia num bucket S3 (Fase 9c)

O conteúdo da cópia é o mesmo de §13.1, byte a byte, com cada arquivo
num objeto `<pasta>/<caminho relativo>` (ex.: `pc/objects/ab/<id>`). Não
há pastas: uma "pasta" existe enquanto houver objeto dentro dela. O que
muda é a reserva e o que nunca é apagado.

**Reserva** (`repo.lock`), texto UTF-8:

```
PANDA BACKUP reserva v1
<uuid da reserva>
<nome do computador>
<MachineGuid do Windows>
<pid do processo>
<contador de renovações>
```

- Tomada com `If-None-Match: *` (objeto não existe) ou `If-Match: <etag
  lido>` (objeto livre ou abandonado). 412 = outro processo mexeu no
  meio: relê e tenta de novo uma vez; depois, `destination.busy`.
- Renovada a cada 30 s reescrevendo o objeto com `If-Match` e o contador
  somado (conteúdo igual teria o mesmo ETag). Renovação que não dá certo
  (erro do servidor, resposta perdida, 412): o dono relê a reserva; se as
  5 primeiras linhas são as suas, adota a versão lida e segue (tenta de
  novo na volta seguinte); se são de outro (ou ela sumiu), a reserva está
  perdida e o dono não publica mais nada. Sem confirmação no servidor há
  mais de **metade do prazo** (5 min) — rede fora, computador suspenso —
  o dono também não publica mais (outro pode assumir a qualquer momento).
  Antes de substituir uma fatia de chave, o dono relê a reserva e confere
  as 5 primeiras linhas.
- Abandonada: `Date` − `Last-Modified` da resposta do servidor ≥ 10 min
  (sem `Date`, o relógio deste computador; sem `Last-Modified`, a reserva
  ocupada é recusada com mensagem clara),
  ou, se o computador da reserva é este (mesmo nome **e** mesmo
  `MachineGuid`), quando o processo dono já terminou.
- Liberada regravando com `If-Match` o texto `PANDA BACKUP reserva
  livre` (nunca apagada). Falhou = vence pelo prazo.

**Objeto reprovado na releitura**: no S3 o objeto só é relido depois de
ter o nome final. Se a releitura não confere, o processo que acabou de
criá-lo o regrava **vazio** (`If-Match` na versão que ele mesmo gravou;
se outro mexeu, nada é tocado). Nenhum arquivo do repositório tem 0
bytes: o envio seguinte o vê com tamanho diferente e o substitui
(`If-Match` na versão vazia) e confere de novo. Um objeto vazio nunca é
dado como "já enviado".

**Objeto de prova** (`tmp/s3-prova.panda-envio.tmp`): regravado a cada
conferência das gravações condicionais (cadastro e começo de cada envio);
conteúdo `panda-teste-a`/`-c`/`-d`, sem nada do repositório.

**Marca do destino** (`tmp/<id do destino>.panda-destino`): a mesma de
§13.6, gravada com `If-None-Match` no cadastro.

Envio, conferência e download ignoram `repo.lock` e `tmp/`. Uma cópia
baixada do bucket por qualquer programa S3 é um repositório completo e
abre com o binário da Fase 9 como pasta (o texto da reserva é ignorado
pelo lock do Windows).

**Rollback**: o binário da Fase 9b recusa o catálogo v9 (DATABASE §8.13);
a cópia no bucket continua íntegra e pode ser baixada por qualquer
programa S3.


## 14. Coleta de lixo (Fase 10)

**O formato não muda**: nenhum arquivo, pasta ou campo novo. A marca de
remoção e o prazo ficam só no catálogo (DATABASE §8.14, ADR-022). Para
o repositório, um snapshot existe enquanto o registro de commit dele
existe (§10); a coleta é o único código que apaga arquivos publicados.

### 14.1 Protocolo (`Repository::collect_garbage`, sob o lock)

1. **Conferências — nada é apagado se uma falhar** (`repo.gc_blocked`):
   nome inesperado em `commits\`; operação interrompida sem resolução
   em `journal\`; qualquer snapshot que **fica** não pôde ser lido por
   inteiro (commit ou manifest ilegível: não se sabe o que ele usa).
   Identificadores pedidos fora da forma canônica: recusados antes de
   tudo (`repo.invalid_snapshot_id`).
2. **Referências**: objetos e manifests de todos os snapshots que ficam
   (conferência rápida de cada um: registros com hash correto, objetos
   presentes com o tamanho certo).
3. **Commits que saem**: apagados um a um (já ausente = contado como
   `already_absent`).
4. **Reconferência**: a lista de commits tem de ser exatamente a dos que
   ficam; se mudou (alguém publicou apesar do lock), para antes de apagar
   qualquer dado.
5. **Objetos** em `objects\` fora das referências e **manifests** fora
   das referências: apagados. Nome fora do padrão nunca é apagado
   (listado como inesperado).
6. Motor: o catálogo conclui a remoção (`finish_removals`) e refaz a
   história de versões e o índice de pedaços.

Commit sempre **antes** dos dados: em nenhum momento existe um commit
cujos dados foram apagados. Erro depois de começar a apagar (passos 3–5)
vira `repo.gc_interrupted`, com a lista dos snapshots que já saíram e a
causa — nunca "nada foi apagado"; o motor registra no catálogo, na hora,
os que saíram. A prévia (`gc_simulate_forgetting`) faz as
mesmas conferências e o mesmo cálculo sem apagar (teste: prevê
exatamente os arquivos e bytes apagados).

### 14.2 Quedas

- Queda depois de apagar parte dos commits ou dos dados: os snapshots
  que ficam estão inteiros (as referências deles nunca foram tocadas); o
  que sobrou é dado sem dono, apagado na coleta seguinte. Teste com o
  processo morto (código 86) em cada ponto de exclusão e falha injetada
  em cada exclusão, nos três formatos: reabrir, verificação completa OK,
  restauração idêntica, coleta seguinte termina.
- Queda entre o repositório e o catálogo: ao abrir, a sincronização vê
  um snapshot com marca **vencida** e sem commit e conclui a remoção
  (auditoria `repository.gc_finished_on_open`). Sem marca, ou com a
  marca ainda no prazo (a coleta respeita o prazo, então não foi ela),
  ele vira `degraded`: um sumiço por defeito nunca passa por remoção.

### 14.3 Concorrência

- **Backup** e coleta: exclusivos pelo lock do repositório (o segundo
  recebe `repo.busy`). Teste com 10 backups e coletas em laço em
  paralelo: nenhum pedaço de snapshot que fica perdido, todos
  restaurados idênticos.
- **Monitor**: com o repositório ocupado, só adia o ciclo (sem erro) e
  copia a alteração depois.
- **Envio para cópia** (sem lock, §13.1): commits listados antes dos
  dados; uma coleta entre as listagens apaga o commit antes dos dados,
  e o envio não consegue lê-lo (`destination.local_unreadable`): a cópia
  nunca recebe commit sem dados, e o envio seguinte é limpo.

### 14.4 Cópias

A coleta não toca nas cópias (decisão 5 da Fase 10): o que saiu daqui
continua nelas e restaurável de lá. `destino enviar` e `destino
verificar` contam esses snapshots à parte de "só na cópia" (R70).

Uma cópia de pasta aberta por outro caminho (ex.: o disco da cópia
montado em outra letra) não é reconhecida como cópia e passa a ser o
local registrado (comportamento de repositório movido, R65). Para a
coleta não podá-la, ela não roda quando a abertura mudou o local
registrado **e** o local anterior ainda tem o mesmo repositório
(`retention.repository_in_two_places`, nada apagado). Se o local
anterior não está acessível nesse momento, não há como saber (R75).

### 14.5 Medições (2026-12-06, código final da fase)

Build release, NTFS no disco D:, arquivos aleatórios (não comprimem),
medição pelo motor (`measure_collection`, teste manual): 64 arquivos de
8 MiB (512 MiB), mais 4 backups trocando 8 arquivos cada; regra "manter
2 últimos" marca 3 snapshots; coleta "depois do prazo".

| Operação | Formato 2 | Formato 3 |
|---|---|---|
| 1º backup, 512 MiB | 4,1 s | 5,7 s |
| Prévia (regras + cálculo completo do que sai) | 73 ms | 87 ms |
| Coleta: 3 snapshots, 192 MiB liberados (181 / 168 objetos, 3 manifests), incluindo reavaliar as proteções e refazer história e índice | 150 ms | 158 ms |
| Verificação completa depois (sem órfãos) | 1,7 s | 3,1 s |

Bytes previstos pela prévia = bytes apagados nos dois formatos. A
coleta lê commits e manifests (não o conteúdo dos objetos); o custo
cresce com o número de snapshots e de objetos, não com o tamanho deles.

### 14.6 Rollback (conferido em 2026-12-06)

Repositório formato 3 e catálogo criados pelo binário da Fase 9c
(`main`, 3f9a35f, compilado num worktree separado), 3 snapshots; a
versão atual migrou o catálogo para v10 (cópia
`catalog-v9-pre-v10-….db`), fez um 4º snapshot, e a coleta real removeu
o 1º. Depois, com o binário da 9c:

- **Catálogo v10**: recusado (`catalog.newer_than_app`, código de saída
  1); SHA-256 de todos os arquivos do catálogo e do repositório iguais
  antes e depois.
- **Catálogo novo** (outra pasta de dados): lista os 3 snapshots,
  `repo verify --full` → `Resultado: OK`, restauração idêntica (`diff
  -r`). O formato não mudou, então a 9c lê o repositório depois da
  coleta.
- **Cópia `catalog-v9-pre-v10`** no lugar do catálogo: o snapshot
  removido aparece como **DEGRADADO** ("sem registro de commit": a 9c
  não conhece as marcas, R71) e o 4º como descoberto; verificação
  completa OK; restauração dos que ficaram idêntica.
- De volta à versão atual com o catálogo v10: verificação completa OK,
  3 snapshots, restauração idêntica.
- Senha de teste procurada em todos os arquivos de dados das três pastas:
  nenhuma ocorrência.

## 15. Formato 4 (Fases 14b e 14c) — pedaços em pacotes

Formato 3 com os pedaços guardados em **pacotes** de ~16 MiB em vez de um
arquivo por pedaço (ADR-039: a prova de conceito mediu 2,5 → 0,009 ms por
pedaço pequeno aqui e 10,1 → 0,012 ms no disco lento da CI; ADR-040,
ADR-041; medição no produto em TESTING §26). Criado na 14b só pela opção
escondida `repo init --formato 4`; **padrão dos repositórios novos desde a
14c** (versão 1.0.0-rc.2), com coleta que reempacota (§15.5) e cópias
para pasta, SFTP e S3 (§15.8). `repo init --formato 3` (escondido) ainda
cria o formato 3.

### 15.1 O que muda em relação ao formato 3

- Cabeçalho: `formatVersion: 4`, algoritmos do formato 3 mais
  `packing: {"format": "panda-pack-v1", "targetSize": 16777216}`. O
  tamanho alvo é fixo (outro valor é recusado).
- Pastas novas `packs\` e `index\`. `objects\` existe e fica vazia
  (qualquer coisa nela é "inesperada").
- **A cifra de cada pedaço não muda**: o envelope de um pedaço dentro do
  pacote é byte a byte o objeto do formato 3 (§12.4: mesma chave de
  dados, mesmo contexto autenticado com o id do pedaço). Manifests,
  commits, journal e chaves não mudam.
- Dois tipos novos de envelope cifrado (chave de metadados, id 0):
  `PBPX` (índice do pacote, contexto `pack-index`) e `PBIX` (arquivo de
  `index\`, contexto `repo-index`).

### 15.2 Pacote (`packs\xx\<64 hex>`)

```text
offset   tamanho  campo
0        4        magic "PBPK"
4        2        versão do pacote, u16 LE (= 1)
6        2        reservado (= 0)
8        ...      envelopes dos pedaços (§12.4), um depois do outro
I        n        índice do pacote: envelope PBPX; nome lógico
                  autenticado = BLAKE3 hex dos bytes [0, I)
I+n      8        I, u64 LE
I+n+8    4        n, u32 LE
I+n+12   4        magic "PBPT"
```

- **Nome = BLAKE3 do arquivo inteiro**: confere sem a senha (cópias,
  inventário), como os manifests.
- Índice do pacote (conteúdo, antes da compressão e da cifra):
  `versão u16 (= 1) ‖ reservado u16 ‖ quantidade u32 ‖ entradas`, cada
  uma `id do pedaço (32) ‖ posição u64 ‖ tamanho do envelope u32`. As
  entradas cobrem `[8, I)` em ordem, sem buraco nem sobreposição, sem id
  repetido; cada envelope tem pelo menos o tamanho de um envelope vazio.
- O pacote fecha quando passa de 16 MiB; um pedaço que não cabe no que
  falta abre o próximo (pedaço grande vai sozinho). Limite de leitura:
  64 MiB.

### 15.3 Índice do repositório (`index\<64 hex>`)

Envelope `PBIX` (nome do arquivo = BLAKE3 do envelope, nome lógico
autenticado `index`) com `versão u16 (= 1) ‖ reservado u16 ‖ quantidade
de pacotes u32` e, por pacote, `id (32) ‖ tamanho do arquivo u64 ‖
quantidade u32 ‖ entradas` (mesma forma de §15.2; o tamanho tem de caber
os pedaços, o índice do pacote e o rodapé). É o mapa pedaço → pacote,
lido inteiro ao abrir o repositório (medido na Fase 14c: ~65 bytes de memória por pedaço, 62 MiB com 1 milhão; TESTING §27).
O mesmo pacote em mais de um arquivo é permitido (vale o primeiro);
arquivo que não autentica ou não confere não impede a abertura: os
pedaços dele ficam ausentes, a verificação acusa `index.corrupt` e a
coleta não roda até `repo indice --refazer`, que lê e confere cada
pacote com a chave e regrava o índice (os arquivos antigos só são
apagados depois dos novos gravados e relidos).

### 15.4 Ordem de gravação e quedas

Pedaço → pacote em montagem (memória). Pacote cheio, ou no fim do
snapshot: temporário em `tmp\` → flush → releitura **pelo mesmo
handle** e comparação byte a byte (ADR-038) → rename sem substituir. A
cada 64 pacotes (~1 GiB) e antes do manifest: arquivo de `index\` com
os pacotes ainda não indexados (gravado e relido). Depois: manifest →
commit, como no formato 3.

| Queda em | Fica no disco | Depois |
|---|---|---|
| antes do rename do pacote | temporário | a abertura limpa `tmp\` |
| pacote publicado, fora do índice | pacote órfão | a coleta apaga (lendo o índice do próprio pacote, §15.5) |
| índice publicado, antes do commit | pedaços indexados sem snapshot | o próximo backup reaproveita; a coleta apaga o pacote se ninguém usar |
| depois do commit | snapshot concluído | — |

Pontos de falha: `pack_temp_written`, `pack_before_publish`,
`pack_published`, `index_temp_written`, `index_before_publish`,
`index_published`, mais os do manifest e do commit (`FaultPoint::ALL_PACKED`).

### 15.5 Coleta de lixo

A unidade apagada é o **pacote** (nos relatórios, "objetos" são pacotes):

- pacote do índice sem nenhum pedaço em uso: sai do índice (índice novo
  gravado e relido → índices antigos apagados → pacote apagado);
- pacote fora do índice: só é apagado se o índice **do próprio pacote**
  (lido e autenticado) mostra que cada pedaço dele em uso também está
  num pacote do índice que existe. Senão fica e é listado — um índice
  perdido nunca faz a coleta apagar dados em uso;
- **reempacotamento** (Fase 14c): pacote com pedaços em uso é refeito
  quando pelo menos 1/4 dele não é usado, ou quando é pequeno (menos de
  1/4 do tamanho alvo, 4 MiB) e os pequenos juntos passam desse limite
  (assim o pacote novo já não é pequeno e não volta a ser copiado). Cada
  pedaço em uso é conferido com a chave e **copiado byte a byte** (o mesmo
  envelope) para pacotes novos, gravados como os do backup. Um pedaço em
  uso só deixa de ser copiado se já está num pacote que fica e existe no
  disco. Pacote que não confere com a chave ou com o índice não é tocado
  (fica e é listado). Ordem: pacotes novos → índice novo, sem os antigos e
  com os novos → índices antigos apagados → pacotes antigos apagados. Uma
  queda no meio deixa pacote fora do índice (a coleta seguinte apaga pela
  regra acima) ou o mesmo pacote em dois índices; nunca um pedaço em uso
  sem lugar.

O relatório traz `repackedPacks`, `repackedChunks` e `repackedBytes`
(tamanho dos pacotes novos); o espaço liberado de fato é o apagado menos
`repackedBytes`. A auditoria de nonces conta à parte o mesmo envelope em
dois pacotes (`sameEnvelope`: cópia do mesmo texto cifrado, não reuso).

Ponto de falha novo: `gc_index_written` (`FaultPoint::GC_PACKED`); os do
pacote e do índice (§15.4) também valem durante o reempacotamento.

### 15.6 O que fica visível sem a senha

Como §12.6, menos o tamanho de cada objeto **na listagem de arquivos**:
quem só lista a pasta (provedor de nuvem, cópia) vê pacotes de ~16 MiB.
**Quem tem o conteúdo dos pacotes ainda consegue ler o tamanho de cada
pedaço** (o prefixo de cada envelope, §12.4, traz o tamanho do selado em
claro). Esconder isso exigiria mudar o envelope; não foi feito para não
ampliar a auditoria (ADR-040). O ganho no R43 é parcial.

### 15.7 Compatibilidade

- Formatos 1, 2 e 3: inalterados, sem conversão (um repositório no formato
  3 continua no formato 3; os novos nascem no 4).
- Esta versão lê e grava os formatos 3 e 4. A versão 1.0.0-rc.1 (e
  anteriores) **recusa** abrir o formato 4, mas com a mensagem genérica
  de cabeçalho inválido (campo `packing` desconhecido), não "formato não
  suportado"; não há como corrigir versões já distribuídas.
- Catálogo: sem migração (o formato fica em `repositories.format_version`;
  a trava contra rebaixamento compara o número).

### 15.8 Cópias (destinos) — Fase 14c

A cópia continua sendo o mesmo repositório, arquivo por arquivo, e o envio
continua **só acrescentando** (§13; nada é apagado na cópia):

- Ordem do envio: cabeçalho → chaves → pacotes → arquivos de `index\` →
  manifests → commits (só se nada antes deu problema). Cada arquivo é
  conferido sem chave antes de sair (pacote: nome = BLAKE3, rodapé e
  envelopes; índice: envelope e nome) e relido no destino.
- As cópias do formato 4 ganham `packs\` e `index\`; o download cria as
  mesmas pastas e baixa pacotes antes dos índices.
- Depois de um reempacotamento, o envio leva os pacotes novos e o índice
  novo; os pacotes e índices antigos **ficam na cópia** (ela só acrescenta).
  A cópia baixada abre com todos os índices: um pedaço pode estar em dois
  pacotes, ambos autênticos. Custo: a cópia cresce com cada reempacotamento
  (R137).
- Destino S3 imutável: pacotes e índices voltam com a trava como qualquer
  arquivo, e a extensão da trava alcança `packs/` e `index/`.


## 16. Formato 5 (R140) — tabela da chave e preenchimento Padmé

Formato 4 com duas mudanças que tiram o que ainda permitia reconhecer
arquivos conhecidos pelos tamanhos dos pedaços (R43, R140; revisão
interna de 2026-12-11, achado A8; ADR-044). **Padrão dos repositórios
novos** a partir desta versão; `repo init --formato 4` (escondido) ainda
cria o formato 4.

### 16.1 O que muda em relação ao formato 4

- Cabeçalho: `formatVersion: 5`; algoritmos do formato 4 com
  `chunking.gearSeed: "hmac-sha256-gear-table-of-index-key"` e
  `codec: "zstd-3-if-smaller-padme-objects"`. Qualquer outra combinação é
  recusada (formato 5 com algoritmos do 4, ou o contrário).
- **Tabela GEAR inteira da chave.** No formato 4 a tabela é a pública do
  `fastcdc` com um XOR de uma semente de 64 bits; com texto conhecido e os
  tamanhos dos pedaços a semente provavelmente pode ser recuperada. No
  formato 5 cada uma das 256 entradas é
  `primeiros 8 bytes (LE) de HMAC-SHA-256(chave de índice, "panda-backup/cdc-gear/v2\0" ‖ i)`
  (`IndexKey::cdc_gear`); a segunda tabela do FastCDC 2020 é a primeira
  deslocada de 1 bit, como no `fastcdc`. Não há semente a adivinhar: as
  fronteiras dependem de 256 valores pseudoaleatórios da chave.
- **Preenchimento Padmé nos objetos** (pedaços), dentro da cifra: o
  conteúdo guardado (já comprimido ou não) recebe `0x80` e zeros até o
  tamanho Padmé de `n + 1` (Nikitin et al., PURBs, 2019): com
  `E = ⌊log2 L⌋` e `S = ⌊log2 E⌋ + 1`, zeram-se os `E − S` bits de baixo,
  arredondando para cima. O tamanho guardado revela só O(log log n) bits.
  Codec no prefixo do envelope: `2` (sem compressão + Padmé) ou `3` (zstd +
  Padmé); o codec está na AAD. Na leitura, o preenchimento é conferido na
  forma única (marca `0x80`, só zeros depois, total = Padmé exato).
- Regra por formato, conferida antes de decifrar: no formato 5 todo objeto
  tem codec 2 ou 3; manifests, commits, journal, índices e chaves nunca
  (codec 0 ou 1). Nos formatos 3 e 4, codec 2 ou 3 é recusado.
- Limite do arquivo de um objeto com `len` bytes: `Padmé(len + 1)` mais o
  envelope (em vez de `len` mais o envelope).
- Pacotes, índices, coleta, reempacotamento e cópias: como no formato 4
  (os envelopes são copiados byte a byte).

### 16.2 Custo

Estimativa por simulação do Padmé (não é medição do produto): ~1% a mais
em média para pedaços de 256 KiB a 4 MiB (pior caso ~3%); em arquivos
minúsculos o acréscimo relativo é maior, mas de poucos bytes. A tabela da
chave custa 256 HMACs ao abrir o repositório. Medição real: estresse de
100 000 arquivos na CI nos formatos 3, 4 e 5 (TESTING §32).

### 16.3 O que ainda fica visível sem a senha

Como §15.6, com os tamanhos dos pedaços arredondados (Padmé) e as
fronteiras dependentes de 256 entradas secretas. Continuam visíveis: a
quantidade de pedaços por pacote, o tamanho arredondado de cada um (que
ainda reflete, de forma grosseira, quanto cada pedaço comprime) e a
deduplicação (quem põe um arquivo na origem e vê o repositório descobre
se o conteúdo já existia). Cifrar o prefixo do envelope não foi feito
(ADR-044).

### 16.4 Compatibilidade

- Formatos 1 a 4: inalterados, sem conversão automática. Um repositório
  no formato 4 continua no 4 (lido e gravado normalmente); os novos nascem
  no 5. Para levar os backups para o formato 5, crie um repositório novo e
  faça os backups nele (o antigo continua restaurável).
- A versão 1.0.0 (e anteriores) recusa abrir o formato 5 com "versão de
  formato 5 não suportada".
- Catálogo: sem migração (o número do formato fica em
  `repositories.format_version`; a trava contra rebaixamento compara o
  número).
