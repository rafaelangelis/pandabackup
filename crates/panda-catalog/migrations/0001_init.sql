-- 0001_init: fundação do catálogo (Fase 1).
-- ATENÇÃO: depois de publicado, este arquivo NUNCA pode ser alterado.
-- O checksum BLAKE3 dele fica gravado em schema_migrations e o aplicativo
-- recusa abrir um catálogo cujo histórico não confere.
-- Novas mudanças de esquema = novo arquivo NNNN_nome.sql.

-- Identidade do catálogo (uma única linha).
CREATE TABLE catalog_info (
    singleton              INTEGER PRIMARY KEY CHECK (singleton = 1),
    catalog_id             TEXT    NOT NULL CHECK (length(catalog_id) = 36),
    created_at             TEXT    NOT NULL,
    created_by_app_version TEXT    NOT NULL
) STRICT;

-- Ações administrativas e de restauração. Nunca contém segredos nem
-- conteúdo de arquivos (SECURITY.md §9).
CREATE TABLE audit_events (
    id          TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 36),
    occurred_at TEXT NOT NULL,
    kind        TEXT NOT NULL CHECK (length(kind) BETWEEN 1 AND 64),
    outcome     TEXT NOT NULL CHECK (outcome IN ('success', 'failure')),
    detail      TEXT CHECK (detail IS NULL OR length(detail) <= 1024)
) STRICT;

CREATE INDEX audit_events_by_time ON audit_events (occurred_at DESC);
