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
  leitura, oculto e sistema. ACLs, dono, streams alternativos e hard
  links: fase própria (adiados na Fase 8, ADR-018).
- O relatório lista os itens que não estavam no backup (com o motivo) e
  qualquer metadado que não pôde ser aplicado. A auditoria registra
  `restore.completed` / `restore.failed` com contagens, sem caminhos.
- Verificação da restauração: releitura do arquivo gravado. A releitura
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
- Exclusões não eliminam versões antigas: nada é removido do repositório
  nesta fase (retenção e coleta segura: Fase 10).
