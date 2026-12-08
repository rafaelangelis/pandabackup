-- 0013_schedules: agendas das tarefas automáticas do serviço (fase
-- Agente B, ADR-026).
-- ATENÇÃO: depois de publicado, este arquivo NUNCA pode ser alterado.
--
-- Sem linha em `schedules` = padrão da tarefa (ver ADR-026). As tarefas só
-- rodam sozinhas dentro do serviço do Windows; fora dele, nada é agendado.
-- Se o catálogo se perder, as agendas voltam ao padrão (retenção e coleta
-- automáticas desligadas: lado seguro).

-- Tarefas: send (envio às cópias), copy_check (conferência da cópia sem
-- senha), copy_check_full (conferência decifrando, só cópia em pasta),
-- repo_check (verificação do repositório) e retention (aplicar as regras
-- e coletar).
CREATE TABLE schedules (
    repository_id TEXT    NOT NULL REFERENCES repositories (id),
    task          TEXT    NOT NULL CHECK (task IN ('send', 'copy_check', 'copy_check_full',
                                                   'repo_check', 'retention')),
    enabled       INTEGER NOT NULL CHECK (enabled IN (0, 1)),
    -- Intervalo entre execuções (no envio: prazo máximo sem enviar, mesmo
    -- sem snapshot novo).
    every_minutes INTEGER NOT NULL CHECK (every_minutes BETWEEN 1 AND 527040),
    updated_at    TEXT    NOT NULL,
    PRIMARY KEY (repository_id, task)
) STRICT;

-- Última execução de cada tarefa, por repositório (target = '') ou por
-- destino (target = id do destino; as linhas saem junto com o destino).
CREATE TABLE task_state (
    repository_id   TEXT    NOT NULL REFERENCES repositories (id),
    task            TEXT    NOT NULL CHECK (task IN ('send', 'copy_check', 'copy_check_full',
                                                     'repo_check', 'retention')),
    target          TEXT    NOT NULL CHECK (length(target) <= 64),
    -- Desde quando a tarefa é acompanhada (a primeira execução periódica
    -- vem um intervalo depois disto).
    since           TEXT    NOT NULL,
    last_attempt_at TEXT,
    -- ok; problems (rodou e achou problema); failed (não conseguiu
    -- rodar); skipped (esperando: sem o usuário, na bateria, congelado,
    -- sem chave); preview (primeira retenção depois de ligar: só prévia).
    last_outcome    TEXT    CHECK (last_outcome IS NULL OR last_outcome IN
                                   ('ok', 'problems', 'failed', 'skipped', 'preview')),
    -- Código do erro ou do motivo (nunca caminhos nem segredos).
    last_code       TEXT    CHECK (last_code IS NULL OR length(last_code) BETWEEN 1 AND 100),
    -- Última execução que terminou (ok, problems ou preview).
    last_done_at    TEXT,
    -- Falhas seguidas (espera crescente entre tentativas).
    failures        INTEGER NOT NULL DEFAULT 0 CHECK (failures BETWEEN 0 AND 1000000),
    PRIMARY KEY (repository_id, task, target)
) STRICT;
