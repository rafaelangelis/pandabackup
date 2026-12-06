-- 0008_destination_sftp: dados de conexão dos destinos SFTP (Fase 9b).
-- ATENÇÃO: depois de publicado, este arquivo NUNCA pode ser alterado.
-- Um destino SFTP tem kind = 'sftp' em `destinations` (location =
-- 'sftp://usuario@servidor:porta/caminho', medium = 'network') e uma linha
-- aqui. NENHUM segredo fica no catálogo: a senha ou a frase da chave SSH
-- ficam num arquivo protegido pelo Windows (DPAPI) fora dele.

CREATE TABLE destination_sftp (
    destination_id        TEXT    NOT NULL PRIMARY KEY
                          REFERENCES destinations (id) ON DELETE CASCADE,
    host                  TEXT    NOT NULL CHECK (length(host) BETWEEN 1 AND 253),
    port                  INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    username              TEXT    NOT NULL CHECK (length(username) BETWEEN 1 AND 64),
    -- Caminho absoluto no servidor, sem barra no fim.
    remote_path           TEXT    NOT NULL
                          CHECK (length(remote_path) BETWEEN 2 AND 1024 AND substr(remote_path, 1, 1) = '/'),
    -- Chave do servidor confirmada pelo usuário (impressão digital SHA256,
    -- como o `ssh-keygen -lf` mostra). Diferente na conexão = recusa.
    host_key_algorithm    TEXT    NOT NULL CHECK (length(host_key_algorithm) BETWEEN 1 AND 64),
    host_key_fingerprint  TEXT    NOT NULL
                          CHECK (substr(host_key_fingerprint, 1, 7) = 'SHA256:' AND length(host_key_fingerprint) <= 128),
    host_key_confirmed_at TEXT    NOT NULL,
    -- 'key': chave SSH privada em key_path (frase, se houver, fora do
    -- catálogo); 'password': senha fora do catálogo.
    auth                  TEXT    NOT NULL CHECK (auth IN ('key', 'password')),
    key_path              TEXT    CHECK (key_path IS NULL OR length(key_path) BETWEEN 1 AND 32767),
    CHECK ((auth = 'key') = (key_path IS NOT NULL))
) STRICT;
