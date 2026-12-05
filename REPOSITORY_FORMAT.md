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
> para verificar e restaurar; backups novos usarão o formato 2 (Fase 7),
> por migração explícita.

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
| 0 | 4 | magic: `PBRH` cabeçalho, `PBOB` objeto, `PBMF` manifest, `PBCR` commit, `PBJN` journal |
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
  igualdade de conteúdo a quem lê o repositório (Fase 6 troca por HMAC).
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
