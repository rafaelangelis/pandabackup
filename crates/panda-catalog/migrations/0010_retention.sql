-- 0010_retention: regras de retenção e snapshots marcados para remoção
-- (Fase 10).
-- ATENÇÃO: depois de publicado, este arquivo NUNCA pode ser alterado.
--
-- A marca fica só aqui: enquanto ela não vence, o snapshot continua
-- inteiro no repositório (restaurável, enviado às cópias). Se o catálogo
-- se perder, as marcas se perdem e os snapshots ficam (lado seguro).

-- Regras de um repositório. Cada regra vale para cada pasta de origem
-- (linha do tempo) separadamente; nula = regra não usada.
CREATE TABLE retention_policies (
    repository_id    TEXT    NOT NULL PRIMARY KEY REFERENCES repositories (id),
    keep_last        INTEGER CHECK (keep_last IS NULL OR keep_last BETWEEN 1 AND 1000000),
    keep_daily       INTEGER CHECK (keep_daily IS NULL OR keep_daily BETWEEN 1 AND 1000000),
    keep_weekly      INTEGER CHECK (keep_weekly IS NULL OR keep_weekly BETWEEN 1 AND 1000000),
    keep_monthly     INTEGER CHECK (keep_monthly IS NULL OR keep_monthly BETWEEN 1 AND 1000000),
    keep_yearly      INTEGER CHECK (keep_yearly IS NULL OR keep_yearly BETWEEN 1 AND 1000000),
    keep_within_days INTEGER CHECK (keep_within_days IS NULL OR keep_within_days BETWEEN 1 AND 365000),
    -- Dias entre a marca e a remoção de verdade (desfazer é possível até lá).
    safety_days      INTEGER NOT NULL DEFAULT 7 CHECK (safety_days BETWEEN 1 AND 3650),
    updated_at       TEXT    NOT NULL
) STRICT;

-- Snapshots marcados (removed_at nulo) e já removidos (registro do que
-- saiu: a linha em `snapshots` é apagada junto com o commit).
CREATE TABLE snapshot_removals (
    snapshot_id   TEXT    NOT NULL PRIMARY KEY CHECK (length(snapshot_id) = 36),
    repository_id TEXT    NOT NULL REFERENCES repositories (id),
    -- Dados do snapshot no momento da marca (para o relatório depois que
    -- ele sair).
    committed_at  TEXT,
    source_label  TEXT    CHECK (source_label IS NULL OR length(source_label) BETWEEN 1 AND 1024),
    -- 'policy' = pelas regras; 'manual' = pedido pelo nome.
    reason        TEXT    NOT NULL CHECK (reason IN ('policy', 'manual')),
    marked_at     TEXT    NOT NULL,
    -- A partir de quando a coleta pode removê-lo.
    eligible_at   TEXT    NOT NULL,
    removed_at    TEXT,
    CHECK (eligible_at > marked_at),
    CHECK (removed_at IS NULL OR removed_at >= marked_at)
) STRICT;

CREATE INDEX snapshot_removals_by_repository ON snapshot_removals (repository_id, removed_at);
