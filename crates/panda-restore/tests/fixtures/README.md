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

`repo-v3-fase12/`: repositório **cifrado** (formato 3, senha
`senha-fixture-fase12`, KDF mínimo de teste) criado pelo binário da Fase
12c2 (commit `bfaff1e`, manifest versão 3) com `snapshot create --dir` de
uma pasta `Documentos` que tinha, de propósito, o que o manifest v3 **não**
guarda (R24):

| Item | Na origem | No snapshot v3 |
|---|---|---|
| `relatório.txt` | `versão da Fase 12\r\n` + fluxo `Zone.Identifier` (`[ZoneTransfer]\r\nZoneId=3\r\n`) | só o conteúdo |
| `original.txt` e `link.txt` | o mesmo arquivo (hard link), `mesmo arquivo` | dois arquivos comuns (um objeto) |
| `privado.txt` | `só para mim` + permissão explícita de leitura para Usuários | só o conteúdo |
| `Sub\nota.txt` | `nota` | conteúdo |

Snapshot `fbda6eb3-7cb8-46bd-a916-4fa6d7acecef`. Prova que versões novas
(manifest v4) continuam verificando e restaurando o v3 (só conteúdo, datas e
atributos, mesmo pedindo as permissões). **Nunca altere.**

`repo-v4-fase14c/`: repositório **cifrado com pacotes** (formato 4, senha
`senha-fixture-fase14c`, KDF mínimo de teste) criado pelo binário da Fase
14c (branch `fase-14c-wip`, sobre `c65baf3`; manifest versão 4) com
`snapshot create --dir` de uma pasta `Documentos` duas vezes. Dois pacotes
(um por snapshot) e dois arquivos de índice; `objects\` vazia (criada pelo
teste).

| Snapshot | Conteúdo |
|---|---|
| `aec18d94-…` (1º) | `relatório.txt` = `versão 1 da Fase 14c\r\n` com fluxo `Zone.Identifier` (`[ZoneTransfer]\r\nZoneId=3\r\n`); `日本語 ✓.txt` = `japonês`; `dados.bin` = 300 000 bytes pseudoaleatórios (BLAKE3 `407d4ca3…11d6`); `Sub\nota.txt` = `nota`; `Sub\p00.txt`…`p29.txt` = `pequeno N ` repetido N+1 vezes |
| `e4479014-…` (2º) | `relatório.txt` = `versão 2 da Fase 14c, maior\r\n` (arquivo substituído: sem o fluxo); `日本語 ✓.txt` excluído; `novo.txt` = `novo`; o resto igual |

Prova que versões novas continuam lendo pacotes, índice, verificação
completa (inclusive a auditoria de nonces) e restauração do formato 4.
**Nunca altere.**


`repo-v5-r140/`: repositório **formato 5** (R140, ADR-044: tabela GEAR da
chave e objetos com preenchimento Padmé; senha `senha-fixture-r140`, KDF
mínimo de teste) criado pelo binário do R140 (branch `r140-formato-5`) com
`snapshot create --dir` da mesma pasta `Documentos` do `repo-v4-fase14c`,
restaurada de lá nas duas versões (1º snapshot
`52334754-c93b-4144-8591-75aab1d60a39` = conteúdo do `aec18d94-…`; 2º
`8edfb734-1535-4828-b2a4-646490d386a7` = conteúdo do `e4479014-…`). Dois
pacotes e dois arquivos de índice; `objects\`, `journal\` e `tmp\` vazias
(criadas pelo teste). Prova que versões novas continuam lendo o formato 5.
**Nunca altere.**
