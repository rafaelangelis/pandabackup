-- 0014_monitor_journal: posição no USN Journal de cada pasta monitorada
-- (Fase "USN + R24", parte B, ADR-033).
-- ATENÇÃO: depois de publicado, este arquivo NUNCA pode ser alterado.
--
-- É só um atalho para o monitor não percorrer a pasta inteira: sem linha
-- (catálogo antigo, perdido ou reconstruído), o próximo ciclo confere a
-- pasta inteira e grava a posição de novo. Nada aqui é fonte da verdade
-- dos backups (que continua sendo o repositório).
CREATE TABLE monitor_journal (
    folder_id        TEXT    NOT NULL PRIMARY KEY REFERENCES monitored_folders (id),
    -- Posição no journal até onde as mudanças estão no snapshot
    -- `base_snapshot_id` (ID do journal em hex com 16 dígitos). Nulas:
    -- volume sem journal (FAT, rede, journal desligado).
    journal_id       TEXT    CHECK (journal_id IS NULL OR length(journal_id) = 16),
    next_usn         INTEGER CHECK (next_usn IS NULL OR next_usn >= 0),
    -- Snapshot com o qual a posição vale. Sem chave estrangeira: a coleta
    -- apaga snapshots, e posição de outro snapshot só leva a uma
    -- conferência completa.
    base_snapshot_id TEXT    CHECK (base_snapshot_id IS NULL OR length(base_snapshot_id) = 36),
    -- Último ciclo: 'journal' (só o que mudou) ou 'full' (pasta inteira),
    -- com o motivo da conferência completa (código estável).
    last_mode        TEXT    NOT NULL CHECK (last_mode IN ('journal', 'full')),
    last_reason      TEXT    CHECK (last_reason IS NULL OR length(last_reason) <= 64),
    last_records     INTEGER NOT NULL CHECK (last_records >= 0),
    last_listed_dirs INTEGER NOT NULL CHECK (last_listed_dirs >= 0),
    updated_at       TEXT    NOT NULL,
    CHECK ((journal_id IS NULL) = (next_usn IS NULL))
) STRICT;
