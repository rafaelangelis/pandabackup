-- 0004_monitor: pastas monitoradas, fila de eventos e lacunas (Fase 4).
-- ATENÇÃO: depois de publicado, este arquivo NUNCA pode ser alterado.
-- Caminhos são dados sensíveis; o catálogo é cifrado (SQLCipher).

CREATE TABLE monitored_folders (
    id                   TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 36),
    repository_id        TEXT    NOT NULL REFERENCES repositories (id),
    source_path          TEXT    NOT NULL COLLATE NOCASE
                         CHECK (length(source_path) BETWEEN 1 AND 32767),
    -- Volume e ID da pasta ("<volume hex 16>:<arquivo hex 32>"): detecta
    -- disco trocado ou pasta recriada no mesmo caminho.
    root_identity        TEXT    NOT NULL CHECK (length(root_identity) = 49),
    stability_ms         INTEGER NOT NULL CHECK (stability_ms BETWEEN 100 AND 3600000),
    max_wait_ms          INTEGER NOT NULL CHECK (max_wait_ms BETWEEN 1000 AND 86400000),
    reconcile_interval_s INTEGER NOT NULL CHECK (reconcile_interval_s BETWEEN 10 AND 604800),
    state                TEXT    NOT NULL
                         CHECK (state IN ('stopped', 'active', 'unavailable', 'volume_mismatch')),
    state_detail         TEXT    CHECK (state_detail IS NULL OR length(state_detail) <= 1024),
    -- Último snapshot concluído desta pasta: base do próximo (incremental).
    last_snapshot_id     TEXT    REFERENCES snapshots (id),
    last_reconciled_at   TEXT,
    -- Batimento enquanto o monitor roda: mede lacunas depois de uma queda.
    last_alive_at        TEXT,
    stopped_cleanly      INTEGER NOT NULL DEFAULT 0 CHECK (stopped_cleanly IN (0, 1)),
    created_at           TEXT    NOT NULL,
    UNIQUE (repository_id, source_path)
) STRICT;

-- Fila durável: um item por caminho alterado e ainda não incluído num
-- snapshot. Gravado antes de ser processado; removido só depois do commit
-- (ou da conferência que concluiu que nada mudou). Um evento repetido para
-- o mesmo caminho substitui o anterior e recebe um id maior
-- (AUTOINCREMENT: ids nunca reutilizados), para não ser apagado por um
-- snapshot que começou antes dele.
CREATE TABLE monitor_events (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    folder_id   TEXT    NOT NULL REFERENCES monitored_folders (id),
    -- Caminho relativo à pasta, UTF-16LE sem perdas (nomes do Windows
    -- podem ter surrogates isolados).
    path        BLOB    NOT NULL CHECK (length(path) BETWEEN 2 AND 65534),
    action      TEXT    NOT NULL
                CHECK (action IN ('added', 'removed', 'modified', 'renamed_old', 'renamed_new')),
    observed_at TEXT    NOT NULL,
    UNIQUE (folder_id, path)
) STRICT;

-- Períodos (ou instantes) em que alterações podem não ter sido vistas.
-- Nunca escondidos: aparecem no status e na auditoria.
CREATE TABLE monitor_gaps (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    folder_id  TEXT    NOT NULL REFERENCES monitored_folders (id),
    started_at TEXT    NOT NULL,
    -- Nulo enquanto a lacuna está aberta (ex.: pasta ainda indisponível).
    ended_at   TEXT,
    reason     TEXT    NOT NULL
               CHECK (reason IN ('stopped', 'interrupted', 'unavailable', 'volume_mismatch',
                                 'overflow', 'queue_full', 'watcher_failed'))
) STRICT;

CREATE INDEX monitor_gaps_by_folder ON monitor_gaps (folder_id, id DESC);
