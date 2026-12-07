-- 0012_destination_lock: destino S3 imutável (Fase 11b, ADR-024).
-- ATENÇÃO: depois de publicado, este arquivo NUNCA pode ser alterado.
-- Um destino S3 com uma linha aqui é "imutável": o bucket tem
-- versionamento e Object Lock com retenção padrão (configurados pelo dono
-- do bucket, nunca pelo app), a trava foi provada no cadastro e cada
-- objeto enviado precisa voltar bloqueado por pelo menos min_days dias.
-- Sem linha = destino comum (como na Fase 9c).

CREATE TABLE destination_lock (
    destination_id        TEXT NOT NULL PRIMARY KEY
                          REFERENCES destinations (id) ON DELETE CASCADE,
    -- Retenção mínima exigida de cada objeto, em dias.
    min_days              INTEGER NOT NULL CHECK (min_days BETWEEN 1 AND 36500),
    -- Modo visto na prova: COMPLIANCE (ninguém apaga antes do prazo) ou
    -- GOVERNANCE (quem tiver a permissão de contornar pode apagar).
    mode                  TEXT NOT NULL CHECK (mode IN ('COMPLIANCE', 'GOVERNANCE')),
    -- A credencial do app conseguiu criar marca de exclusão na prova.
    credential_can_delete INTEGER NOT NULL CHECK (credential_can_delete IN (0, 1)),
    -- Quando a trava foi provada (UTC, RFC 3339).
    proven_at             TEXT NOT NULL CHECK (length(proven_at) BETWEEN 20 AND 40),
    -- Menor data de retenção garantida para TODOS os arquivos da cópia
    -- (última extensão ou envio). NULL = desconhecida: o próximo envio
    -- estende a trava de tudo.
    renewed_until         TEXT CHECK (renewed_until IS NULL
                                      OR length(renewed_until) BETWEEN 20 AND 40)
) STRICT;
