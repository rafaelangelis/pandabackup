# ARCHITECTURE --- Arquitetura técnica

## 1. Visão

Aplicativo desktop independente para Windows 10/11. A UI é um cliente do
motor. O processamento crítico roda em Rust, preferencialmente em
processo/serviço separado para sobreviver ao fechamento da janela.

## 2. Processos

-   **Desktop UI:** Tauri 2 + React + TypeScript. Não possui acesso
    direto irrestrito ao sistema de arquivos. Fala com o motor rodando a
    CLI empacotada ao lado dela (`--json`, lista fechada de pedidos,
    progresso por `--progresso`; ADR-028), o mesmo caminho que funciona
    antes e depois da adoção pelo serviço.
-   **Engine/Worker:** serviço Windows ou processo em segundo plano com
    identidade de menor privilégio. Executa monitoramento, jobs e
    operações de armazenamento.
-   **IPC:** protocolo local autenticado, com ACLs restritas ao
    usuário/serviço. Validar todas as mensagens; não expor endpoint de
    rede desnecessário.
-   **Catalog:** SQLite protegido, com transações e migrações.
-   **Repository:** objetos imutáveis, manifests autenticados e journal
    de operações.

A escolha entre Windows Service e processo por usuário deve ser validada
na Fase 0. Serviço é apropriado para monitoramento antes do login, mas
exige instalador, ACLs e modelo de permissões mais rigorosos.

## 3. Fluxo de backup

1.  Watcher recebe evento.
2.  Evento é normalizado e persistido na fila.
3.  Scheduler agrupa trabalho por arquivo, sem descartar a necessidade
    de reconciliação.
4.  Stabilizer espera escrita cessar ou decide usar VSS.
5.  Capture cria uma leitura consistente do conteúdo disponível.
6.  Chunker divide conteúdo.
7.  Content index identifica blocos existentes.
8.  Blocos novos são comprimidos e criptografados.
9.  Object store persiste blocos.
10. Manifest é criado e autenticado.
11. Commit publica snapshot apenas após confirmação de durabilidade.
12. Catalog atualiza índice e timeline.

## 4. Contratos de módulos

-   `Monitor`: emite eventos normalizados e cursores/checkpoints.
-   `EventQueue`: persistência, deduplicação de eventos e estado de
    processamento.
-   `Capture`: entrega stream consistente ou erro explícito.
-   `Chunker`: stream de chunks com limites definidos.
-   `ContentIndex`: consulta/cria referências de objetos.
-   `Codec`: compressão/descompressão versionada.
-   `Crypto`: seal/open autenticado com contexto e versão.
-   `Repository`: put/get/verify objects e commit manifests.
-   `Catalog`: transações e consultas de metadados.
-   `Restore`: reconstrói em destino seguro e valida hash.
-   `StorageProvider`: put/get/head/delete/list com semântica
    documentada. **Implementado na Fase 9 sem `delete`** (ADR-019,
    crate `panda-storage`): `put_new` nunca sobrescreve, `put_replace`
    só para fatias de chave, `clean_temp` só os temporários próprios. O
    destino recebe uma **cópia** do repositório depois do backup
    (`panda-engine::destination`); o backup nunca grava no destino.

## 5. Concorrência e filas

-   Limitar workers por CPU, memória e I/O.
-   Separar filas de captura, compressão, criptografia e rede.
-   Backpressure quando a fila cresce.
-   Persistir estado dos jobs.
-   Cancelamento cooperativo.
-   Evitar manter arquivos inteiros na RAM; usar streaming.
-   Proteger contra duas execuções concorrentes do mesmo perfil/arquivo.
-   Priorizar captura local e permitir upload posterior.

## 6. Consistência

O catálogo pode ser reconstruído; manifests e objetos comprometidos são
a base de recuperação. Usar estados de job/snapshot e operações
idempotentes. Um commit deve ser recuperável após crash. Nunca presumir
atomicidade de rename em todos os destinos de rede/nuvem.

## 7. Segurança de processos

-   Menor privilégio.
-   ACLs em diretórios de dados e pipes IPC.
-   Sem servidor TCP aberto por padrão.
-   Validar caminhos e identidades.
-   Não aceitar comandos arbitrários da UI.
-   Não executar shell com strings fornecidas pelo usuário.
-   Assinar instalador e binários no lançamento.
-   Atualização autenticada e rollback seguro.

## 8. Observabilidade

Logs estruturados com IDs de job, snapshot e objeto; nunca incluir
conteúdo, senha, chave ou caminho sensível sem política explícita.
Métricas: bytes lidos, novos, deduplicados, comprimidos, enviados,
verificados; duração; filas; falhas; último checkpoint.

## 9. Requisitos não funcionais

-   Backup local funciona offline.
-   Recuperação de operação interrompida.
-   Memória limitada e streaming.
-   Suporte a caminhos Unicode e longos.
-   Compatibilidade de formato documentada.
-   Ações destrutivas sempre auditáveis e protegidas.
