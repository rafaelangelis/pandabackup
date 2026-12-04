# PANDA BACKUP --- Documentação do Projeto

## Objetivo

Desenvolver um aplicativo independente para Windows 10/11, com motor de
backup em Rust e interface desktop premium em Tauri 2 + React +
TypeScript. O sistema deverá monitorar alterações continuamente, manter
versões recuperáveis, reduzir armazenamento por deduplicação e
compressão, criptografar dados e permitir restauração verificável.

## Documentos

-   `CLAUDE.md`: instruções obrigatórias para Claude Code.
-   `ROADMAP.md`: fases, dependências e critérios de aceite.
-   `ARCHITECTURE.md`: arquitetura e responsabilidades dos módulos.
-   `DATABASE.md`: modelo lógico do catálogo e regras transacionais.
-   `SECURITY.md`: modelo de ameaças, criptografia e gestão de chaves.
-   `REPOSITORY_FORMAT.md`: formato lógico do repositório e
    compatibilidade.
-   `WINDOWS_MONITORING.md`: monitoramento, USN Journal, VSS e
    recuperação de eventos.
-   `STORAGE_PROVIDERS.md`: destinos locais, rede e nuvem.
-   `RESTORE_AND_RETENTION.md`: restauração, versionamento e retenção.
-   `UI_UX.md`: diretrizes da interface premium.
-   `TESTING.md`: estratégia de testes e critérios de confiabilidade.
-   `DECISIONS.md`: decisões técnicas e pontos que exigem prova de
    conceito.
-   `GLOSSARY.md`: termos do projeto.
-   `docs/ENVIRONMENT.md`: inventário do ambiente, versões fixadas e
    como reproduzir os builds.
-   `docs/RISKS.md`: registro de riscos e mitigações.
-   `spikes/`: provas de conceito da Fase 0 (descartáveis, não são
    produto).

## Como começar

1.  Coloque todos estes arquivos na raiz do repositório Git.
2.  Abra a pasta do projeto no Claude Code.
3.  Envie: **"Leia integralmente o CLAUDE.md e os documentos
    referenciados. Execute somente a Fase 0 e a Fase 1 do ROADMAP.md,
    começando por inspeção do ambiente e proposta de estrutura. Não
    avance sem minha aprovação."**
4.  Faça commits frequentes e mantenha os testes verdes.

## Princípio central

Um backup só é confiável quando pode ser restaurado e validado. Nunca
declarar uma operação concluída antes de confirmar a persistência dos
objetos e dos metadados necessários.
