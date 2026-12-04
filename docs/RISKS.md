# RISKS — Registro de riscos

Atualizar ao fim de cada fase. Severidade: Alta / Média / Baixa.

| # | Risco | Sev. | Mitigação | Fase |
|---|---|---|---|---|
| R1 | Pouco espaço livre no C: (22 GB). Builds Rust ocupam GBs (spike Tauri: 2,2 GB em `target/`). | Média | Projeto e `target/` ficam no D:. No C: ficam só os toolchains (rustup ~1 GB). Monitorar. | 0+ |
| R2 | Compilar o OpenSSL vendored depende do Strawberry Perl; o Perl do Git (MSYS) quebra o build. | Média | `PERL` fixado em `.cargo/config.toml`; documentado em `docs/ENVIRONMENT.md`; o runner do CI já tem o Strawberry Perl. | 0+ |
| R3 | O catálogo cifrado depende do DPAPI do usuário. Perder o perfil, reinstalar o Windows ou trocar de máquina deixa o catálogo ilegível. | Baixa (Fase 2) | O catálogo não é a fonte da verdade (ADR-002). Fase 2: `catalog sync` reconstrói repositórios e snapshots a partir do repositório (testado com catálogo novo). O app nunca gera chave nova sobre catálogo existente (erro `catalog.key_missing`). | 1–2 |
| R4 | O SQLCipher escreve logs próprios no stderr quando falha (números de página). | Resolvido (Fase 1) | `cipher_log_level=NONE` após a chave; teste da CLI falha se aparecer qualquer linha do SQLCipher (confirmado por teste de mutação). | 1 |
| R5 | Windows 10 22H2 está fora do suporte padrão da Microsoft (fim em 14/10/2025; só ESU). Pode receber menos atualizações de WebView2 e de segurança. | Média | Suporte declarado: Windows 10 22H2 e Windows 11. Testar nos dois antes do lançamento. Reavaliar o Win10 na Fase 13. | 13 |
| R6 | Dependência do WebView2 Runtime. Presente nesta máquina (158.x), mas pode faltar em instalações limpas do Win10. | Média | O instalador da Fase 13 deve incluir o bootstrapper do WebView2. | 13 |
| R7 | Ler o USN Journal e usar o VSS exigem administrador (medido). | Alta (de projeto) | ADR-006: serviço auxiliar mínimo, operações fechadas, sem acesso a chaves. Sem o helper, cair na reconciliação por enumeração e sinalizar. | 4, 8 |
| R8 | Dependências MPL-2.0 transitivas do Tauri; o ecossistema npm muda rápido. | Baixa | ADR-008: `cargo-deny` com exceções nominais, `pnpm audit` e lockfiles no CI. | 1+ |
| R9 | Registro de "Build Tools do VS 2022" quebrado em `D:\VS\BuildTools` (sem a pasta VC). | Baixa | O build usa o MSVC do VS 2026 (validado). Se a detecção falhar no futuro, reparar ou remover o Build Tools 2022 (só com autorização). | — |
| R10 | Tauri 3 já está em alpha. Migrar no meio do projeto teria custo. | Baixa | Fixado no Tauri 2.x estável (CLAUDE.md). Avaliar o 3.x só depois de estável e em fase dedicada. | — |
| R11 | OpenSSL compilado sem NASM (sem assembly), mais lento. | Baixa | O catálogo não é um caminho de alto throughput; na Fase 2 o repositório não usa OpenSSL (BLAKE3 próprio) e não houve gargalo perceptível no catálogo. Reavaliar na Fase 7. | 7 |
| R12 | Cópias pré-migração do catálogo se acumulam em `catalog\backups\` (nunca apagadas automaticamente, por regra). | Baixa | Pequenas hoje. A política de retenção das cópias entra com a Fase 10, com prévia e confirmação. | 10 |
| R13 | A DACL da pasta de dados exclui o grupo Administradores. Um administrador ainda pode tomar posse da pasta; a proteção real do conteúdo é a criptografia. | Baixa | Documentado. A DACL reduz acesso acidental de outras contas; o sigilo vem do SQLCipher + DPAPI. | — |
| R14 | Minutos de CI Windows em repositório privado são cobrados em dobro na cota do GitHub. | Baixa | Cache do Rust no CI; `concurrency` cancela execuções antigas; `scripts/ci-local.ps1` para iterar localmente. | — |
| R15 | Ícone do aplicativo gerado a partir da logo PandaInfo existente (`F:\desktop\PANDAINFO\logo.png`). | Baixa | Trocar por arte final antes do lançamento, se desejado (`pnpm tauri icon`). | 13 |
| R16 | Repositório v1 sem criptografia nem autenticação com chave: quem acessa a pasta lê o conteúdo e pode alterar arquivos recalculando hashes. | Alta (enquanto v1) | ADR-012: aviso no cabeçalho e na CLI, DACL restrita, uso só para teste até a Fase 7 (revisão de segurança antes de dados reais). | 2–7 |
| R17 | Objetos órfãos de snapshots interrompidos se acumulam (nunca apagados, por regra). | Baixa | `repo verify` conta órfãos e bytes; a coleta segura é da Fase 10. | 10 |
| R18 | Sem flush de diretório no Windows sem privilégios; a durabilidade do rename depende de `MOVEFILE_WRITE_THROUGH` em NTFS local. Queda de energia real não é simulável nos testes (os testes encerram o processo). | Média | Recuperação idempotente na abertura; verificação completa periódica; teste de falha de energia em hardware na Fase 13. | 2, 13 |
| R19 | O lock do repositório é exclusivo também para leitura: `list`/`verify` esperam enquanto outro processo grava. | Baixa | Aceitável na Fase 2 (uso pela CLI). Reavaliar quando o agente da Fase 4 mantiver o repositório aberto. | 4 |
| R20 | A verificação rápida não relê conteúdo; alteração de mesmo tamanho só é vista pela completa. | Média | Documentado e testado; a sincronização rápida nunca desfaz um `degraded` achado pela completa. Verificação completa periódica (Fase 11). | 11 |
