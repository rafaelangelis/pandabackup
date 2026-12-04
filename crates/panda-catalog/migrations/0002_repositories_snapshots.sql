-- 0002_repositories_snapshots: repositórios e snapshots (Fase 2).
-- ATENÇÃO: depois de publicado, este arquivo NUNCA pode ser alterado.
-- O catálogo é um índice: a fonte da verdade são os registros de commit e
-- manifests do repositório (ADR-002). Estas tabelas podem ser reconstruídas
-- a partir dele (pandabackup-cli catalog sync).

CREATE TABLE repositories (
    id             TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 36),
    -- Caminho da pasta do repositório (dado sensível; o catálogo é cifrado).
    location       TEXT    NOT NULL CHECK (length(location) BETWEEN 1 AND 32767),
    format_version INTEGER NOT NULL CHECK (format_version >= 1),
    created_at     TEXT    NOT NULL,
    registered_at  TEXT    NOT NULL,
    last_opened_at TEXT
) STRICT;

CREATE TABLE snapshots (
    id            TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 36),
    repository_id TEXT    NOT NULL REFERENCES repositories (id),
    status        TEXT    NOT NULL
                  CHECK (status IN ('pending', 'committed', 'failed', 'degraded')),
    -- Nulo só quando o snapshot foi descoberto com o commit ilegível.
    started_at    TEXT,
    committed_at  TEXT,
    manifest_id   TEXT    CHECK (manifest_id IS NULL OR length(manifest_id) = 64),
    entry_count   INTEGER CHECK (entry_count IS NULL OR entry_count >= 0),
    logical_bytes INTEGER CHECK (logical_bytes IS NULL OR logical_bytes >= 0),
    status_detail TEXT    CHECK (status_detail IS NULL OR length(status_detail) <= 1024),
    updated_at    TEXT    NOT NULL,
    -- Concluído exige o que o torna restaurável.
    CHECK (status <> 'committed' OR (committed_at IS NOT NULL AND manifest_id IS NOT NULL))
) STRICT;

CREATE INDEX snapshots_by_repository ON snapshots (repository_id, started_at DESC);

-- Um snapshot concluído nunca volta a pendente nem vira "falhou"; se algo
-- se perder depois, ele passa a 'degraded' (e pode voltar a 'committed').
CREATE TRIGGER snapshots_committed_is_final
BEFORE UPDATE OF status ON snapshots
WHEN OLD.status = 'committed' AND NEW.status IN ('pending', 'failed')
BEGIN
    SELECT RAISE(ABORT, 'snapshot concluído não pode voltar a pending/failed');
END;
