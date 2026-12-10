# WINDOWS MONITORING --- Monitoramento contínuo

## 1. Estratégia

Combinar notificações de diretório para baixa latência com USN Change
Journal para reconciliação em volumes NTFS. O monitoramento não é
garantia de captura de todo estado transitório.

## 2. APIs a avaliar

-   `ReadDirectoryChangesW` ou APIs equivalentes via crate mantido.
-   USN Change Journal (`FSCTL_QUERY_USN_JOURNAL`, leitura de
    registros).
-   File IDs e volume serial/identidade.
-   VSS para snapshots consistentes de arquivos em uso.
-   Windows Service Control Manager para worker de fundo.

Validar APIs, permissões, compatibilidade por versão Windows e suporte
do sistema de arquivos. USN Journal é específico de volumes compatíveis,
tipicamente NTFS; não presumir suporte em todos os destinos.

## 3. Watcher

-   Monitorar raiz configurada.
-   Tratar buffer overflow.
-   Persistir eventos antes de confirmar processamento.
-   Não confiar em nome isolado; correlacionar volume/file ID quando
    possível.
-   Lidar com rename old/new, movimentação entre diretórios e eventos
    duplicados.
-   Filtrar exclusões configuradas sem perder consistência.
-   Detectar raiz removida, volume substituído ou letra alterada.

## 4. USN Journal

Manter cursor/checkpoint por volume. Na inicialização e
periodicamente: 1. Consultar estado do journal. 2. Verificar se o cursor
ainda é válido. 3. Ler registros posteriores. 4. Persistir eventos. 5.
Atualizar cursor somente após persistência. Se journal foi recriado ou
os registros foram descartados, fazer enumeração completa e
reconciliação. Não alegar que o journal recupera histórico ilimitado.

**Implementado na Fase USN + R24, parte B (ADR-033): ver §12.** A
posição é por pasta monitorada (não por volume) e vale junto com o
snapshot-base; os registros não são copiados para a fila: viram a
lista de pastas a relistar do ciclo.

## 5. Estabilização

-   Esperar janela configurável sem novas alterações.
-   Tentar abrir/ler com compartilhamento apropriado.
-   Detectar arquivo em uso e agendar retry.
-   Aplicar backoff com limite.
-   Evitar starvation de arquivo constantemente ativo.
-   Registrar que a versão é captura observada, não necessariamente cada
    save interno do aplicativo.

## 6. VSS

Implementado na Fase 8 (ADR-018, `panda-fs-windows::vss`).

- **Quando:** `--vss auto` (padrão da CLI) usa a cópia de sombra no
  backup de pasta se o processo for administrador; no monitor, só na
  nova tentativa de itens em uso (nunca a cada evento). `--vss sempre`
  exige; `--vss nunca` não usa.
- **Permissão:** só com o processo elevado; sem isso nada é tentado
  (`vss.not_elevated`) e o backup segue como antes, dizendo que o VSS
  copiaria os itens em uso.
- **Volume:** o do caminho real da pasta (`GetVolumePathNameW` →
  `\\?\Volume{...}\`). Rede, FAT e removíveis sem suporte:
  `vss.unsupported_volume`.
- **Writers:** participam (`VSS_BT_COPY`, sem seleção de componentes);
  falha de writer vira aviso com o nome dele.
- **Tempo:** cada etapa assíncrona espera no máximo 10 minutos e é
  cancelada depois (os writers têm os próprios limites do Windows).
- **Limpeza:** cópia não persistente; apagada ao terminar, num erro
  (`AbortBackup` + `DeleteSnapshots`) e pelo próprio Windows se o
  processo morrer (testado matando o processo).
- **Espaço:** usa o espaço de cópias de sombra do volume (R50); sem
  espaço, `vss.no_space`.
- **Concorrência:** o Windows cria uma cópia de cada vez; outra em
  andamento → `vss.busy` (auto segue sem VSS).
- **Consistência:** de volume (tudo do mesmo instante) e, para programas
  com writer, de aplicação. Programas sem writer ficam como numa queda
  de energia naquele instante.
- **Excluídos das cópias pelo Windows** (`FilesNotToSnapshot` e listas
  dos writers): cada pasta da cópia é conferida com a pasta original; o
  que falta é lido do original (em uso: `inUse` com o detalhe "fora da
  cópia de sombra").
- **Cópia apagada no meio** (falta de espaço): conferida antes de gravar;
  `vss.lost`, nada gravado.
- **Monitor elevado:** com cópia de sombra, as pastas do catálogo são
  mostradas e precisam de "SIM" no console (R51).

## 7. Caminhos e objetos especiais

Definir política para: - NTFS alternate data streams; - ACLs e
atributos; - hard links; - symlinks e junctions; - reparse points; -
arquivos esparsos; - arquivos grandes; - nomes Unicode e caminhos
longos; - arquivos temporários. Por padrão, evitar seguir links para
fora da raiz monitorada sem consentimento explícito.

## 8. Retomada

Na inicialização: - recuperar fila persistente; - verificar volumes e
identidade; - reconciliar alterações desde cursor; - executar scan de
consistência quando necessário; - marcar lacunas históricas como
desconhecidas, nunca fingir que não ocorreram.

## 9. Política implementada no backup de pasta (Fase 3)

Vale tanto para o backup sob demanda (`snapshot create --dir`) quanto
para os ciclos do monitor (§10). O que não é copiado vai para a lista
`skipped` do manifest, com o motivo; nada é ignorado em silêncio.

| Item | Tratamento |
|---|---|
| Symlink, junction, ponto de montagem (tag "substituta de nome") | não seguido; `link` |
| Arquivo/pasta só na nuvem (`RECALL_ON_DATA_ACCESS`, `RECALL_ON_OPEN`, `OFFLINE`) | não lido (ler baixaria pela rede); `cloudOnly` |
| Nuvem já baixada, compactação do Windows (WOF), deduplicação | lido normalmente |
| Arquivo aberto para escrita ou bloqueado por outro programa | sem VSS: `inUse`; com VSS: lido da cópia de sombra (§6) |
| Arquivo que muda durante a leitura | conteúdo descartado; `changedDuringRead` |
| Nome inválido / repetido só em maiúsculas (pasta com diferenciação de maiúsculas) | `invalidName` / `nameCollision` |
| A pasta do próprio repositório dentro da origem | `repository` |
| Permissões (dono, grupo, DACL; sem SACL) | guardadas em SDDL desde o manifest v4 (ADR-032); não lidas → `metadataUnreadable` (o conteúdo é copiado) |
| Fluxos alternativos (`$DATA`) de arquivos e pastas, ex.: `Zone.Identifier` | guardados como objetos desde o v4 (até 256 por item); outros tipos, nomes recusados ou acima do limite → `metadataUnreadable` |
| Hard links (mais de um nome) | desde o v4, reconhecidos pelo File ID dentro do snapshot: o primeiro nome tem o conteúdo, os outros apontam para ele; v1–v3: cada nome vira um arquivo comum |
| Data de mudança (`ChangeTime`) | guardada desde o v4: permissão ou fluxo mudados são percebidos no incremental sem reler o conteúdo; o vigia pede também `FILE_NOTIFY_CHANGE_SECURITY` (um fluxo gravado chega como mudança do próprio arquivo) |
| Arquivos esparsos | lidos como conteúdo completo; restaurados não esparsos |

Leitura: cada arquivo é aberto com compartilhamento só de leitura e
exclusão. Enquanto é lido, nenhum outro programa consegue abri-lo para
escrita; quem já o tinha aberto para escrita faz a abertura falhar
(`inUse`). Tamanho e data de modificação são conferidos antes e depois.
Arquivos comuns são abertos sem seguir reparse points: se um arquivo
virar link entre a listagem e a abertura, ele é recusado (`link`).

## 10. Monitoramento implementado (Fase 4)

Comandos: `monitor add <repo> --dir <pasta> [--estabilidade 10s]
[--teto 5m] [--conferencia 1h]`, `monitor run` (primeiro plano, Ctrl+C
para parar em ordem), `monitor status`, `monitor remove <id>` (nenhum
backup é apagado). Agente em segundo plano, início com o Windows, bandeja
e USN Journal ficam para depois (ADR-014).

**Vigia.** `ReadDirectoryChangesW` assíncrono (overlapped) na raiz, com
subpastas, buffer de 64 KiB. Buffer estourado (`0` bytes ou
`ERROR_NOTIFY_ENUM_DIR`) = eventos perdidos: lacuna `overflow` registrada
e conferência completa agendada. Vigia que falha (raiz apagada) é
reiniciado; se a pasta sumiu, o estado vira indisponível.

**Fila persistente.** Cada aviso vira uma linha em `monitor_events`
(catálogo cifrado) antes de qualquer processamento, agrupada por caminho
(o mesmo arquivo alterado mil vezes ocupa uma linha). Teto padrão de
100 000 linhas: o que não cabe gera a lacuna `queue_full` e a
conferência completa cobre a pasta. Avisos do próprio repositório,
quando ele fica dentro da pasta monitorada, são descartados (senão cada
backup dispararia outro).

**Ciclo.** O backup roda quando a pasta fica `--estabilidade` sem
avisos novos, ou depois de `--teto` mesmo que continue mudando, e a cada
`--conferencia` (conferência completa). Cada ciclo percorre a pasta
inteira (desde a parte B, só o que o USN Journal apontou; §12) e
compara com o último snapshot: arquivo com tamanho e datas
iguais **e** sem aviso do vigia é reaproveitado (objetos conferidos que
existem no repositório); os demais são lidos de novo. Se nada mudou, nada
é gravado. A fila só é limpa até a "marca d'água" lida no início do
ciclo, depois do commit; avisos que chegam durante o ciclo ficam para o
próximo.

**Arquivo em uso no ciclo.** Se já havia versão no snapshot anterior, ela
é mantida no novo (o item aparece em `skipped` com "versão anterior
mantida" e a restauração avisa), e uma nova tentativa é agendada
(30 s, dobrando até 15 min). Sem versão anterior, o item fica como não
copiado, igual à Fase 3. Uma subpasta que não pode ser listada mantém a
subárvore do snapshot anterior.

**Pasta indisponível ou trocada.** A identidade da pasta (número de
série do volume + File ID) é gravada no cadastro e conferida antes e
depois de cada ciclo e a cada 30 s. Pasta que sumiu (disco removido,
letra desmapeada, pasta renomeada) → estado `unavailable`, lacuna aberta,
**nada é gravado** (sumiço nunca vira exclusão). Outra pasta no mesmo
caminho (outro pendrive na mesma letra, pasta recriada) →
`volume_mismatch`, nada gravado. Quando a pasta original volta, a lacuna
é fechada e uma conferência completa roda.

**Retomada.** O monitor grava "vivo" a cada 30 s. Ao iniciar, registra
a lacuna desde o último "vivo": `stopped` se a parada foi ordenada,
`interrupted` se foi queda; e faz uma conferência completa, que pega o
que mudou com ele desligado.

**Limites (documentados, não escondidos).**
- Não há promessa de guardar cada gravação intermediária: guarda-se o
  estado depois que a pasta para de mudar.
- Alteração que mantém tamanho **e** datas iguais só é percebida se o
  vigia estava rodando quando ela aconteceu (desde a parte B, também se
  o USN Journal a registrou: §12) (com o monitor desligado,
  a conferência compara tamanho e datas; a releitura completa de tudo é
  cara demais para cada ciclo).
- O vigia pode informar nomes curtos 8.3 em alguns casos; o aviso então
  não casa com o caminho longo e vale a comparação de tamanho/datas.
- Renomear/mover é tratado por caminho (sai de um lugar, aparece no
  outro); acompanhar o mesmo arquivo pelo File ID é da Fase 5.
- Cada ciclo com mudança grava um snapshot completo (manifest de todos
  os arquivos, objetos reaproveitados); a limpeza por retenção é da
  Fase 10.
- Pasta indisponível e reconexão são percebidas em até 30 s.

## 11. Pausa, alertas e vigia do repositório (Fase 11)

Regras e limites da detecção: SECURITY §8.0 e ADR-023.

**Medição no ciclo.** Todo ciclo com snapshot-base (incremental) mede os
sinais de atividade suspeita nos arquivos relidos, com amostras tiradas
durante a própria leitura (sem E/S extra; custo medido em TESTING,
Fase 11). Sensibilidade e exceções por pasta: `seguranca config <pasta>
[--sensibilidade baixa|media|alta] [--excluir-extensao EXT]
[--excluir-subpasta SUB] [--remover-extensao EXT] [--remover-subpasta
SUB]` (a pasta pode ser o identificador ou o caminho).

**Alerta.** Acima dos limites: o snapshot do ciclo fica gravado; numa
transação só o alerta, as evidências, a pausa da pasta e o fechamento
do ciclo (fila até a marca d'água) são gravados; o console mostra
`*** ATIVIDADE SUSPEITA …` e `… está PAUSADA por um alerta`.

**Pausa.** `monitor pausar <pasta>` (manual) ou alerta. O monitor relê
as pausas a cada 5 s e no início de cada ciclo (a CLI pausa e retoma em
outro processo). Pausada, a pasta **continua vigiada**: os avisos vão
para a fila, nada vira snapshot. A pausa não é lacuna (nada deixa de
ser visto). `monitor retomar <pasta>`: pausa manual retoma direto;
pausa por alerta exige o alerta resolvido e abre o repositório (senha).
Na retomada a fila acumulada entra no próximo backup. `monitor status`
mostra `PAUSADA (manual)` ou `PAUSADA por alerta`.

**Vigia do repositório.** Um vigia por repositório usado pelas pastas
monitoradas, na pasta do repositório. Considera só alteração, sumiço ou
renomeação em `objects\`, `manifests\` e `commits\` (arquivos que não
mudam depois de gravados); criação é ignorada (todo backup cria). Depois
de 2 s sem avisos novos: abre o repositório (a sincronização acusa
snapshot que passou a ter problema), confere cada objeto tocado
(`check_object_file`) e registra/junta evidências num alerta de
repositório. Repositório ocupado (backup, coleta, CLI) = nova tentativa;
estouro do buffer = abrir e sincronizar. A coleta legítima não gera
alarme: o que ela apaga já não é usado (teste
`a_legitimate_collection_does_not_raise_the_alarm`).


## 12. USN Journal (Fase USN + R24, parte B, ADR-033)

**Leitura.** Sem administrador: `FSCTL_QUERY_USN_JOURNAL` e
`FSCTL_READ_UNPRIVILEGED_USN_JOURNAL` (Windows 10 1709+) num handle da
pasta monitorada, aberto só para ler atributos. Os registros vêm sem
nomes (ID do item, ID da pasta-mãe, motivo, atributos). O PANDA nunca
cria, altera nem apaga o journal.

**Antes de cada ciclo** o monitor consulta o journal e lê os registros
desde a posição gravada no catálogo (`monitor_journal`, migração 0014)
até o "agora". Com os IDs do snapshot anterior (manifest v3+):

- pasta-mãe de cada registro que é pasta do snapshot → relistada;
- item do snapshot que aparece num registro → relido do disco, mesmo
  com tamanho e datas iguais;
- pasta criada ou trazida depois do snapshot → ligada à árvore pelos
  próprios registros (relistada a pasta da árvore onde ela está);
- o que não leva à árvore é de fora da pasta e é ignorado;
- pastas com itens não copiados no snapshot anterior → sempre
  relistadas (nova tentativa);
- avisos do vigia → o item é relido e a pasta dele relistada.

O resto da árvore vem do snapshot anterior sem tocar na pasta (só a
conferência de que os objetos existem no repositório). A posição nova
(lida antes de percorrer a pasta) é gravada na transação que fecha o
ciclo, junto com o snapshot-base que fica valendo.

**Pasta inteira** (como antes desta fase), com o motivo em `monitor
status` e no aviso do ciclo:

| Situação | Motivo (`last_reason`) |
|---|---|
| primeira vez, ou o snapshot-base mudou (coleta, alerta, queda entre o commit e o fechamento) | `no_cursor` |
| disco sem journal (FAT, exFAT, rede) ou journal desligado | `not_supported`, `journal_not_active`, `journal_being_deleted` |
| journal recriado (outro ID, posição à frente) | `journal_replaced` |
| o Windows já descartou registros desde a posição | `records_lost` |
| mais de 2 000 000 registros num ciclo | `too_many_records` |
| snapshot anterior sem IDs de pasta (manifest v1/v2) | `base_without_ids` |
| leitura pela cópia de sombra (VSS) | `shadow_copy` |
| a pasta voltou depois de indisponível; primeiro ciclo em disco removível | `reconnected` |
| conferência periódica (`--conferencia`, padrão 1 h) | `periodic` |
| erro ao ler o journal | `read_failed` |

Na conferência completa com o journal legível, os itens que ele viu
mudar também são relidos.

**Limites.**
- Mudanças feitas fora deste Windows (o disco usado em outro sistema
  que não grava no journal) só aparecem na conferência completa
  seguinte (periódica, pasta que volta, disco removível); R118.
- O primeiro ciclo ao iniciar usa o journal; a periódica vem um
  intervalo depois.
- Cada pasta monitorada lê o journal do disco dela a partir da própria
  posição (pastas no mesmo disco leem os mesmos registros; custo medido
  abaixo).
- O journal corta a listagem das pastas, não o resto do ciclo: conferir
  no repositório os objetos de cada item reaproveitado e gravar o
  snapshot novo continuam proporcionais ao tamanho da pasta.
- Um primeiro backup grande no mesmo disco pode girar sozinho um
  journal de 32 MB; o ciclo seguinte acha `records_lost` e confere tudo
  uma vez (medido abaixo).

**Medições** (release, esta máquina de desenvolvimento, Windows 10,
origem e repositório na mesma pasta temporária do C:; journal de 32 MB;
arquivos pequenos, 50 por pasta; 3 repetições alternadas, "monitor
parado" entre o snapshot-base e o ciclo; teste descartável, não
versionado):

| Pasta | Mudados | Completa | Journal: leitura + ciclo | Pastas listadas (completa → journal) |
|---|---|---|---|---|
| 5 000 arquivos | 10 | 690–783 ms | 5 ms + 382–390 ms | 106 → 10 |
| 50 000 arquivos | 10 | 8,1–8,3 s | 57–67 ms + 4,8–4,9 s | 1 051 → 10 |
| 50 000 arquivos | 1 000 em 1 000 pastas | 8,8–16,0 s | 61–65 ms + 8,8–9,3 s | 1 051 → 1 000 |

- Ganho de ~40–45 % no ciclo com poucas mudanças; nenhum quando as
  mudanças estão espalhadas por quase todas as pastas.
- Na primeira tentativa a posição foi gravada **antes** do primeiro
  backup de 50 000 arquivos (criação + backup no mesmo disco, ~9 min):
  o journal do C: girou e o ciclo seguinte recuou para a conferência
  completa por `records_lost`, como projetado (R120).
- Ritmo do journal com a máquina parada (2 min, `fsutil usn
  queryjournal`): C: ~0,06 MB/min, D: ~0 MB/min; 32 MB cobrem horas
  nesse ritmo, minutos durante escrita pesada no mesmo disco.
