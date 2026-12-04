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
