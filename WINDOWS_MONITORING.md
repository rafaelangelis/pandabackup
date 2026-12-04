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

## 5. Estabilização

-   Esperar janela configurável sem novas alterações.
-   Tentar abrir/ler com compartilhamento apropriado.
-   Detectar arquivo em uso e agendar retry.
-   Aplicar backoff com limite.
-   Evitar starvation de arquivo constantemente ativo.
-   Registrar que a versão é captura observada, não necessariamente cada
    save interno do aplicativo.

## 6. VSS

Usar VSS quando a captura de arquivo em uso exigir consistência. Definir
writers, volumes, permissões, timeout e cleanup. Não criar snapshot VSS
para cada evento. Agrupar captura quando adequado. Testar espaço de
shadow storage e falhas. VSS fornece snapshot de volume; consistência de
aplicação depende de VSS writers ou integração específica.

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

Sem monitoramento ainda (Fase 4): o backup é sob demanda
(`snapshot create --dir`). O que não é copiado vai para a lista
`skipped` do manifest, com o motivo; nada é ignorado em silêncio.

| Item | Tratamento |
|---|---|
| Symlink, junction, ponto de montagem (tag "substituta de nome") | não seguido; `link` |
| Arquivo/pasta só na nuvem (`RECALL_ON_DATA_ACCESS`, `RECALL_ON_OPEN`, `OFFLINE`) | não lido (ler baixaria pela rede); `cloudOnly` |
| Nuvem já baixada, compactação do Windows (WOF), deduplicação | lido normalmente |
| Arquivo aberto para escrita ou bloqueado por outro programa | `inUse` (VSS: Fase 8) |
| Arquivo que muda durante a leitura | conteúdo descartado; `changedDuringRead` |
| Nome inválido / repetido só em maiúsculas (pasta com diferenciação de maiúsculas) | `invalidName` / `nameCollision` |
| A pasta do próprio repositório dentro da origem | `repository` |
| Streams alternativos, ACLs, hard links | não preservados nesta fase (cada hard link vira um arquivo comum) |
| Arquivos esparsos | lidos como conteúdo completo; restaurados não esparsos |

Leitura: cada arquivo é aberto com compartilhamento só de leitura e
exclusão. Enquanto é lido, nenhum outro programa consegue abri-lo para
escrita; quem já o tinha aberto para escrita faz a abertura falhar
(`inUse`). Tamanho e data de modificação são conferidos antes e depois.
Arquivos comuns são abertos sem seguir reparse points: se um arquivo
virar link entre a listagem e a abertura, ele é recusado (`link`).
