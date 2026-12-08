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
| `s3-ureq/` | Fase 9c: `ureq` 3 + SigV4 própria (vetores oficiais) + rustls/`ring` com os certificados do Windows, contra SeaweedFS e Garage: `If-None-Match: *`, `If-Match`, checksum SHA-256, listagem, servidor desligado, certificado vencido recusado; 42 crates | ADR-021 |
| `s3-objectstore/` | Fase 9c: os mesmos critérios com `object_store` (assíncrono, 128 crates, `aws-lc-sys` em C) | ADR-021 |
| `s3-awssdk/` | Fase 9c: os mesmos critérios com `aws-sdk-s3` (assíncrono, 140 crates) | ADR-021 |
| `agent-service/` | Fase Agente: conta virtual de serviço (leitura só com BACKUP_SEMANTICS + SeBackupPrivilege, gravação negada), DPAPI da conta virtual após reinício, personificação do cliente do pipe (exige SeImpersonatePrivilege), filho do serviço gravando como o cliente, pid do servidor do pipe, `AuthzAccessCheck` × acesso real | ADR-025 |

Como reproduzir: ver `docs/ENVIRONMENT.md`, seção 5.

Os ícones em `tauri-poc/src-tauri/icons/` são os do template oficial do Tauri,
usados só para o spike.
