-- 0003_snapshot_source: origem e itens não copiados de cada snapshot (Fase 3).
-- ATENÇÃO: depois de publicado, este arquivo NUNCA pode ser alterado.

-- Pasta de origem do snapshot (dado sensível; o catálogo é cifrado). Nulo
-- para snapshots de arquivos soltos e para os reconstruídos pelo
-- `catalog sync` (o repositório guarda só o nome da pasta).
ALTER TABLE snapshots ADD COLUMN source_path TEXT
    CHECK (source_path IS NULL OR length(source_path) BETWEEN 1 AND 32767);

-- Itens encontrados na origem que não foram copiados (links, arquivos em
-- uso, só na nuvem etc.); a lista com os motivos fica no manifest.
ALTER TABLE snapshots ADD COLUMN skipped_count INTEGER
    CHECK (skipped_count IS NULL OR skipped_count >= 0);
