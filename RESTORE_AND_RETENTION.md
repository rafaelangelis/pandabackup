# RESTORE AND RETENTION --- Restauração e retenção

## 1. Restauração

Suportar: - arquivo individual; - versão anterior; - pasta; - snapshot
completo; - arquivos excluídos; - restauração para caminho
alternativo; - restauração em lote.

## 2. Fluxo seguro

1.  Selecionar snapshot/versão.
2.  Verificar disponibilidade de manifests e chunks.
3.  Validar autenticação e integridade.
4.  Reconstruir em arquivo temporário no destino.
5.  Verificar hash do conteúdo reconstruído.
6.  Aplicar metadados suportados.
7.  Publicar no destino por operação segura.
8.  Registrar auditoria.

Nunca sobrescrever silenciosamente. Oferecer: manter ambos, renomear,
substituir com confirmação ou cancelar. Restaurar para local alternativo
deve ser opção fácil.

## 3. Verificação

Distinguir: - verificação de catálogo; - verificação de manifest; -
verificação de objeto; - teste de descriptografia; - restauração
completa de amostra; - restore drill integral.

Um objeto existente não significa que o backup é restaurável. Executar
restore drills periódicos.

## 4. Retenção

Permitir regras por perfil, caminho e tipo de snapshot. Exemplo inicial
configurável: - todas as versões nas últimas 24 horas; - diárias por 7
dias; - uma por dia por 30 dias; - semanais por 12 meses; - mensais por
prazo definido.

Não impor política fixa sem consentimento. Permitir retenção
legal/manual e snapshots protegidos.

## 5. Garbage collection

-   Calcular referências a partir de todos os manifests comprometidos e
    snapshots protegidos.
-   Marcar candidatos como órfãos.
-   Aguardar período de segurança.
-   Recalcular referências antes de excluir.
-   Não executar GC se catálogo/manifests estiverem inconsistentes.
-   Fazer GC por lotes e registrar auditoria.
-   Para múltiplos destinos, coletar separadamente e considerar
    replicação pendente.

## 6. Timeline

Ordenar por timestamp UTC, exibindo hora local. Diferenciar evento
detectado, captura iniciada, versão comprometida e upload remoto
concluído. Não mostrar um evento como versão restaurável antes do
commit.

## 7. Implementação atual (Fase 3)

- `pandabackup-cli restore <repo> <snapshot> --to <pasta-nova> [--path <item>]`:
  snapshot completo ou um arquivo/pasta dele, sempre em pasta **nova**.
  Fluxo e garantias: REPOSITORY_FORMAT.md §10.9.
- "Nunca sobrescrever silenciosamente": nesta fase só existe a opção
  "restaurar em local alternativo"; restaurar por cima do original
  (manter ambos / renomear / substituir com confirmação) fica para a
  interface (Fase 12).
- Metadados aplicados: datas de criação/modificação e atributos somente
  leitura, oculto e sistema. Desde o manifest v4 (ADR-032): fluxos
  alternativos e hard links **sempre** (fluxo conferido pelo BLAKE3 como
  o conteúdo; hard link só quando o outro nome é restaurado junto, senão
  arquivo comum) e permissões **só a pedido** (`--permissoes` / caixa
  "Restaurar também as permissões"): só as explícitas, das pastas mais
  rasas para as mais fundas, como o usuário; o dono só se o Windows
  deixar (R115). Restaurar uma versão de arquivo pela linha do tempo não
  aplica permissões.
- O relatório lista os itens que não estavam no backup (com o motivo),
  os restaurados sem permissões ou fluxos que não puderam ser lidos
  naquele backup (`metadataMissing`), quantos fluxos e hard links
  voltaram, as permissões aplicadas (e em quantos o dono ficou o de quem
  restaurou), se o backup tinha permissões não aplicadas, e qualquer
  metadado que não pôde ser aplicado. A auditoria registra
  `restore.completed` / `restore.failed` com contagens, sem caminhos.
- Verificação da restauração: releitura do arquivo gravado, depois do
  flush, pelo mesmo handle (Fase 13e, ADR-038: reabrir um arquivo
  recém-gravado faz o antivírus examiná-lo antes, R124). A releitura
  pode vir do cache do Windows (não prova que o setor físico está bom);
  um restore drill completo com mídia separada é da Fase 11/13.

## 8. Versões por arquivo e linha do tempo (Fase 5)

- **Versão** = um snapshot em que o arquivo foi criado, teve o conteúdo
  alterado, só datas/atributos alterados, ou foi renomeado/movido.
  Versões são numeradas (v1, v2, …) por arquivo. Exclusão, "saiu para
  outro caminho", "não copiado neste backup" e "copiado de novo, sem
  mudança" aparecem na história, mas **não** são versões (não há conteúdo
  novo nelas).
- `history versions <repo> <arquivo>`: todas as versões, inclusive de
  arquivo já excluído e com os nomes antigos (renomeações seguidas pelo
  File ID, até 64 passos para trás).
- `history timeline <repo> <pasta> [--desde AAAA-MM-DD] [--ate AAAA-MM-DD]`:
  mudanças dentro da pasta em ordem de tempo (UTC no catálogo, hora local
  na tela), agrupadas por backup. Mostra **separado**: alterações que o
  monitor percebeu e ainda não copiou ("não são versões; não podem ser
  restauradas") e as lacunas do monitor. Nada que não foi comprometido
  aparece como versão (§6).
- `history deleted <repo> [<pasta>]`: arquivos que não existem no backup
  mais recente da origem, com a data da exclusão e a última versão
  guardada. Renomeado/movido **não** é excluído; "não copiado" (em uso,
  sem acesso) também não.
- `history compare <repo> <arquivo> <vA> <vB>`: caminho, tamanho,
  conteúdo (igual/diferente pelo BLAKE3), datas e atributos. Diferença
  linha a linha fica para a interface.
- `restore <repo> --file <arquivo> --versao <N> --to <pasta-nova>`:
  restaura só aquela versão, com o nome que o arquivo tinha nela, numa
  pasta **nova** (mesmo fluxo verificado de REPOSITORY_FORMAT §10.9). O
  original nunca é tocado (teste confere conteúdo, data, atributos e File
  ID). Versão de snapshot `degraded` aparece como "NÃO restaurável" e é
  recusada antes de criar qualquer coisa.
- Exclusões não eliminam versões antigas: só a retenção (§9) remove
  snapshots, e sempre com marca, prazo e pedido de coleta.

## 9. Retenção e coleta de lixo (Fase 10, ADR-022)

Fluxo: **regras → prévia → marca → período de segurança → coleta**.
Nada sai do repositório sem passar por todas as etapas, e até a coleta o
snapshot marcado continua íntegro e restaurável.

- **Regras** (`repo retencao definir`), por repositório, aplicadas a
  **cada pasta de origem** separadamente: manter os N últimos
  (`--manter-ultimos`), o mais recente de cada um dos N últimos dias,
  semanas (segunda a domingo, ISO), meses e anos com backup
  (`--manter-diarios/semanais/mensais/anuais`) e tudo dos últimos N dias
  (`--manter-dias`). Um snapshot fica se **qualquer** regra o mantém.
  Os dias são os do fuso atual do Windows, com as regras de horário de
  verão do ano de cada data (fuso dinâmico do Windows).
- **Sempre ficam**, qualquer que seja a regra: o snapshot mais recente
  de cada pasta; o mais recente **íntegro**, quando o mais recente está
  danificado (a última cópia boa); snapshots `degraded` (a decisão é do
  usuário, depois de ver o problema); snapshots com data ilegível; e com
  data mais de 10 minutos no futuro (relógio errado quando foram feitos:
  ficam e não entram na contagem, para não tomarem o lugar dos backups
  de verdade).
- **Prévia** (`repo retencao previa`): cada snapshot com o motivo de
  ficar (ou "SAI"), os já marcados e o efeito: quantos snapshots saem e
  ficam, quantos objetos e manifests seriam apagados e quanto espaço
  liberam — o mesmo cálculo da coleta (teste: bytes previstos = bytes
  apagados). Nada é marcado.
- **Marca** (`repo retencao aplicar` ou `repo esquecer <snapshot>`): só
  no catálogo (`snapshot_removals`, DATABASE §8.14), com prazo = agora +
  período de segurança (`--periodo-seguranca`, padrão 7 dias, mínimo 1,
  sem atalho). Marcar de novo não muda o prazo. `repo esquecer` recusa o
  mais recente da pasta (`retention.newest_of_folder`) sem
  `--incluir-mais-recente` e sempre recusa o último íntegro
  (`retention.last_intact_of_folder`). `repo esquecer <snapshot>
  --desfazer` tira a marca até a coleta: abre o repositório (com o lock,
  nenhuma coleta roda junto) e recusa se o snapshot já não existe nele
  (`retention.already_removed`).
- **Coleta** (`repo gc`; `--simular` mostra sem apagar): sob o lock do
  repositório, remove os marcados com prazo vencido e tudo o que nenhum
  snapshot restante usa (inclusive sobras de backups interrompidos).
  As proteções são **reavaliadas** na hora: marca vencida de um snapshot
  que hoje é o último íntegro da pasta (ou, marcada pelas regras, o mais
  recente) fica retida, com aviso, até deixar de ser protegido. A coleta
  não roda se o repositório também existe no local registrado antes
  desta abertura (uma das pastas é cópia; `retention.repository_in_two_places`).
  Protocolo e garantias: REPOSITORY_FORMAT §14. Depois, o catálogo tira
  os snapshots removidos (com registro em `snapshot_removals` e na
  auditoria) e refaz a história de versões e o índice de pedaços.
- **Cópias** (destinos) **não são podadas**: o que a retenção removeu
  aqui continua na cópia e restaurável de lá; `destino enviar` e
  `destino verificar` avisam quantos são (R70).
- Automação (aplicar e coletar sozinho) fica para a fase do agente; a
  interface, para a Fase 12. Nesta fase tudo é pedido pela CLI.
- Auditoria: `retention.policy_set`, `retention.marked`, `retention.held`,
  `retention.forgotten`, `retention.unforgotten`, `repository.gc`
  (contagens, sem caminhos), `repository.gc_simulated`,
  `repository.gc_finished_on_open`.

## 10. Retenção automática pelo serviço (Fase Agente B1, ADR-026)

- Só com o serviço (`agente adotar`). Nasce **desligada**; um
  administrador liga com `agenda definir <repo> retencao --a-cada 1d`
  (precisa de regras: `repo retencao definir`).
- A primeira rodada automática depois de ligar é **só prévia**: mostra o
  que seria marcado e o que a coleta removeria (auditoria
  `repository.gc_simulated`, aviso na bandeja). As seguintes aplicam as
  regras e coletam (respeitando o período de segurança das marcas).
- Repositório congelado (manual ou pelo alarme): espera, sem contar como
  falha. Na bateria, espera até 24 h pela tomada.
- `agenda executar-agora <repo> retencao` roda na hora (administrador);
  `agenda desligar <repo> retencao` desliga.
- Verificação do repositório também pode rodar sozinha (semanal por
  padrão), seguida de `catalog sync`.
