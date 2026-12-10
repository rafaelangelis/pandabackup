# Migração e rollback de versão (Fase 13c)

Procedimento para atualizar o PANDA BACKUP e, se preciso, voltar a uma
versão anterior. Complementa DATABASE.md §8.4 (catálogo) e
REPOSITORY_FORMAT.md §9, §11.7 e §11.9 (repositório). Instalador:
ADR-035.

## 1. O que muda numa atualização

| Parte | O que acontece | Onde fica a volta |
|---|---|---|
| Programa (app, CLI, bandeja) | O instalador novo troca os arquivos em `%ProgramFiles%\PANDA BACKUP`. | Instalador da versão anterior (§3). |
| Serviço | `agente atualizar`: para, troca a CLI e a bandeja em `%ProgramFiles%\PandaBackup`, inicia; se não subir, devolve a versão anterior sozinho. | Automático (troca com volta). |
| Catálogo do usuário (`%LOCALAPPDATA%\PandaBackup\catalog`) | Migrado na primeira abertura pela versão nova, **só se** o esquema mudou; antes, uma cópia cifrada e verificada vai para `backups\catalog-vN-pre-vM-<data>-<id>.db` (nunca apagada sozinha). | A cópia (§3, passo 4). |
| Catálogo do serviço (`%ProgramData%\PandaBackup`) | O mesmo, quando o serviço abre o catálogo dele. | A cópia na pasta `backups` dele (administrador). |
| Repositórios | **Nada muda na atualização.** O formato só é escolhido ao criar; versões novas continuam lendo os formatos antigos. Snapshots novos podem usar um manifest mais novo (ex.: v4 da Fase "USN + R24"). | Não precisa. |
| Configurações e chaves lembradas | Nada muda. | Não precisa. |

Antes de atualizar (recomendado, não obrigatório): `pandabackup-cli
repo verify <repositório>` em cada repositório e anotar a versão atual
(`pandabackup-cli --version`).

## 2. Atualizar

1. Feche o aplicativo.
2. Rode o instalador da versão nova (como administrador; o Windows pede).
3. Abra o aplicativo: se o catálogo precisar de migração, ela roda nessa
   hora, com a cópia prévia.

Versão anterior por cima de uma mais nova é **recusada** pelo instalador
(e pelo `agente atualizar`): o catálogo pode já ter sido migrado. Para
voltar, use o §3.

## 3. Voltar para a versão anterior (rollback)

Nada é apagado em nenhum passo.

1. Se os backups estão entregues ao serviço: Configurações > Serviço >
   Devolver ao meu usuário (ou `pandabackup-cli agente devolver`, como
   administrador).
2. Desinstale o PANDA BACKUP (Configurações do Windows > Aplicativos).
   Catálogo, chaves, configurações e repositórios ficam.
3. **Se a versão nova não migrou o catálogo** (nenhum arquivo novo
   `catalog-v…-pre-v….db` em `%LOCALAPPDATA%\PandaBackup\catalog\backups`
   desde a atualização): pule para o passo 5.
4. **Se migrou:** em `%LOCALAPPDATA%\PandaBackup\catalog`, renomeie
   `catalog.db` (e `catalog.db-wal`/`catalog.db-shm`, se existirem)
   acrescentando `.vM` ao nome, e copie `backups\catalog-vN-pre-vM-….db`
   para `catalog.db`.
5. Instale a versão anterior e rode `pandabackup-cli catalog verify`.
6. Traga para o catálogo os snapshots feitos depois da migração:
   `pandabackup-cli catalog sync <repositório>` em cada repositório.
   Snapshots gravados pela versão nova com um manifest que a anterior não
   lê são recusados com erro claro (`repo.unsupported_format`) e
   continuam no repositório para quando a versão nova voltar; os demais
   restauram normalmente.
7. Se quiser o serviço de novo: Configurações > Serviço > Instalar e
   entregar os backups.

## 4. O que é testado

- **CI, job "Instalador"** (`scripts/instalador/teste-instalacao.ps1`):
  atualização por cima com o serviço e os backups entregues; versão
  anterior por cima recusada; desinstalar e instalar a **versão
  anterior** com os mesmos dados (sem mudança de esquema: passos 1, 2, 5
  e 6), com `catalog verify` e restauração conferida.
- **Catálogo** (`panda-catalog`): cada migração com cópia prévia
  verificada; versão de esquema mais nova recusada
  (`catalog.newer_than_app`); fixtures de catálogos antigos.
- **Repositório**: fixtures de cada fase lidas pela versão atual
  (REPOSITORY_FORMAT.md §11.7); rollback de binários antigos diante de
  repositórios novos conferido à mão em 2026-12-04 (§11.9).
- O passo 4 (cópia prévia de volta) não roda na CI: até a 1.0 não há
  instalador publicado de uma versão com esquema anterior para instalar
  por cima. Fica no roteiro manual da versão candidata
  (`docs/ROTEIRO_TESTE_MANUAL.md`).
