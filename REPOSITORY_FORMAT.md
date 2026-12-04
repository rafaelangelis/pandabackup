# REPOSITORY FORMAT --- Formato persistente

## 1. Objetivos

Formato versionado, independente do catálogo, verificável, recuperável
após crash e extensível sem quebrar repositórios existentes.

## 2. Componentes lógicos

-   Header: UUID do repositório, versão de formato, parâmetros de
    KDF/crypto e identificadores de algoritmo.
-   Key envelope: chave mestra protegida, salts e parâmetros de
    derivação.
-   Objects: blocos comprimidos e criptografados, identificados por
    HMAC.
-   Manifests: lista autenticada de caminhos/versões e sequência de
    chunks.
-   Commit records: publicação de snapshots concluídos.
-   Journal: operações pendentes e recuperação.
-   Catalog: índice local reconstruível.

## 3. Imutabilidade

Objetos e manifests publicados são imutáveis. Atualizações geram novos
objetos/manifests. Um commit referencia uma raiz de manifest e somente é
publicado quando dependências necessárias estão persistidas.

## 4. Identificador de chunk

`chunk_id = HMAC-SHA-256(index_key, domain || plaintext_chunk)`. Usar
truncamento somente após análise de risco e especificação. O ID não deve
expor hash público do conteúdo. Repositórios distintos devem ter chaves
distintas.

## 5. Pipeline de objeto

1.  Receber bytes do chunk.
2.  Calcular identificador HMAC.
3.  Consultar índice.
4.  Se existente e íntegro, reutilizar referência.
5.  Se novo, comprimir com Zstandard quando houver ganho.
6.  Criar envelope com codec/versão/tamanho.
7.  Criptografar com AEAD e nonce único.
8.  Persistir como objeto temporário.
9.  Flush/sync conforme suporte do destino.
10. Verificar leitura e autenticação quando exigido.
11. Promover para objeto imutável.
12. Referenciar no manifest.

Não comprimir dados já comprimidos se o resultado não for menor.
Registrar codec por objeto.

## 6. Manifests

Manifest deve conter: - versão de formato; - repository UUID; - snapshot
UUID; - timestamps UTC; - entradas de arquivos e diretórios; - metadados
necessários à restauração; - sequência de chunk IDs e comprimentos; -
tombstones para exclusões; - hash do conteúdo completo; - política de
preservação de atributos; - autenticação criptográfica.

Caminhos e nomes devem ser criptografados. Definir política para ACLs
NTFS, streams alternativos, hard links, junctions, symlinks, reparse
points e permissões.

## 7. Commit e recuperação

Estados: pending → committed ou failed/degraded. - Escrever objetos. -
Escrever manifest temporário. - Persistir e validar. - Publicar
manifest. - Escrever commit record. - Atualizar catálogo. Após crash,
recovery deve detectar operações incompletas, verificar dependências e
concluir ou abandonar sem publicar snapshot falso.

## 8. Destinos não POSIX

Não assumir rename atômico ou fsync equivalente em SMB, SFTP ou object
storage. Definir estratégia por provider: upload de objeto temporário,
verificação, commit marker final e leitura de confirmação.

## 9. Compatibilidade

-   Versionar formato e algoritmo.
-   Rejeitar versões desconhecidas com erro claro, sem sobrescrever.
-   Migração deve ser explícita, testada e reversível quando possível.
-   Manter ferramenta de verificação e exportação.
-   Não alterar formato silenciosamente.
