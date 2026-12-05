-- 0006_chunks: pedaços conhecidos e medidas de gravação (Fase 6).
-- ATENÇÃO: depois de publicado, este arquivo NUNCA pode ser alterado.

-- Medidas da gravação de cada snapshot, feitas no momento do backup
-- (contagens reais, nunca estimativas). Não existem para snapshots
-- descobertos depois (ex.: catálogo refeito): aparecem como "não medido".
CREATE TABLE snapshot_metrics (
    snapshot_id         TEXT    NOT NULL PRIMARY KEY REFERENCES snapshots (id),
    -- Bytes lidos da origem (arquivos trazidos sem reler não contam).
    bytes_read          INTEGER NOT NULL CHECK (bytes_read >= 0),
    -- Objetos gravados agora e o tamanho do conteúdo deles.
    new_objects         INTEGER NOT NULL CHECK (new_objects >= 0),
    new_object_bytes    INTEGER NOT NULL CHECK (new_object_bytes >= 0),
    -- Objetos que já existiam e foram usados (cada um conta uma vez).
    reused_objects      INTEGER NOT NULL CHECK (reused_objects >= 0),
    reused_object_bytes INTEGER NOT NULL CHECK (reused_object_bytes >= 0),
    -- Arquivos trazidos do snapshot anterior sem reler a origem.
    carried_entries     INTEGER NOT NULL CHECK (carried_entries >= 0),
    -- Do início do snapshot até o commit.
    duration_ms         INTEGER NOT NULL CHECK (duration_ms >= 0),
    recorded_at         TEXT    NOT NULL
) STRICT;

-- Índice: pedaços (objetos) citados pelos manifests de cada repositório.
-- O repositório é a fonte da verdade; este índice é refeito a partir dos
-- manifests e nunca decide sozinho que um objeto existe.
CREATE TABLE chunk_index (
    repository_id     TEXT    NOT NULL REFERENCES repositories (id),
    object_id         TEXT    NOT NULL CHECK (length(object_id) = 64),
    len               INTEGER NOT NULL CHECK (len > 0),
    -- Primeiro snapshot (em ordem de commit) que citou o pedaço.
    first_snapshot_id TEXT    NOT NULL REFERENCES snapshots (id),
    PRIMARY KEY (repository_id, object_id)
) STRICT, WITHOUT ROWID;

-- Estado do índice de pedaços deste snapshot: nulo = ainda não indexado;
-- 'indexed'; 'unreadable' = manifest ilegível (snapshot degradado).
ALTER TABLE snapshots ADD COLUMN chunks_state TEXT
    CHECK (chunks_state IS NULL OR chunks_state IN ('indexed', 'unreadable'));
