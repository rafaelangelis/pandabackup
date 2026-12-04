# RISKS — Registro de riscos

Atualizar ao fim de cada fase. Severidade: Alta / Média / Baixa.

| # | Risco | Sev. | Mitigação | Fase |
|---|---|---|---|---|
| R1 | Pouco espaço livre no C: (22 GB). Builds Rust ocupam GBs (spike Tauri: 2,2 GB em `target/`). | Média | Projeto e `target/` ficam no D:. No C: ficam só os toolchains (rustup ~1 GB). Monitorar. | 0+ |
| R2 | Compilar o OpenSSL vendored depende do Strawberry Perl; o Perl do Git (MSYS) quebra o build. | Média | `PERL` fixado em `.cargo/config.toml`; documentado em `docs/ENVIRONMENT.md`; o runner do CI já tem o Strawberry Perl. | 0+ |
| R3 | O catálogo cifrado depende do DPAPI do usuário. Perder o perfil, reinstalar o Windows ou trocar de máquina deixa o catálogo ilegível. | Média | O catálogo não é a fonte da verdade (ADR-002). A reconstrução a partir dos manifests precisa existir antes de dados reais (Fase 2+). O app nunca gera chave nova sobre catálogo existente (erro `catalog.key_missing`). | 1–2 |
| R4 | O SQLCipher escreve logs próprios no stderr quando falha (números de página). | Resolvido (Fase 1) | `cipher_log_level=NONE` após a chave; teste da CLI falha se aparecer qualquer linha do SQLCipher (confirmado por teste de mutação). | 1 |
| R5 | Windows 10 22H2 está fora do suporte padrão da Microsoft (fim em 14/10/2025; só ESU). Pode receber menos atualizações de WebView2 e de segurança. | Média | Suporte declarado: Windows 10 22H2 e Windows 11. Testar nos dois antes do lançamento. Reavaliar o Win10 na Fase 13. | 13 |
| R6 | Dependência do WebView2 Runtime. Presente nesta máquina (158.x), mas pode faltar em instalações limpas do Win10. | Média | O instalador da Fase 13 deve incluir o bootstrapper do WebView2. | 13 |
| R7 | Ler o USN Journal e usar o VSS exigem administrador (medido). | Alta (de projeto) | ADR-006: serviço auxiliar mínimo, operações fechadas, sem acesso a chaves. Sem o helper, cair na reconciliação por enumeração e sinalizar. | 4, 8 |
| R8 | Dependências MPL-2.0 transitivas do Tauri; o ecossistema npm muda rápido. | Baixa | ADR-008: `cargo-deny` com exceções nominais, `pnpm audit` e lockfiles no CI. | 1+ |
| R9 | Registro de "Build Tools do VS 2022" quebrado em `D:\VS\BuildTools` (sem a pasta VC). | Baixa | O build usa o MSVC do VS 2026 (validado). Se a detecção falhar no futuro, reparar ou remover o Build Tools 2022 (só com autorização). | — |
| R10 | Tauri 3 já está em alpha. Migrar no meio do projeto teria custo. | Baixa | Fixado no Tauri 2.x estável (CLAUDE.md). Avaliar o 3.x só depois de estável e em fase dedicada. | — |
| R11 | OpenSSL compilado sem NASM (sem assembly), mais lento. | Baixa | O catálogo não é um caminho de alto throughput. Medir na Fase 2; instalar o NASM só se houver gargalo comprovado. | 2 |
| R12 | Cópias pré-migração do catálogo se acumulam em `catalog\backups\` (nunca apagadas automaticamente, por regra). | Baixa | Pequenas hoje. A política de retenção das cópias entra com a Fase 10, com prévia e confirmação. | 10 |
| R13 | A DACL da pasta de dados exclui o grupo Administradores. Um administrador ainda pode tomar posse da pasta; a proteção real do conteúdo é a criptografia. | Baixa | Documentado. A DACL reduz acesso acidental de outras contas; o sigilo vem do SQLCipher + DPAPI. | — |
| R14 | Minutos de CI Windows em repositório privado são cobrados em dobro na cota do GitHub. | Baixa | Cache do Rust no CI; `concurrency` cancela execuções antigas; `scripts/ci-local.ps1` para iterar localmente. | — |
| R15 | Ícone do aplicativo gerado a partir da logo PandaInfo existente (`F:\desktop\PANDAINFO\logo.png`). | Baixa | Trocar por arte final antes do lançamento, se desejado (`pnpm tauri icon`). | 13 |
