-- 0011_security: alertas de atividade suspeita e de dano no repositório,
-- pausas do monitor, congelamento das exclusões e configuração da detecção
-- (Fase 11).
-- ATENÇÃO: depois de publicado, este arquivo NUNCA pode ser alterado.
--
-- Caminhos são dados sensíveis; o catálogo é cifrado (SQLCipher).

-- Um alerta. 'activity' = sinais medidos no backup de uma pasta;
-- 'repository' = arquivos do repositório sumiram ou mudaram.
-- Sem chave estrangeira para a pasta e o snapshot: o alerta continua no
-- histórico depois que a pasta sai do monitor ou o snapshot é removido.
CREATE TABLE security_alerts (
    id            TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 36),
    repository_id TEXT    NOT NULL REFERENCES repositories (id),
    kind          TEXT    NOT NULL CHECK (kind IN ('activity', 'repository')),
    folder_id     TEXT    CHECK (folder_id IS NULL OR length(folder_id) = 36),
    folder_path   TEXT    CHECK (folder_path IS NULL OR length(folder_path) BETWEEN 1 AND 32767),
    -- Snapshot gravado no ciclo em que a atividade foi vista.
    snapshot_id   TEXT    CHECK (snapshot_id IS NULL OR length(snapshot_id) = 36),
    opened_at     TEXT    NOT NULL,
    -- Contagens medidas e limites usados (JSON).
    summary       TEXT    NOT NULL CHECK (length(summary) BETWEEN 2 AND 16384),
    status        TEXT    NOT NULL
                  CHECK (status IN ('open', 'false_positive', 'confirmed')),
    resolved_at   TEXT,
    CHECK ((status = 'open') = (resolved_at IS NULL)),
    CHECK (kind = 'repository' OR (folder_id IS NOT NULL AND snapshot_id IS NOT NULL))
) STRICT;

CREATE INDEX security_alerts_by_repository ON security_alerts (repository_id, status);

-- Exemplos de cada sinal (limitados no código), para o usuário conferir.
CREATE TABLE security_evidence (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    alert_id TEXT    NOT NULL REFERENCES security_alerts (id),
    signal   TEXT    NOT NULL
             CHECK (signal IN ('type_mismatch', 'text_random', 'new_extension',
                               'ransom_note', 'repository_damage', 'repository_file')),
    item     TEXT    NOT NULL CHECK (length(item) BETWEEN 1 AND 32767),
    detail   TEXT    CHECK (detail IS NULL OR length(detail) <= 1024)
) STRICT;

CREATE INDEX security_evidence_by_alert ON security_evidence (alert_id, id);

-- Pasta sem ciclos de backup. Os avisos do vigia continuam indo para a
-- fila (nada se perde); só não viram snapshot até a retomada.
CREATE TABLE monitor_pauses (
    folder_id TEXT NOT NULL PRIMARY KEY REFERENCES monitored_folders (id),
    reason    TEXT NOT NULL CHECK (reason IN ('manual', 'alert')),
    alert_id  TEXT REFERENCES security_alerts (id),
    since     TEXT NOT NULL,
    CHECK ((reason = 'alert') = (alert_id IS NOT NULL))
) STRICT;

-- Congelamento manual das exclusões (retenção e coleta). Alertas abertos
-- congelam sem precisar de linha aqui.
CREATE TABLE repository_freezes (
    repository_id TEXT NOT NULL PRIMARY KEY REFERENCES repositories (id),
    since         TEXT NOT NULL
) STRICT;

-- Sensibilidade da detecção por pasta (sem linha = média).
CREATE TABLE security_settings (
    folder_id   TEXT NOT NULL PRIMARY KEY REFERENCES monitored_folders (id),
    sensitivity TEXT NOT NULL CHECK (sensitivity IN ('low', 'medium', 'high')),
    updated_at  TEXT NOT NULL
) STRICT;

-- Exceções: extensões (sem o ponto, minúsculas) e subpastas (caminho
-- relativo à pasta monitorada) que a detecção não conta.
CREATE TABLE security_exclusions (
    folder_id TEXT NOT NULL REFERENCES monitored_folders (id),
    kind      TEXT NOT NULL CHECK (kind IN ('extension', 'subfolder')),
    value     TEXT NOT NULL COLLATE NOCASE CHECK (length(value) BETWEEN 1 AND 32767),
    UNIQUE (folder_id, kind, value)
) STRICT;
