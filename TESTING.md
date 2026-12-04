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

## 10. Cobertura atual (Fase 1)

Executar: `cargo test --workspace` e `pnpm test` em `apps/desktop`
(ou `scripts/ci-local.ps1` para tudo).

| Área | O que é testado |
|---|---|
| Catálogo | criação; reabertura sem efeito; arquivos sem texto em claro; chave errada; chave ausente nunca regenerada; SQLite em claro recusado; catálogo de versão futura recusado sem alteração; histórico de migração adulterado; migração com cópia prévia restaurável; migração que falha no meio desfeita por completo (inclusive a primeira); lista de migrações inválida; página corrompida detectada; 6 aberturas concorrentes criam um único catálogo; inspeção não cria nada |
| Chave | formato bruto do SQLCipher; `Debug` sem valor; ida e volta DPAPI; arquivo sem a chave em claro; nunca sobrescreve; arquivos truncados/adulterados/versão futura recusados; DPAPI exige a entropia do app |
| Sistema de arquivos | escrita atômica (substituir e criar-sem-sobrescrever) sem temporários restantes; nomes Unicode longos; limite de leitura; DACL restrita a usuário+SYSTEM herdada pelos filhos; junction detectada e recusada; lock entre processos |
| Configuração | ida e volta; padrões; BOM UTF-8; arquivos inválidos geram erro e **não** são modificados; versão futura; limite de tamanho; validação antes de gravar |
| Logs | campos com nome de segredo, hex/base64 longos e caminho do perfil removidos; `Sensitive<T>`; eventos reais passando pelo writer |
| CLI (ponta a ponta) | `status` não cria nada; `init`/`status`/`verify`; erro claro sem catálogo; chave errada com código e **sem** log do SQLCipher no stderr (verificado por teste de mutação); logs JSON sem chave nem nome do usuário |
| Interface | consulta repetida enquanto o catálogo abre e para depois; erro do catálogo com código; falha do IPC; verificação real e lista de problemas; troca de tema chama o comando e aplica no documento; tema bloqueado com configuração inválida |
