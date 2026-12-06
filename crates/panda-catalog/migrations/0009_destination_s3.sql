-- 0009_destination_s3: dados de conexão dos destinos S3 (Fase 9c).
-- ATENÇÃO: depois de publicado, este arquivo NUNCA pode ser alterado.
-- Um destino S3 tem kind = 's3' em `destinations` (location =
-- 'https://servidor[:porta]/bucket[/pasta]', medium = 'network') e uma
-- linha aqui. NENHUM segredo fica no catálogo: o segredo da chave de
-- acesso fica num arquivo protegido pelo Windows (DPAPI) fora dele.

CREATE TABLE destination_s3 (
    destination_id TEXT NOT NULL PRIMARY KEY
                   REFERENCES destinations (id) ON DELETE CASCADE,
    -- 'https://servidor[:porta]' (http só para 127.0.0.1/localhost, testes).
    endpoint       TEXT NOT NULL
                   CHECK (length(endpoint) BETWEEN 8 AND 300
                          AND (substr(endpoint, 1, 8) = 'https://' OR substr(endpoint, 1, 7) = 'http://')),
    bucket         TEXT NOT NULL CHECK (length(bucket) BETWEEN 3 AND 63),
    -- Pasta dentro do bucket, sem barra no início nem no fim ('' = raiz).
    prefix         TEXT NOT NULL
                   CHECK (length(prefix) <= 1024 AND substr(prefix, 1, 1) <> '/'
                          AND (prefix = '' OR substr(prefix, -1, 1) <> '/')),
    region         TEXT NOT NULL CHECK (length(region) BETWEEN 1 AND 64),
    addressing     TEXT NOT NULL CHECK (addressing IN ('path', 'virtual-host')),
    -- Identificador da chave de acesso (não é segredo; o segredo fica fora).
    access_key_id  TEXT NOT NULL CHECK (length(access_key_id) BETWEEN 1 AND 256)
) STRICT;
