# TESTING --- Plano de testes

## 1. Pirâmide

-   Unitários para chunking, crypto wrappers, codecs, regras de retenção
    e parsers.
-   Integração para catálogo, repository, fila e providers.
-   End-to-end para backup/restore.
-   Stress e fault injection.
-   Fuzzing para manifests, headers e entradas não confiáveis.

## 2. Testes de conteúdo

Arquivos vazios, pequenos, grandes, esparsos, binários, texto, Unicode,
nomes longos, alternate streams conforme escopo, arquivos alterados
durante leitura e arquivos bloqueados.

## 3. Testes de eventos

Criação, modificação, rename, move, delete, bursts, buffer overflow,
journal recriado, volume removido, reinicialização e fila cheia. Validar
reconciliação e sinalização de lacunas.

## 4. Testes de integridade

-   Alterar bit de objeto.
-   Truncar objeto.
-   Remover objeto.
-   Alterar manifest.
-   Corrupção do catálogo.
-   Colisão simulada no índice.
-   Referência circular/inválida.
-   Falha durante commit.
-   Falha durante GC.

## 5. Testes criptográficos

-   Senha errada.
-   Recovery key errada.
-   Ciphertext alterado.
-   Nonce duplicado detectado pelo desenho/teste.
-   Re-envelopamento de chave.
-   Rotação e compatibilidade.
-   Segredos ausentes dos logs. Usar vetores de teste das bibliotecas e
    nunca criar algoritmos próprios.

## 6. Testes de restauração

Para cada snapshot de teste: 1. gerar conjunto original; 2. fazer
backup; 3. alterar/excluir arquivos; 4. restaurar em pasta limpa; 5.
comparar hashes e metadados suportados; 6. verificar arquivos não
restaurados e erros.

## 7. Fault injection

Interromper processo em cada etapa: gravação de chunk, flush, manifest
temporário, commit, update do catálogo, upload e GC. Reiniciar e
verificar recuperação.

## 8. Desempenho

Medir CPU, RAM, IOPS, latência de captura, throughput, tamanho do
índice, tempo de restore e economia real em corpora variados. Não
otimizar sem baseline.

## 9. Critérios de release

-   Testes críticos aprovados.
-   Restore drill aprovado.
-   Nenhum bug conhecido de perda/corrupção de dados.
-   Dependências auditadas.
-   Logs sem segredos.
-   Formato e migrações documentados.
-   Instalador/atualizador verificados.
