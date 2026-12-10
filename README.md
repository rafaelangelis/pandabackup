# PANDA BACKUP --- Documentação do Projeto

## Objetivo

Desenvolver um aplicativo independente para Windows 10/11, com motor de
backup em Rust e interface desktop premium em Tauri 2 + React +
TypeScript. O sistema deverá monitorar alterações continuamente, manter
versões recuperáveis, reduzir armazenamento por deduplicação e
compressão, criptografar dados e permitir restauração verificável.

> **Aviso:** a criptografia do PANDA BACKUP ainda não foi auditada por
> especialistas independentes (RISKS R45). Mantenha sempre outra cópia
> dos dados importantes. Pacote para os revisores em
> `docs/revisao-criptografia/`.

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

## Estrutura do código (Fases 1–11b, Agente A e B1)

```
Cargo.toml                 workspace Rust (toolchain fixado em rust-toolchain.toml)
crates/panda-logging       logs JSON rotativos com redaction obrigatória
crates/panda-config        config TOML versionada, sem segredos, gravação atômica
crates/panda-fs-windows    pastas do app, DACL restrita, escrita atômica, lock, reparse points
crates/panda-keystore      chave do catálogo (CSPRNG + DPAPI)
crates/panda-catalog       catálogo SQLCipher, migrações versionadas, verificação
crates/panda-repository    repositório (formatos 1 e 2: pedaços por conteúdo + id HMAC), commit transacional, recuperação, verificação, coleta de lixo
crates/panda-restore       restauração verificada em pasta nova
crates/panda-engine        backup de pasta (completo e incremental), restauração, sincronização, versões, linha do tempo, índice de pedaços, retenção e detecção de atividade suspeita/alertas
crates/panda-monitor       monitoramento contínuo: vigia, fila persistente, ciclos, lacunas, pausa, alertas e vigia do repositório
crates/panda-storage       destinos (Fases 9, 9b, 9c e 11b): contrato StorageProvider, pasta local/removível/rede, servidor SFTP, bucket S3 (com Object Lock: prova, extensão da trava, versões e leitura numa data), suíte de conformidade
crates/panda-agent         serviço do Windows: instalação, pipe, filhos por pedido, monitor e tarefas automáticas
apps/panda-cli             pandabackup-cli: paths, catalog, repo, snapshot, restore, monitor, history, destino, seguranca, auditoria, agente, agenda
apps/panda-bandeja         pandabackup-bandeja: ícone na bandeja (estado do serviço e avisos do Windows)
apps/desktop               Tauri 2 + React + TypeScript (painel, backups, destinos; usa a CLI)
tools/cdc-poc              prova de conceito da Fase 6 (medição dos tamanhos de pedaço; fora do app)
.github/workflows/ci.yml   CI (Windows + cargo-deny)
scripts/ci-local.ps1       mesmos passos do CI, localmente
```

## Desenvolvimento

Pré-requisitos e versões: `docs/ENVIRONMENT.md`.

```powershell
cargo test --workspace                 # testes Rust (gera também src/bindings do frontend)
cd apps\desktop
pnpm install --frozen-lockfile
cargo build -p panda-cli                # a janela usa a CLI ao lado dela (target\debug)
$env:PANDA_DEV_DATA_DIR = "D:\teste"  # opcional, só desenvolvimento: dados fora do %LOCALAPPDATA%
pnpm tauri dev                         # app em modo desenvolvimento
pnpm tauri build --no-bundle           # executável release em target\release\panda-backup.exe
cd ..\..
cargo run -p panda-cli -- catalog status
cargo run -p panda-cli -- repo init D:\teste\repo         # EXPERIMENTAL, cifrado: pede a senha e mostra a chave de recuperação UMA vez
cargo run -p panda-cli -- repo senha trocar D:\teste\repo  # também: redefinir, nova-recuperacao, lembrar, esquecer
cargo run -p panda-cli -- snapshot create D:\teste\repo --dir C:\alguma\pasta
cargo run -p panda-cli -- --vss sempre snapshot create D:\teste\repo --dir C:\alguma\pasta   # terminal como administrador: arquivos em uso pela cópia de sombra (padrão: --vss auto)
cargo run -p panda-cli -- snapshot list D:\teste\repo
cargo run -p panda-cli -- repo estatisticas D:\teste\repo   # tamanho, deduplicação e compressão (separadas)
cargo run -p panda-cli -- repo verify D:\teste\repo --full
cargo run -p panda-cli -- restore D:\teste\repo <snapshot> --to D:\teste\restaurado
cargo run -p panda-cli -- monitor add D:\teste\repo --dir C:\alguma\pasta   # backup a cada alteração
cargo run -p panda-cli -- monitor run                    # Ctrl+C para parar
cargo run -p panda-cli -- monitor status
cargo run -p panda-cli -- history versions D:\teste\repo C:\alguma\pasta\arquivo.docx
cargo run -p panda-cli -- history timeline D:\teste\repo C:\alguma\pasta --desde 2026-12-01
cargo run -p panda-cli -- history deleted D:\teste\repo
cargo run -p panda-cli -- history compare D:\teste\repo C:\alguma\pasta\arquivo.docx 1 3
cargo run -p panda-cli -- restore D:\teste\repo --file C:\alguma\pasta\arquivo.docx --versao 2 --to D:\teste\versao2
cargo run -p panda-cli -- destino adicionar D:\teste\repo --pasta E:\PandaCopia   # cópia em outro disco ou \\servidor\pasta (nada enviado ainda)
cargo run -p panda-cli -- destino enviar E:\PandaCopia          # envia o que falta (retoma envio interrompido)
cargo run -p panda-cli -- destino listar
cargo run -p panda-cli -- destino verificar E:\PandaCopia --completo
cargo run -p panda-cli -- destino adicionar D:\teste\repo --sftp usuario@servidor:22/backup/panda   # pede a senha do servidor e mostra a chave dele para confirmar
cargo run -p panda-cli -- destino adicionar D:\teste\repo --sftp usuario@servidor/backup/panda --chave C:\Users\eu\.ssh\id_ed25519
cargo run -p panda-cli -- destino verificar <destino> --completo --baixar-em D:\conferencia   # SFTP: baixa e decifra tudo
cargo run -p panda-cli -- restore D:\teste\repo <snapshot> --to D:\volta --copia <destino> --baixar-em D:\resgate
cargo run -p panda-cli -- destino confiar <destino>   # depois de troca da chave do servidor confirmada com o administrador
cargo run -p panda-cli -- destino senha <destino>     # senha do servidor mudou
cargo run -p panda-cli -- restore D:\teste\repo <snapshot> --to D:\teste\r --copia E:\PandaCopia   # restaura da cópia
cargo run -p panda-cli -- repo retencao definir D:\teste\repo --manter-diarios 7 --manter-semanais 4 --manter-mensais 12   # por pasta; o mais recente sempre fica
cargo run -p panda-cli -- repo retencao previa D:\teste\repo    # o que fica, o que sai e quanto espaço; nada é marcado
cargo run -p panda-cli -- repo retencao aplicar D:\teste\repo   # marca; sai só depois do período de segurança (padrão 7 dias)
cargo run -p panda-cli -- repo esquecer D:\teste\repo <snapshot> [--desfazer]
cargo run -p panda-cli -- repo gc D:\teste\repo [--simular]     # remove os marcados com prazo vencido e o que nada usa; cópias não mudam
powershell -ExecutionPolicy Bypass -File scripts\ci-local.ps1   # tudo que o CI roda
```

Dados do aplicativo: `%LOCALAPPDATA%\PandaBackup\` (ver `DATABASE.md` §8).

## Princípio central

Um backup só é confiável quando pode ser restaurado e validado. Nunca
declarar uma operação concluída antes de confirmar a persistência dos
objetos e dos metadados necessários.
