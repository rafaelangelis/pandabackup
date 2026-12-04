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

## 10. Formato v1 implementado (Fase 2) — experimental, sem criptografia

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
  - Manifest: `formatVersion`, `repositoryId`, `snapshotId`, `createdAt`,
    `preservation = "content-only"`, `entries[]` com `path` (lista de
    componentes), `kind = "file"`, `size`, `contentHash` (BLAKE3 do arquivo
    inteiro) e `segments[]` (`objectId`, `len`).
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
- **Política de preservação v1:** só conteúdo. Atributos, datas, ACLs,
  streams alternativos, hard links, junctions e symlinks ficam fora
  (Fases 3 e 8); a entrada `preservation` registra isso no manifest.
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
