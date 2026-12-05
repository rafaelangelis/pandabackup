-- 0005_history: versões por arquivo e linha do tempo (Fase 5).
-- ATENÇÃO: depois de publicado, este arquivo NUNCA pode ser alterado.
-- Tudo aqui é índice: é refeito a partir dos manifests do repositório
-- (snapshots são a fonte da verdade; ADR-002 e ADR-015).

-- Dados do manifest v3 (nulos em manifests anteriores).
ALTER TABLE snapshots ADD COLUMN source_identity TEXT
    CHECK (source_identity IS NULL OR length(source_identity) = 49);
ALTER TABLE snapshots ADD COLUMN source_label TEXT
    CHECK (source_label IS NULL OR length(source_label) BETWEEN 1 AND 1024);
-- Estado do índice deste snapshot: nulo = ainda não indexado;
-- 'indexed' = mudanças gravadas em file_changes; 'unreadable' = manifest
-- ilegível (snapshot degradado), fora da linha do tempo.
ALTER TABLE snapshots ADD COLUMN history_state TEXT
    CHECK (history_state IS NULL OR history_state IN ('indexed', 'unreadable'));
-- Linha do tempo (mesma pasta de origem) e snapshot anterior nela.
ALTER TABLE snapshots ADD COLUMN history_line TEXT
    CHECK (history_line IS NULL OR length(history_line) BETWEEN 1 AND 32767);
ALTER TABLE snapshots ADD COLUMN history_previous TEXT REFERENCES snapshots (id);
ALTER TABLE snapshots ADD COLUMN history_indexed_at TEXT;
CREATE INDEX snapshots_by_history_line ON snapshots (repository_id, history_line, committed_at);

-- O que mudou num snapshot em relação ao anterior da mesma linha. Só as
-- mudanças (não cada arquivo de cada snapshot).
CREATE TABLE file_changes (
    id           INTEGER NOT NULL PRIMARY KEY,
    snapshot_id  TEXT    NOT NULL REFERENCES snapshots (id),
    -- Caminho relativo à pasta de origem, UTF-16LE, componentes separados
    -- por '\' (preserva surrogates isolados). Dado sensível; catálogo cifrado.
    path         BLOB    NOT NULL CHECK (length(path) >= 2 AND length(path) % 2 = 0),
    -- Mesmo caminho sem diferenciar maiúsculas (busca).
    path_key     BLOB    NOT NULL CHECK (length(path_key) = length(path)),
    change       TEXT    NOT NULL CHECK (change IN
                 ('added', 'modified', 'metadata', 'renamed', 'moved_out', 'deleted', 'not_copied',
                  'returned')),
    is_dir       INTEGER NOT NULL CHECK (is_dir IN (0, 1)),
    -- Estado do item neste snapshot (nulos para 'deleted', 'moved_out' e
    -- 'not_copied', que descrevem ausência).
    size         INTEGER CHECK (size IS NULL OR size >= 0),
    content_hash TEXT    CHECK (content_hash IS NULL OR length(content_hash) = 64),
    created      INTEGER,
    modified     INTEGER,
    attributes   INTEGER CHECK (attributes IS NULL OR attributes BETWEEN 0 AND 7),
    file_id      TEXT    CHECK (file_id IS NULL OR length(file_id) = 32),
    -- 'renamed': de onde veio; 'moved_out': para onde foi.
    other_path   BLOB    CHECK (other_path IS NULL OR (length(other_path) >= 2 AND length(other_path) % 2 = 0)),
    -- 'not_copied': motivo (mesmos nomes do manifest) e detalhe.
    reason       TEXT    CHECK (reason IS NULL OR length(reason) <= 64),
    detail       TEXT    CHECK (detail IS NULL OR length(detail) <= 1024),
    UNIQUE (snapshot_id, path_key),
    CHECK ((change IN ('renamed', 'moved_out')) = (other_path IS NOT NULL)),
    CHECK ((change = 'not_copied') = (reason IS NOT NULL))
) STRICT;

CREATE INDEX file_changes_by_path ON file_changes (path_key, snapshot_id);
