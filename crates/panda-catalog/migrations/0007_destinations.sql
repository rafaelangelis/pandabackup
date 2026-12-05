-- 0007_destinations: destinos (cópias do repositório em outro lugar) (Fase 9).
-- ATENÇÃO: depois de publicado, este arquivo NUNCA pode ser alterado.
-- O destino guarda uma cópia dos arquivos do repositório (já cifrados no
-- formato 3); esta tabela só lembra onde fica e como foi o último envio.
-- A fonte da verdade sobre o que a cópia contém é a própria cópia.

CREATE TABLE destinations (
    id                TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 36),
    repository_id     TEXT    NOT NULL REFERENCES repositories (id),
    -- Tipo de destino: 'folder' nesta fase (SFTP e S3 nas fases 9b/9c,
    -- sem mudar a tabela).
    kind              TEXT    NOT NULL CHECK (length(kind) BETWEEN 1 AND 32),
    -- Caminho da pasta (dado sensível; o catálogo é cifrado). Sem senha:
    -- pasta de rede usa o login do Windows.
    location          TEXT    NOT NULL CHECK (length(location) BETWEEN 1 AND 32767),
    -- Tipo de mídia no cadastro (conferido de novo a cada envio).
    medium            TEXT    NOT NULL
                      CHECK (medium IN ('fixed', 'removable', 'network', 'other', 'unavailable')),
    created_at        TEXT    NOT NULL,
    -- Último envio.
    last_attempt_at   TEXT,
    -- 'ok': tudo enviado e conferido; 'partial': parte enviada (ex.:
    -- conexão caiu), retomável; 'failed': nada mudou ou erro que precisa
    -- de atenção (conflito, conteúdo local corrompido).
    last_result       TEXT    CHECK (last_result IS NULL OR last_result IN ('ok', 'partial', 'failed')),
    last_code         TEXT    CHECK (last_code IS NULL OR length(last_code) <= 64),
    last_detail       TEXT    CHECK (last_detail IS NULL OR length(last_detail) <= 1024),
    last_success_at   TEXT,
    -- Snapshots com commit na cópia ao fim do último envio completo.
    snapshots_on_copy INTEGER CHECK (snapshots_on_copy IS NULL OR snapshots_on_copy >= 0),
    -- Um local só serve a um repositório (caminhos do Windows não
    -- diferenciam maiúsculas).
    UNIQUE (location COLLATE NOCASE)
) STRICT;

CREATE INDEX destinations_by_repository ON destinations (repository_id);
