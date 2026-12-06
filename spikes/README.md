# spikes/ — provas de conceito (Fase 0 e escolhas de bibliotecas)

Código descartável que serviu apenas para validar decisões. **Não é produto**,
não contém nenhuma função de backup e não será evoluído: a Fase 1 cria a base
real no workspace principal. Os spikes ficam versionados (com lockfiles) para
que as evidências dos ADRs possam ser reproduzidas.

| Spike | Valida | ADR |
|---|---|---|
| `tauri-poc/` | Tauri 2 + React + TS no Windows MSVC; CSP restrita; zero plugins; comando IPC tipado | ADR-005, ADR-009, ADR-010 |
| `sqlcipher-poc/` | SQLCipher embutido (OpenSSL estático) via rusqlite: sem texto puro, chave errada falha, rekey, detecção de adulteração | ADR-007 |
| `sftp-russh/` | Fase 9b: russh + russh-sftp contra um `sshd` real (chave do servidor, ed25519 e senha, fsync, criação exclusiva, rename sem sobrescrever, posix-rename, queda da conexão) | ADR-020 |
| `sftp-ssh2/` | Fase 9b: os mesmos critérios com `ssh2` (libssh2); sem `posix-rename@openssh.com` sem FFI própria | ADR-020 |

Como reproduzir: ver `docs/ENVIRONMENT.md`, seção 5.

Os ícones em `tauri-poc/src-tauri/icons/` são os do template oficial do Tauri,
usados só para o spike.
