# Fixtures

`repo-v1-fase2/`: repositório criado pelo binário da Fase 2 (commit
`10dc075`, manifest versão 1) com `snapshot create --file` de três
arquivos:

| Arquivo | Conteúdo |
|---|---|
| `relatório.txt` | `conteúdo da Fase 2\r\n` (UTF-8, 21 bytes) |
| `vazio.bin` | vazio |
| `日本語 ✓.dat` | bytes 0..=255 repetidos 40 vezes (10 240 bytes) |

**Nunca altere estes arquivos**: eles provam que versões novas continuam
lendo, verificando e restaurando o formato v1. As pastas vazias
`journal\` e `tmp\` (que o Git não guarda) são criadas pelo teste.

`repo-v2-fase3/`: repositório criado pelo binário da Fase 3 (commit
`694e664`, manifest versão 2) com `snapshot create --dir` da mesma pasta
`Documentos` duas vezes:

| Snapshot | Conteúdo |
|---|---|
| `ba9564e7-…` (1º) | `relatório.txt` = `versão 1\r\n`; `Fotos 2024\foto.bin` = bytes 0..=255 ×4; `日本語 ✓.txt` = `japonês`; pasta vazia `vazia\`; junction `atalho` (não copiada, motivo `link`) |
| `d852b9b8-…` (2º) | `relatório.txt` = `versão 2 da Fase 3\r\n`; `日本語 ✓.txt` excluído; `novo.txt` = `novo`; o resto igual |

Prova que versões novas continuam lendo, verificando, restaurando e
indexando (linha do tempo da Fase 5) o formato v2. **Nunca altere.**
