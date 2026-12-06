# ROADMAP --- Plano de desenvolvimento

## Método

Desenvolvimento incremental com aprovação humana entre fases. As
estimativas são indicativas e não representam garantia de prazo. Não
avançar automaticamente.

## Fase 0 --- Descoberta e decisões

**Entregas:** inventário do ambiente, versão do Windows, arquitetura
x64, toolchain, prova de build Tauri/Rust, decisão de serviço Windows,
ADRs de dependências e riscos. **Aceite:** build reproduzível e decisões
documentadas. **Não fazer:** implementar backup real.

## Fase 1 --- Fundação

**Entregas:** workspace Cargo, frontend Tauri/React/TypeScript, logging
com redaction, configuração, migrações SQLite, CI e testes. **Aceite:**
aplicação abre; banco cria/migra; testes passam; nenhuma operação
destrutiva.

## Fase 2 --- Repositório local mínimo

**Entregas:** formato versionado, criação de repositório, escrita de
objeto temporário, manifest mínimo, commit transacional, verificação e
catálogo. **Aceite:** falhas injetadas não deixam snapshot falso como
concluído; ferramenta consegue verificar e listar snapshot.
**Observação:** ainda sem deduplicação global e sem nuvem.

## Fase 3 --- Backup inicial e restauração vertical

**Entregas:** selecionar pasta, enumerar arquivos, capturar conteúdo,
registrar snapshot, restaurar em diretório alternativo, verificar hash.
**Aceite:** teste round-trip em arquivos pequenos, grandes, vazios,
Unicode e nomes longos; conteúdo restaurado idêntico.

## Fase 4 --- Monitoramento contínuo Windows

**Entregas:** watcher, fila persistente, debounce configurável,
reconciliação, tratamento de overflow, retomada após reinício, suporte
inicial a NTFS. **Aceite:** criar/alterar/renomear/mover/excluir;
desconectar e reconectar; demonstrar que eventos perdidos são
reconciliados ou sinalizados. **Limite:** não prometer cada estado
intermediário de gravações rápidas.

## Fase 5 --- Versionamento e timeline

**Entregas:** versões por arquivo, snapshots, exclusões tombstone,
timeline por arquivo/pasta, comparação de metadados. **Aceite:**
recuperar versão selecionada sem alterar original; exclusões não
eliminam versões antigas.

## Fase 6 --- Chunking e deduplicação

**Entregas:** CDC, identificadores HMAC, índice de chunks, manifests com
referências, métricas de deduplicação. **Aceite:** arquivo com alteração
localizada reutiliza chunks estáveis; GC não remove chunks
referenciados; teste de colisão/índice. **Prova de conceito:** comparar
parâmetros de chunking e desempenho em arquivos de tipos diferentes.

## Fase 7 --- Compressão e criptografia

**Entregas:** Zstandard, envelope de chaves, Argon2id, AEAD, proteção de
metadados, chave de recuperação e rotação planejada. **Aceite:** senha
incorreta falha; alteração de ciphertext falha; nonce nunca reutilizado
na mesma chave; restauração íntegra. **Bloqueio:** revisão de segurança
antes de armazenar dados reais importantes.

## Fase 8 --- VSS e arquivos em uso

**Entregas:** integração VSS quando suportada, tratamento de
privilégios, snapshots consistentes e documentação de limites.
**Aceite:** cenários de arquivo aberto documentados e testados; fallback
seguro quando VSS indisponível. **Escopo aprovado (ADR-018):** só VSS e
arquivos em uso; ACLs/streams/hard links (R24) e USN Journal (R31) em
fases próprias; VSS só com o processo elevado até existir o auxiliar.

## Fase 9 --- Provedores de armazenamento

**Entregas em ordem:** disco local/removível, SMB/NAS, SFTP, S3
compatível; adaptadores de provedores comerciais depois. **Aceite:**
upload/download retomável, verificação remota, falhas de rede,
autenticação segura e commit de manifest. **Regra:** cada provedor passa
pela mesma suíte de conformidade. **Divisão aprovada (ADR-019):**
**9** = pasta (disco local, removível, SMB/NAS): o destino é uma cópia
do repositório, enviada depois do backup; **9b** = SFTP; **9c** = S3
compatível. Cada parte com aprovação própria. Envio automático depois do
backup fica para a fase do agente. **9 aprovada** (2026-12-05).
**9b (SFTP) aprovada** (2026-12-06, ADR-020): cadastro com
confirmação da chave do servidor, senha ou chave SSH (segredo com DPAPI),
envio retomável, conferência e restauração baixando a cópia.
**9c (S3) aprovada** (2026-12-06, ADR-021): bucket S3
compatível com gravações condicionais provadas, segredo com DPAPI, nada
apagado no servidor, conferência e restauração baixando a cópia.

## Fase 10 --- Retenção e coleta de lixo

**Entregas:** regras configuráveis, prévia de exclusão, marcação,
período de segurança, GC transacional e relatórios. **Aceite:** nenhum
chunk referenciado é removido em testes de concorrência e falha.
**Plano aprovado** (2026-12-06, ADR-022, 7 decisões): marca só no
catálogo (formato do repositório não muda), período de segurança de 7
dias (mínimo 1, sem atalho), o mais recente de cada pasta e os
danificados nunca marcados por regra, cópias não podadas, só CLI
(automação na fase do agente), sem dependências novas, migração 0010.
**Aprovada** (2026-12-06), com as decisões do relatório final: desfazer
pede a senha; o último íntegro e datas no futuro protegidos; `repo gc`
real; R75 fica com a proteção parcial (opção A); horário de verão
histórico também na exibição.

## Fase 11 --- Segurança e resiliência

**Entregas:** detecção de anomalias, pausa segura, proteção do
repositório, cópia externa/imutabilidade remota quando disponível,
auditoria e alertas. **Aceite:** falsos positivos tratados; ransomware
não é declarado detectado sem evidências; repositório remoto com
retenção validada.

## Fase 12 --- Interface premium completa

**Entregas:** dashboard, perfis, destinos, timeline, explorador,
restauração, segurança, relatórios, temas, acessibilidade e animações.
**Aceite:** toda ação visual chama funcionalidade real; estados refletem
o motor; movimento reduzido respeitado.

## Fase 13 --- Qualidade e lançamento

**Entregas:** testes de estresse, fuzzing de parser, teste de falha de
energia, assinatura de código, instalador, atualização, desinstalação
segura, documentação de usuário e recuperação. **Aceite:** matriz de
testes aprovada; restore drill documentado; sem vulnerabilidades
críticas conhecidas; procedimento de migração e rollback.

## Ordem recomendada

Fases 0 → 1 → 2 → 3 → 4 → 5 → 6 → 7 → 8 → 9 → 10 → 11 → 12 → 13. Algumas
atividades de UI podem ocorrer em paralelo como protótipo, mas não devem
ser apresentadas como recursos concluídos.

## Critério de saída de cada fase

-   Código revisado.
-   Testes automatizados aprovados.
-   Teste manual demonstrável.
-   Documentação atualizada.
-   Riscos e limitações registrados.
-   Aprovação explícita do usuário.
