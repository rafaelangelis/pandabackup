# DATABASE --- Modelo de dados

## 1. Princípios

SQLite é o catálogo operacional, não a única cópia da verdade. O formato
de manifests deve permitir reconstrução do catálogo. Usar migrações
versionadas, transações e foreign keys. Proteger o banco em repouso e
também os backups do banco.

## 2. Entidades principais

-   `schema_migrations`: versão do esquema.
-   `repositories`: UUID, formato, versão, estado, parâmetros
    criptográficos.
-   `backup_profiles`: nome, estado, política, frequência de
    reconciliação.
-   `monitored_paths`: caminho protegido, volume, identidade do volume,
    filtros.
-   `storage_targets`: tipo, configuração não secreta, estado; segredos
    no Windows Credential Manager/DPAPI ou cofre equivalente.
-   `backup_jobs`: tipo, início/fim, status, contadores e erro
    sanitizado.
-   `filesystem_events`: evento, path tokenizado/protegido, origem,
    cursor, status.
-   `files`: identidade lógica, caminho protegido, tamanho, metadados.
-   `file_versions`: arquivo, sequência, timestamp UTC, hash do
    conteúdo, tamanho, snapshot, estado.
-   `snapshots`: ID, perfil, hora, estado, manifest, raiz de
    integridade.
-   `chunks`: ID HMAC, tamanho lógico, tamanho físico, codec, crypto
    version, localização.
-   `version_chunks`: versão, posição, chunk ID, tamanho.
-   `objects`: referência física, provider, estado, etag/checksum.
-   `retention_rules`: escopo, regra, janela e proteção.
-   `integrity_checks`: objeto/snapshot, resultado, timestamp.
-   `audit_events`: ações administrativas e de restauração, sem
    segredos.

## 3. Restrições

-   UUIDs para IDs persistentes.
-   Timestamps em UTC com precisão suficiente; UI converte para local.
-   `snapshot.status` enum: pending, committed, failed, degraded.
-   `job.status` enum: queued, running, paused, completed, failed,
    canceled.
-   Unicidade do identificador de objeto dentro do repositório.
-   Foreign keys e índices para timeline, jobs e referência de chunks.
-   Não armazenar senha ou chave de dados diretamente.
-   Caminhos e nomes são dados sensíveis; criptografar ou armazenar
    tokens protegidos.

## 4. Transações

1.  Criar job e snapshot pending.
2.  Persistir objetos e manifest.
3.  Confirmar durabilidade/verificação segundo política.
4.  Em transação, registrar referências e marcar snapshot committed.
5.  Em crash, recovery examina pending e manifest; conclui ou marca
    falha/degradado.
6.  Nunca permitir snapshot committed com referência ausente.

## 5. Índices sugeridos

-   `file_versions(file_id, created_at DESC)`.
-   `snapshots(profile_id, created_at DESC)`.
-   `version_chunks(chunk_id)`.
-   `filesystem_events(status, created_at)`.
-   `backup_jobs(status, started_at)`.
-   `chunks(chunk_id UNIQUE)`.

## 6. Migrações e recuperação

Cada migração deve ser testada em banco vazio e em cópias de versões
anteriores. Fazer backup consistente do catálogo antes de migração.
Migração não pode destruir dados sem plano explícito. Incluir comando de
verificação/reconstrução do catálogo a partir de manifests.

## 7. SQL inicial ilustrativo

O esquema definitivo deverá ser criado por migrações. Exemplo
conceitual:

``` sql
CREATE TABLE snapshots (
  id TEXT PRIMARY KEY,
  profile_id TEXT NOT NULL,
  created_at TEXT NOT NULL,
  status TEXT NOT NULL CHECK(status IN
    ('pending','committed','failed','degraded')),
  manifest_id TEXT,
  integrity_root TEXT
);

CREATE TABLE chunks (
  chunk_id BLOB PRIMARY KEY,
  logical_size INTEGER NOT NULL,
  stored_size INTEGER NOT NULL,
  codec TEXT NOT NULL,
  crypto_version INTEGER NOT NULL,
  object_key TEXT NOT NULL
);

CREATE TABLE file_versions (
  id TEXT PRIMARY KEY,
  file_id TEXT NOT NULL,
  snapshot_id TEXT NOT NULL REFERENCES snapshots(id),
  created_at TEXT NOT NULL,
  logical_size INTEGER NOT NULL,
  content_hash BLOB NOT NULL,
  status TEXT NOT NULL
);
```

O SQL acima é ilustrativo, não esquema final. Definir tratamento de
`INTEGER` para tamanhos grandes, criptografia de campos, normalização e
índices antes de congelar o esquema.

## 8. Implementação atual (Fases 1–11b)

Fundação (Fase 1), repositórios/snapshots (Fase 2, migração 0002) e
origem dos snapshots (Fase 3, migração 0003).
Tabelas de arquivos, versões, chunks etc. virão em migrações próprias nas
fases seguintes.

### 8.1 Arquivos em `%LOCALAPPDATA%\PandaBackup\catalog\`

| Arquivo | Conteúdo |
|---|---|
| `catalog.db` (+ `-wal`, `-shm`) | catálogo SQLCipher 4 (AES-256 + HMAC por página) |
| `catalog.key` | chave do catálogo protegida por DPAPI (formato abaixo) |
| `catalog.lock` | lock entre processos durante abertura/migração; nunca apagado |
| `backups\catalog-vN-pre-vM-<UTC>-<id>.db` | cópia verificada feita antes de cada migração; **nunca apagada automaticamente** |

A pasta `PandaBackup\` recebe DACL protegida `D:P(A;OICI;FA;;;<SID do usuário>)(A;OICI;FA;;;SY)`,
herdada pelas subpastas. Junctions/symlinks abaixo de `%LOCALAPPDATA%` são recusados.

### 8.2 Formato do `catalog.key` (versão 1)

| Offset | Tamanho | Campo |
|---|---|---|
| 0 | 4 | magic `PBCK` |
| 4 | 1 | versão do formato = 1 |
| 5 | 1 | proteção: 1 = DPAPI, escopo do usuário atual |
| 6 | 2 | reservado = 0 |
| 8 | 4 | tamanho do blob DPAPI (u32 LE) |
| 12 | n | blob `CryptProtectData` de 32 bytes aleatórios, com entropia adicional `PANDA BACKUP / catalog key / v1` |

Versão desconhecida → erro, sem sobrescrever. A chave nunca é gerada de
novo sobre um catálogo existente (`catalog.key_missing`). Mudança neste
formato exige nova versão, leitura da anterior e testes (CLAUDE.md, regra 13).

### 8.3 Abertura

1. Lock exclusivo (`catalog.lock`), espera até 30 s.
2. Carrega a chave, ou cria uma se **nem** o banco **nem** a chave existirem.
3. Abre o banco e aplica a chave via `sqlite3_key_v2` (chave bruta `x'…'`
   montada em buffer zerado após o uso; nunca vira texto SQL).
4. `cipher_log_level=NONE` (o log nativo do SQLCipher não vai para o stderr),
   `cipher_compatibility=4`.
5. Primeira leitura; falha = `catalog.wrong_key_or_not_catalog`.
6. `journal_mode=WAL`, `synchronous=FULL`, `foreign_keys=ON`,
   `trusted_schema=OFF`, `cell_size_check=ON`, `busy_timeout=5s`, todos conferidos.
7. Catálogo existente: `PRAGMA quick_check` deve retornar `ok`.
8. Migrações (8.4), `foreign_key_check` vazio, linha de `catalog_info` garantida.

`Catalog::verify` / `pandabackup-cli catalog verify`: `integrity_check`
completo, `cipher_integrity_check` (HMAC de todas as páginas),
`foreign_key_check` e histórico de migrações.

### 8.4 Migrações

- Arquivos `crates/panda-catalog/migrations/NNNN_nome.sql`, embutidos no
  binário e **imutáveis depois de publicados**.
- `schema_migrations(version, name, checksum BLAKE3 do SQL, applied_at UTC, app_version)`.
  `PRAGMA user_version` acompanha a última versão.
- O histórico gravado tem de ser exatamente 1..n da lista conhecida, com
  nome e checksum iguais; senão, erro sem alterar nada.
- Versão maior que a conhecida pelo app → `catalog.newer_than_app` (sem downgrade).
- Antes de migrar um catálogo existente: cópia via API de backup do SQLite,
  cifrada com a mesma chave, verificada (`quick_check` + versão) e só então
  publicada com o nome final. Se a cópia falhar, a migração não roda.
- Cada migração em transação `IMMEDIATE` própria, com o plano reavaliado
  dentro dela (concorrência); falha = rollback completo daquela migração
  e evento `catalog.migration_failed` na auditoria.
- **Rollback de versão do aplicativo:** um app mais antigo recusa o
  catálogo mais novo. Procedimento manual (nada é apagado):
  1. feche o aplicativo e a CLI;
  2. renomeie `catalog.db`, `catalog.db-wal` e `catalog.db-shm` (se
     existirem) acrescentando `.vM` ao nome, para guardá-los;
  3. copie `backups\catalog-vN-pre-vM-….db` para `catalog.db`;
  4. abra a versão anterior do aplicativo e rode
     `pandabackup-cli catalog verify`.
  Alterações feitas depois da migração ficam só no arquivo guardado.
  Repositórios e snapshots podem ser reconstruídos com
  `pandabackup-cli catalog sync <repositório>` (8.6).

### 8.5 Esquema v1 (`0001_init.sql`)

- `catalog_info`: uma linha (`catalog_id` UUID, `created_at`, versão do app que criou).
- `audit_events`: `id` UUID, `occurred_at` UTC, `kind`, `outcome` (`success`/`failure`),
  `detail` (≤ 1024 caracteres, sem segredos). Eventos atuais:
  `catalog.created`, `catalog.backup_created`, `catalog.migrated`,
  `catalog.migration_failed`, `catalog.verified`.

Timestamps: texto RFC 3339 UTC com microssegundos (`2026-12-04T03:00:00.000000Z`), ordenável.

### 8.6 Esquema v2 (`0002_repositories_snapshots.sql`, Fase 2)

- `repositories`: `id` (UUID do cabeçalho do repositório), `location`
  (caminho da pasta; sensível, o catálogo é cifrado), `format_version`,
  `created_at`, `registered_at`, `last_opened_at`.
- `snapshots`: `id`, `repository_id` (FK), `status`
  (`pending`/`committed`/`failed`/`degraded`), `started_at`,
  `committed_at`, `manifest_id`, `entry_count`, `logical_bytes`,
  `status_detail` (≤ 1024), `updated_at`.
  - `CHECK`: `committed` exige `committed_at` e `manifest_id`.
  - Gatilho `snapshots_committed_is_final`: `committed` nunca volta a
    `pending`/`failed` (pode virar `degraded` e voltar).
  - Índice `snapshots_by_repository (repository_id, started_at DESC)`.
- **Fonte da verdade:** os registros de commit do repositório
  (REPOSITORY_FORMAT.md §10). A sincronização (ao abrir o repositório e
  em `catalog sync`) corrige o catálogo: commit desconhecido → inserido;
  `pending` sem commit → `failed`; `committed` cujo commit sumiu →
  `degraded`. Num catálogo novo/perdido, ela reconstrói tudo.
- Eventos de auditoria novos: `repository.created`, `repository.recovered`,
  `repository.verified_quick`, `repository.verified_full`,
  `snapshot.committed`, `snapshot.failed`.
- Migração de um catálogo v1 existente: cópia prévia verificada em
  `backups\catalog-v1-pre-v2-….db` (8.4), dados preservados.

### 8.7 Esquema v3 (`0003_snapshot_source.sql`, Fase 3)

- `snapshots.source_path`: pasta de origem do snapshot (sensível; só no
  catálogo cifrado). Nulo para snapshots de arquivos soltos e para os
  reconstruídos por `catalog sync` (o repositório guarda só o nome da
  pasta). A sincronização nunca apaga um caminho já registrado.
- `snapshots.skipped_count`: itens da origem não copiados (a lista com os
  motivos fica no manifest). Reconstruído pela sincronização.
- Eventos de auditoria novos: `restore.completed`, `restore.failed`
  (contagens e código de erro; sem caminhos).
- Migração de catálogo existente: cópia prévia verificada
  (`catalog-v2-pre-v3-….db`); linhas antigas ficam com as colunas novas
  nulas.

### 8.8 Esquema v4 (`0004_monitor.sql`, Fase 4)

- `monitored_folders`: pasta monitorada (caminho sem diferenciar
  maiúsculas, único por repositório), identidade da raiz (volume + File
  ID, 49 caracteres), tempos de estabilidade/teto/conferência com limites
  validados por `CHECK`, estado (`stopped`, `active`, `unavailable`,
  `volume_mismatch`), último snapshot do monitor (FK → `snapshots`),
  última conferência, último "vivo" e se a última parada foi ordenada.
- `monitor_events`: fila persistente; caminho relativo em UTF-16LE
  (`BLOB`, preserva surrogates isolados), único por pasta+caminho
  (agrupamento), id crescente usado como marca d'água.
- `monitor_gaps`: períodos sem garantia de captura imediata (`stopped`,
  `interrupted`, `unavailable`, `volume_mismatch`, `overflow`,
  `queue_full`, `watcher_failed`), com início e fim (nulo = em aberto).
- Eventos de auditoria novos: `monitor.folder_added`,
  `monitor.folder_removed` (com o número de avisos pendentes
  descartados), `monitor.gap` (motivo; sem caminhos).
- Remover uma pasta apaga só o cadastro, a fila e as lacunas dela, numa
  transação; snapshots e repositório não são tocados.
- Migração de catálogo existente: cópia prévia verificada
  (`catalog-v3-pre-v4-….db`); tabelas novas vazias. Checksum congelado
  no teste `published_migration_checksums_are_frozen`.

### 8.9 Esquema v5 (`0005_history.sql`, Fase 5)

Índice de versões por arquivo. **É derivado**: pode ser apagado e refeito
a partir dos manifests do repositório (o teste
`the_index_is_rebuilt_identically_from_the_repository` confere que o
índice refeito, inclusive num catálogo novo, é idêntico).

- `snapshots` ganhou: `source_identity` (49 caracteres),
  `source_label` (≤ 1024), `history_state` (`indexed`, `unreadable`;
  nulo = ainda não indexado), `history_line` (chave da linha:
  `id:<identidade>`, `path:<caminho>`, `label:<nome>` ou
  `snap:<id>` para arquivos soltos), `history_previous` (FK → snapshot
  anterior da mesma linha) e `history_indexed_at`. Índice
  `snapshots_by_history_line`.
- `file_changes` (`STRICT`): **só as mudanças** de cada snapshot em
  relação ao anterior da mesma linha: `added`, `modified`, `metadata`
  (só datas/atributos de arquivo; datas de pasta são ignoradas),
  `renamed` (com `other_path` = de onde veio), `moved_out` (com
  `other_path` = para onde foi), `deleted`, `not_copied` (com `reason`
  e `detail`) e `returned` (copiado de novo depois de `not_copied`,
  igual à última versão guardada: o item voltou ao backup, mas não é
  versão nova). Quem volta depois de `not_copied` é comparado com a
  última versão do índice (alterado → `modified`; só datas/atributos →
  `metadata`); `added` só se nunca houve versão ou se o último fato foi a
  exclusão. Item excluído enquanto estava `not_copied` gera `deleted`. Caminho em UTF-16LE (`BLOB`, preserva surrogates
  isolados) mais `path_key` (sem diferenciar maiúsculas), tamanho, hash
  do conteúdo, datas, atributos e File ID. `CHECK`s: tamanho par dos
  BLOBs, `other_path` presente ⇔ `renamed`/`moved_out`, `reason`
  presente ⇔ `not_copied`; único por snapshot + `path_key`. Índice
  `file_changes_by_path(path_key, snapshot_id)`.
- **Linhas.** Um snapshot entra na linha da mesma origem: primeiro pela
  identidade da pasta (volume + File ID), depois pelo caminho completo
  (só no catálogo), depois pelo nome da pasta (catálogo reconstruído com
  snapshots v2, sem caminho nem identidade). Pasta apagada e recriada no
  mesmo caminho tem outra identidade e vira **outra linha**; a CLI
  mostra a mais recente e avisa das outras.
- **Quando indexa.** Logo depois de cada commit (falha só gera aviso no
  log; o backup já está seguro) e ao abrir o repositório, que completa o
  que faltar (queda entre o commit e o índice: teste de queda real em
  todos os pontos do protocolo). Se aparecer um snapshot **mais antigo**
  que o último indexado (sincronização de outro catálogo, cópia parcial),
  o índice do repositório é refeito do zero, na ordem certa. Manifest que
  não pode ser lido marca o snapshot como `unreadable` (nada é inventado
  para ele; o próximo compara com o último legível).
- Migração de catálogo existente: cópia prévia verificada
  (`catalog-v4-pre-v5-….db`); colunas novas nulas e `file_changes` vazia;
  a primeira abertura de cada repositório preenche o índice. Checksum
  congelado no teste `published_migration_checksums_are_frozen`.

### 8.10 Esquema v6 (`0006_chunks.sql`, Fase 6)

- `snapshot_metrics` (`STRICT`, uma linha por snapshot, FK → snapshot):
  medidas **reais** da gravação, feitas no momento do backup —
  `bytes_read` (lidos da origem; arquivos trazidos sem reler não contam),
  `new_objects`/`new_object_bytes` (objetos gravados agora e o tamanho do
  conteúdo deles), `reused_objects`/`reused_object_bytes` (objetos que
  já existiam e foram usados; cada objeto conta uma vez por snapshot),
  `carried_entries`, `duration_ms` (do início do snapshot ao commit) e
  `recorded_at`. Gravada junto com o snapshot `committed`; falha aqui é
  `engine.catalog_after_commit` (o backup está seguro; o catálogo avisa).
  **Não é refeita** a partir do repositório: snapshots descobertos
  depois (catálogo refeito) aparecem como "não medido". Nenhuma
  porcentagem de economia é calculada ou guardada.
- `chunk_index` (`STRICT, WITHOUT ROWID`, chave `repository_id` +
  `object_id`): pedaços (objetos) citados pelos manifests de cada
  repositório, com `len` e `first_snapshot_id` (primeiro snapshot, em
  ordem de commit, que citou o pedaço). **É derivado**: refeito a partir
  dos manifests; o teste
  `chunk_index_is_rebuilt_identically_and_measures_are_recorded` confere
  que apagar e refazer, inclusive num catálogo novo, dá o mesmo
  resultado. **Nunca** é usado para concluir que um objeto existe: quem
  grava confere o repositório (teste
  `a_stale_index_never_makes_a_missing_object_count_as_present`).
- `snapshots.chunks_state`: nulo = ainda não indexado; `indexed`;
  `unreadable` (manifest ilegível; fora do índice).
- Quando indexa: logo depois de cada commit (falha só gera aviso) e ao
  abrir o repositório (completa o que faltar; teste de queda real em
  todos os pontos). Snapshot mais antigo que o último indexado → índice do
  repositório refeito do zero, na ordem certa
  (`a_snapshot_older_than_the_chunk_index_triggers_a_full_rebuild`).
- Migração de catálogo existente: cópia prévia verificada
  (`catalog-v5-pre-v6-….db`); tabelas novas vazias e `chunks_state` nulo;
  a primeira abertura de cada repositório preenche o índice. O índice de
  versões (0005) fica como está. Checksum congelado no teste
  `published_migration_checksums_are_frozen`.

### 8.11 Esquema v7 (`0007_destinations.sql`, Fase 9)

- `destinations` (`STRICT`, FK → `repositories`): um destino (cópia) por
  linha — `kind` (`folder` nesta fase), `location` (caminho absoluto,
  `UNIQUE COLLATE NOCASE`: um local serve um único destino), `medium`
  (`fixed`/`removable`/`network`/`other`, detectado no cadastro),
  `created_at`; resultado do **último envio**: `last_attempt_at`,
  `last_result` (`ok`/`partial`/`failed`), `last_code`, `last_detail`
  (≤ 1024 caracteres; mensagens não contêm segredos);
  `last_success_at` e `snapshots_on_copy` só mudam quando o envio termina
  completo.
- Índice `destinations_by_repository`.
- **Não é derivado do repositório**: o cadastro é a configuração (e o
  consentimento) do usuário. Perder o catálogo perde os cadastros; as
  cópias continuam inteiras e podem ser cadastradas de novo (a pasta com
  a cópia do mesmo repositório é aceita).
- Migração de catálogo existente: cópia prévia verificada
  (`catalog-v6-pre-v7-….db`); tabela nova vazia. Teste
  `v6_catalog_migrates_to_v7_keeping_data_and_without_destinations`;
  checksum congelado em `published_migration_checksums_are_frozen`.
- Auditoria: `destination.added`, `destination.removed`,
  `destination.send` (resultado e contagens, sem caminhos de arquivos
  nem segredos), `destination.verified`.

### 8.12 Esquema v8 (`0008_destination_sftp.sql`, Fase 9b)

- `destination_sftp` (`STRICT`, FK → `destinations` com `ON DELETE
  CASCADE`): uma linha por destino `kind = 'sftp'` — `host`, `port`,
  `username`, `remote_path` (absoluto, começa com `/`), chave do servidor
  confirmada (`host_key_algorithm`, `host_key_fingerprint` `SHA256:…`,
  `host_key_confirmed_at`), `auth` (`key`/`password`) e `key_path` (só
  com `key`; CHECK garante).
- **Nenhum segredo no catálogo.** A senha do servidor ou a frase da chave
  SSH ficam em `%LOCALAPPDATA%\PandaBackup\keys\destino-<id>.segredo`:
  mesmo layout do `catalog.key` (§8.2) com magic `PBDS`, versão 1,
  proteção DPAPI do usuário atual, entropia adicional
  `PANDA BACKUP / destination secret / v1 / <id do destino>` (o arquivo
  não serve para outro destino), segredo de até 1024 bytes; gravação
  atômica e relida antes de confirmar. Arquivo ausente = pede (`destino
  senha`); ilegível (outro usuário/computador) = erro, nada apagado.
  Removido junto com o destino (`destino remover`; falha avisada).
- Cadastro numa transação (destino + linha SFTP); `destino confiar`
  atualiza só a chave do servidor (auditoria
  `destination.host_key_trusted` com a anterior e a nova).
- Auditoria nova: `destination.downloaded` (contagens, sem caminhos de
  arquivos), `destination.host_key_trusted`.
- Migração de catálogo existente: cópia prévia verificada
  (`catalog-v7-pre-v8-….db`); tabela nova vazia; destinos de pasta
  intactos. Testes `v7_catalog_migrates_to_v8_keeping_destinations` e
  `sftp_destinations_keep_connection_data_without_secrets` (nenhum dado
  de autenticação no banco); checksum congelado em
  `published_migration_checksums_are_frozen`.
- Rollback: o binário da Fase 9 recusa o catálogo v8 (esquema mais
  novo); volta-se pela cópia `catalog-v7-pre-v8-….db` (§8.4), perdendo
  só os cadastros SFTP feitos depois (as cópias no servidor continuam
  inteiras).

### 8.13 Esquema v9 (`0009_destination_s3.sql`, Fase 9c)

- `destination_s3` (`STRICT`, FK → `destinations` com `ON DELETE
  CASCADE`): uma linha por destino `kind = 's3'` — `endpoint`
  (`https://servidor[:porta]`; `http://` só para testes em loopback),
  `bucket` (3–63), `prefix` (pasta no bucket, sem barra no início nem no
  fim, `''` = raiz), `region`, `addressing` (`path`/`virtual-host`),
  `access_key_id`.
- **Nenhum segredo no catálogo.** O segredo da chave de acesso fica em
  `keys\destino-<id>.segredo`, no mesmo formato da §8.12 (DPAPI, ligado
  ao id do destino). Obrigatório (`needs_secret`), pedido no cadastro e
  trocado com `destino senha` (conferido no servidor antes).
- Cadastro numa transação (destino + linha S3); a marca do destino é
  gravada no bucket depois e, se falhar, o cadastro é desfeito.
- Migração de catálogo existente: cópia prévia verificada
  (`catalog-v8-pre-v9-….db`); tabela nova vazia; destinos de pasta e
  SFTP intactos. Testes `v8_catalog_migrates_to_v9_keeping_sftp_destinations`,
  `v7_catalog_migrates_to_the_latest_keeping_destinations` e
  `s3_destinations_keep_connection_data_without_secrets` (CHECKs: URL,
  pasta, bucket, endereçamento e chave vazia recusados, nada pela
  metade); checksum congelado em `published_migration_checksums_are_frozen`.
- Rollback: o binário da Fase 9b recusa o catálogo v9 (esquema mais
  novo); volta-se pela cópia `catalog-v8-pre-v9-….db` (§8.4), perdendo
  só os cadastros S3 feitos depois (as cópias no bucket continuam
  inteiras).

### 8.14 Esquema v10 (`0010_retention.sql`, Fase 10)

- `retention_policies` (`STRICT`, PK = FK → `repositories`): uma linha
  por repositório — `keep_last`, `keep_daily`, `keep_weekly`,
  `keep_monthly`, `keep_yearly` (1–1 000 000 ou nulo), `keep_within_days`
  (1–365 000 ou nulo), `safety_days` (`NOT NULL DEFAULT 7`, 1–3650) e
  `updated_at`. As regras valem para cada pasta de origem (linha) do
  repositório; sem linha = sem regras.
- `snapshot_removals` (`STRICT`): a **marca** de remoção, que só existe
  no catálogo (o formato do repositório não muda) — `snapshot_id` (PK,
  36 caracteres, **sem FK**: a linha sobrevive à remoção do snapshot e
  serve de registro), `repository_id` (FK), `committed_at` e
  `source_label` copiados no momento da marca, `reason` (`policy` |
  `manual`), `marked_at`, `eligible_at` (CHECK `eligible_at >
  marked_at`) e `removed_at` (nulo enquanto pendente; CHECK `removed_at
  >= marked_at`). Índice `snapshot_removals_by_repository`.
- Marcar é uma transação: snapshot desconhecido ou de outro repositório
  → nada é marcado. Marcar de novo **não** adia nem antecipa o prazo
  (`ON CONFLICT DO NOTHING`). Desfazer só vale para marca pendente.
- `finish_removals` (depois que a coleta apagou os commits, ou quando a
  sincronização ao abrir encontra um marcado sem commit): numa transação
  grava `removed_at`, limpa `file_changes` e `chunk_index` do
  repositório (refeitos em seguida: a história guarda diferenças entre
  snapshots seguidos, e um snapshot do meio que sai muda essas
  diferenças), zera as colunas de índice e `chunks_state`, solta
  `monitored_folders.last_snapshot_id` que apontava para ele e apaga
  `snapshot_metrics` e a linha de `snapshots`.
- A sincronização só conclui a remoção de um snapshot sem commit se a
  marca dele já venceu. Sem marca, ou ainda no prazo, ele vira
  `degraded` (nada some do catálogo por defeito).
- `unmark_removal` só desfaz marca pendente do próprio repositório.
- Migração de catálogo existente: cópia prévia verificada
  (`catalog-v9-pre-v10-….db`); tabelas novas vazias; destinos e
  snapshots intactos. Testes `v9_catalog_migrates_to_v10_keeping_s3_destinations_and_snapshots`,
  `retention_policies_roundtrip_and_respect_the_limits`,
  `marks_keep_the_first_deadline_and_can_be_undone_until_removal` e
  `finishing_a_removal_takes_the_snapshot_and_its_indexes_out_of_the_catalog`;
  checksum congelado em `published_migration_checksums_are_frozen`.
- Rollback: o binário da Fase 9c recusa o catálogo v10 (esquema mais
  novo). Voltando pela cópia `catalog-v9-pre-v10-….db` (§8.4), os
  snapshots já removidos pela coleta aparecem para a versão antiga como
  "sem registro de commit" (`degraded`), porque ela não conhece as marcas;
  os que ficaram continuam íntegros e restauráveis (REPOSITORY_FORMAT
  §14.6).

### 8.15 Esquema v11 (`0011_security.sql`, Fase 11)

- `security_alerts` (`STRICT`): um alerta — `id` (36), `repository_id`
  (FK), `kind` (`activity` | `repository`), `folder_id`, `folder_path` e
  `snapshot_id` (**sem FK**: o alerta continua no histórico depois que a
  pasta sai do monitor ou o snapshot é removido), `opened_at`, `summary`
  (JSON só com contagens e limites, 2–16 384), `status` (`open` |
  `false_positive` | `confirmed`) e `resolved_at`. CHECKs: aberto ⇔
  `resolved_at` nulo; alerta de atividade exige pasta e snapshot.
  Índice `security_alerts_by_repository (repository_id, status)`.
- `security_evidence` (`STRICT`): exemplos de cada sinal (`type_mismatch`,
  `text_random`, `new_extension`, `ransom_note`, `repository_damage`,
  `repository_file`), `item` (caminho **relativo** à pasta monitorada ou
  ao repositório) e `detail` (≤ 1024). No máximo 20 por sinal (código).
- `monitor_pauses` (`STRICT`, PK = FK → `monitored_folders`): `reason`
  (`manual` | `alert`), `alert_id` (FK; obrigatório ⇔ `alert`) e
  `since`. Pausa não apaga nem deixa de gravar a fila (`monitor_events`).
- `repository_freezes` (`STRICT`, PK = FK → `repositories`): congelamento
  **manual**. Alerta aberto congela sem linha aqui (`freeze_state` junta
  os dois).
- `security_settings` (`STRICT`, PK = FK → `monitored_folders`):
  sensibilidade `low` | `medium` | `high` (sem linha = média).
- `security_exclusions` (`STRICT`): `kind` (`extension` | `subfolder`),
  `value` (`COLLATE NOCASE`), `UNIQUE (folder_id, kind, value)`.
- Transações: abrir um alerta de atividade grava, numa transação só, o
  alerta, as evidências, a pausa da pasta **e** o fechamento do ciclo do
  monitor (fila até a marca d'água, `last_snapshot_id` = snapshot do
  alerta): uma queda nunca deixa um sem o outro (teste
  `a_crash_right_after_the_alert_keeps_it_consistent`). Alerta de
  repositório com outro aberto do mesmo repositório **junta** as
  evidências novas nele (sem repetir sinal+item; o limite de 20 por
  sinal vale depois de tirar as conhecidas) e refaz o resumo com as
  contagens de tudo o que ele juntou (`json_object`). Resolver como falso
  positivo apaga as pausas por esse alerta na mesma transação; confirmado
  mantém a pausa. Cada mudança vai para a auditoria
  (`security.alert_opened`, `security.alert_resolved`, `security.frozen`,
  `security.unfrozen`, `security.settings_changed`, `monitor.paused`,
  `monitor.resumed`).
- `remove_monitored_folder` também apaga pausa, sensibilidade e exceções
  da pasta (os alertas ficam); a CLI recusa remover pasta pausada por
  alerta. `resume_folder` só apaga a pausa se motivo e alerta forem os
  conferidos (`DELETE … WHERE reason = ? AND alert_id IS ?`).
- Snapshots "suspeitos" (`suspect_snapshots`): os de alertas de atividade
  abertos ou confirmados **e** os da mesma pasta com commit depois do
  snapshot-base do alerta (`json_extract(summary, '$.baseCommittedAt')`)
  e antes do snapshot do alerta (ciclo que caiu entre o commit e o
  alerta); a retenção os mantém sem contar (ADR-023).
- Migração de catálogo existente: cópia prévia verificada
  (`catalog-v10-pre-v11-….db`); tabelas novas vazias; nada existente
  muda. Testes `v10_catalog_migrates_to_v11_without_alerts`,
  `an_activity_alert_pauses_the_folder_freezes_and_marks_the_snapshot`,
  `a_confirmed_attack_keeps_the_folder_paused_and_the_snapshot_suspect`,
  `repository_alerts_add_new_evidence_to_the_open_one` e
  `manual_freeze_pause_and_detection_settings`; checksum congelado em
  `published_migration_checksums_are_frozen`.
- Rollback: o binário da Fase 10 recusa o catálogo v11 (esquema mais
  novo). Voltando pela cópia `catalog-v10-pre-v11-….db` (§8.4), perdem-se
  alertas, pausas, congelamentos e ajustes da detecção — inclusive a
  proteção dos snapshots suspeitos contra a retenção. Por isso: resolver
  os alertas (ou anotar os snapshots suspeitos) **antes** de voltar.
  Repositório e snapshots não mudam (formato inalterado).

### 8.16 Esquema v12 (`0012_destination_lock.sql`, Fase 11b)

- `destination_lock` (`STRICT`, PK = FK → `destinations` com `ON DELETE
  CASCADE`): destino S3 imutável. `min_days` (1–36500), `mode`
  (`COMPLIANCE` | `GOVERNANCE`, o visto na prova),
  `credential_can_delete` (0/1: a chave criou marca de exclusão na
  prova), `proven_at` (data da versão de prova pelo **relógio do
  servidor**, UTC, RFC 3339: a linha do tempo começa nela) e
  `renewed_until` (menor retenção
  garantida de **todos** os arquivos da cópia; `NULL` = desconhecida, o
  próximo envio estende tudo). Sem linha = destino comum.
- Gravada no cadastro, depois da marca do destino; se falhar, o cadastro
  é desfeito. `renewed_until` desce antes das gravações de cada envio
  (agora + N − 1 h), é regravado no fim (depois de estender tudo, ou com a
  menor entre a data de antes e a menor relida) e apagado (`NULL`) quando
  um envio acha objeto sem trava ou não consegue estender. Auditoria:
  `destination.added` (com modo e prazo), `destination.lock_extended` e
  `destination.keys_sent` (fatias de chave enviadas; a linha do tempo
  separa as trocas feitas aqui), lida por `audit_events_of_kind`.
- Migração de catálogo existente: cópia prévia verificada
  (`catalog-v11-pre-v12-….db`); tabela nova vazia; destinos existentes
  continuam comuns (imutável só num cadastro novo). Teste
  `v11_catalog_migrates_to_v12_and_s3_destinations_become_lockable`;
  checksum congelado.
- Rollback: o binário da Fase 11 recusa o catálogo v12. Voltando pela
  cópia `catalog-v11-pre-v12-….db`, o destino continua cadastrado como
  comum: os envios deixam de conferir a trava e de estendê-la (a trava
  que já está no bucket continua valendo até vencer). Repositório e
  cópias não mudam.

### 8.17 Fase Agente A (ADR-025): sem migração

- Esquema continua v12. O plano previa a migração 0013 (dono por pasta
  monitorada) "se necessário": não foi, porque cada serviço tem **um**
  dono (quem adotou) e as leituras de origem são conferidas contra o SID
  dele.
- O serviço tem o **próprio** catálogo em
  `%ProgramData%\<serviço>\PandaBackup\catalog`, com chave DPAPI da conta
  do serviço. Ele nasce na adoção por `copy_rekeyed`: a API de backup do
  SQLite copia página por página de um banco SQLCipher para outro com
  **outra** chave (testado: tudo preservado, a chave antiga não abre a
  cópia, nada é sobrescrito, chave errada não cria nada). Do usuário para
  o serviço o catálogo viaja cifrado com uma chave de transporte de uso
  único (derivada de uma chave aleatória que só passa pelo pipe).
- O catálogo do usuário **não muda** na adoção. Depois da devolução, os
  snapshots feitos pelo serviço estão no repositório e `catalog sync`
  os traz.
- Evento de auditoria novo: `agent.adopted` (no catálogo do serviço,
  com quantas chaves e segredos vieram).
- Rollback: `agente devolver` (permissões dos repositórios voltam para
  o usuário). O catálogo do serviço fica guardado (nada é apagado).

### 8.18 Fase Agente B1 (ADR-026): migração 0013 (agendas)

- `schedules(repository_id, task, enabled, every_minutes, updated_at)`,
  chave (repositório, tarefa). `task` ∈ `send`, `copy_check`,
  `copy_check_full`, `repo_check`, `retention`; `every_minutes` de 1 a
  527 040 (366 dias). Sem linha = padrão da tarefa (envio e retenção
  diários, conferência e verificação semanais, conferência completa
  mensal; só a retenção nasce desligada).
- `task_state(repository_id, task, target, since, last_attempt_at,
  last_outcome, last_code, last_done_at, failures)`, chave (repositório,
  tarefa, alvo). `target` vazio = o repositório; senão, o id do destino
  (até 64 caracteres). `last_outcome` ∈ `ok`, `problems`, `failed`,
  `skipped`, `preview`; `failures` conta falhas seguidas (espera não
  conta). `STRICT`, `CHECK` em tudo o que tem faixa.
- Ligar a retenção apaga o estado dela (a próxima rodada automática é
  prévia). Remover um destino apaga o estado das tarefas dele, na mesma
  transação.
- Eventos de auditoria novos: `schedule.set`, `schedule.disabled`,
  `task.send`, `task.copy_check`, `task.copy_check_full`,
  `task.repo_check`, `task.retention` (resultado e código, sem caminhos).
- Migração de catálogo existente: cópia prévia verificada
  (`catalog-v12-pre-v13-….db`); tabelas novas vazias (valem os padrões).
  Teste `v12_catalog_migrates_to_v13_with_default_schedules`; checksum
  congelado.
- Rollback: o binário da Agente A recusa o catálogo v13. Voltando pela
  cópia `catalog-v12-pre-v13-….db`, perdem-se só as agendas mudadas e o
  histórico das tarefas (o binário antigo não roda tarefas). Repositório,
  cópias e snapshots não mudam.

### 8.19 Fase USN + R24, parte B (ADR-033): migração 0014 (posição no journal)

- `monitor_journal(folder_id, journal_id, next_usn, base_snapshot_id,
  last_mode, last_reason, last_records, last_listed_dirs, updated_at)`,
  uma linha por pasta monitorada. `journal_id` (hex, 16 dígitos) e
  `next_usn` são nulos juntos (volume sem journal). `base_snapshot_id`
  é o snapshot com o qual a posição vale (sem chave estrangeira: a
  coleta apaga snapshots, e posição de outro snapshot só leva a uma
  conferência completa). `last_mode` ∈ `journal`, `full`;
  `last_reason` é o código do motivo da conferência completa
  (`no_cursor`, `journal_replaced`, `records_lost`, `too_many_records`,
  `base_without_ids`, `periodic`, `shadow_copy`, `reconnected`,
  `read_failed`, `journal_not_active`, `not_supported`, …). `STRICT`,
  `CHECK` em tudo o que tem faixa.
- Gravada na mesma transação que fecha o ciclo
  (`finish_monitor_cycle`); apagada com a pasta (`monitor remove`).
- É só um atalho: sem a linha (catálogo antigo, perdido ou
  reconstruído), o ciclo seguinte confere a pasta inteira e a grava de
  novo. Nada aqui entra na reconstrução a partir do repositório.
- Migração de catálogo existente: cópia prévia verificada
  (`catalog-v13-pre-v14-….db`); tabela nova vazia. Teste
  `v13_catalog_migrates_to_v14_and_the_first_cycle_checks_everything`;
  checksum congelado.
- Rollback: o binário da parte A recusa o catálogo v14. Voltando pela
  cópia `catalog-v13-pre-v14-….db`, perde-se só a posição no journal e
  o que mudou no catálogo depois da migração (o repositório continua a
  fonte da verdade; snapshots novos voltam pela sincronização ao abrir
  o repositório).
