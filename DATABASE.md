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
