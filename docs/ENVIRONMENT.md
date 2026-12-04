# ENVIRONMENT — Inventário do ambiente e build reproduzível

Levantado na Fase 0 (2026-12-03/04). Atualizar quando qualquer versão fixada mudar.

## 1. Máquina de desenvolvimento

| Item | Valor |
|---|---|
| Sistema | Windows 10 Pro 22H2, build 19045.6466, x64 |
| CPU / RAM | AMD Ryzen 7 5700X3D (8C/16T) / 32 GB |
| Volumes | C: NTFS (22 GB livres) · D: NTFS (projeto) · F: NTFS |
| WebView2 Runtime | 158.0.4370.45 (Evergreen) |
| MSVC | Visual Studio 2026 Community 18.12 — MSVC 14.52.37025 |
| Windows SDK | 10.0.22621.0 e 10.0.26100.0 |
| Sessão | usuário **não** elevado (sem administrador) |

Observação: existe um registro de "Build Tools do VS 2022" em `D:\VS\BuildTools`
sem a pasta `VC\Tools\MSVC` (instalação incompleta). O `cc`/`link` do Rust
detecta corretamente o MSVC do VS 2026; o registro quebrado não interfere.

## 2. Ferramentas fixadas

| Ferramenta | Versão | Como é fixada |
|---|---|---|
| Rust | 1.100.1 (`x86_64-pc-windows-msvc`), rustfmt, clippy | `rust-toolchain.toml` |
| Node.js | 24.18.0 | documentado; CI usa a mesma major |
| pnpm | 10.34.5 | `packageManager` no `package.json` (Fase 1) |
| Strawberry Perl | 5.42.3.1 (`C:\Strawberry\perl\bin\perl.exe`) | necessário para compilar o OpenSSL vendored |
| cargo-deny | 0.22.3 | `cargo install cargo-deny --locked` |
| git / gh | 2.55.0 / 2.96.0 | — |

O toolchain padrão global da máquina continua `stable-x86_64-pc-windows-gnu`;
o projeto sobrepõe via `rust-toolchain.toml`. Nenhum outro projeto é afetado.

### Perl: atenção

O Perl que acompanha o Git (`C:\Program Files\Git\usr\bin\perl.exe`, MSYS)
gera caminhos incompatíveis com o MSVC ao configurar o OpenSSL. O projeto
define `PERL` em `.cargo/config.toml` apontando para o Strawberry Perl
(`force = false`, então uma variável de ambiente `PERL` tem precedência).
O runner `windows-latest` do GitHub Actions já traz o Strawberry Perl nesse caminho.

## 3. Versões resolvidas nos spikes (Cargo.lock)

| Crate | Versão |
|---|---|
| tauri / tauri-build | 2.13.0 / 2.8.0 |
| wry / tao / webview2-com | 0.58.2 / 0.38.0 / 0.39.1 |
| rusqlite / libsqlite3-sys | 0.43.0 / 0.40.0 |
| sqlcipher-src | 420.0.0 (SQLCipher 4.20.0, SQLite 3.54.1) |
| openssl-src / openssl-sys | 300.6.1+3.6.3 / 0.9.118 |

Frontend (pnpm-lock): `@tauri-apps/api` e `@tauri-apps/cli` 2.13.0, React 19.3,
Vite 8.4.1, TypeScript 6.0.3, `@vitejs/plugin-react` 6.3.1.

## 4. Medições (máquina acima)

| Medição | Resultado |
|---|---|
| Build release do spike Tauri, do zero | 3 min 34 s |
| Executável release do spike Tauri (sem instalador) | 4,3 MB |
| Build debug do spike SQLCipher do zero (inclui OpenSSL) | 10 min 12 s |
| Rebuild com cache | segundos |
| `target/` do spike Tauri / SQLCipher | 2,2 GB / 248 MB |

O OpenSSL é compilado sem NASM (sem assembly otimizado). Isso afeta só o tempo
do primeiro build; o desempenho do AES no catálogo não é gargalo previsto.

## 5. Reproduzir os builds

```powershell
# Spike Tauri
cd spikes\tauri-poc
pnpm install --frozen-lockfile
pnpm tauri build --no-bundle      # gera src-tauri\target\release\tauri-poc.exe

# Spike SQLCipher
cd spikes\sqlcipher-poc
cargo test --locked
cargo run --locked                # imprime versões do SQLite/SQLCipher/OpenSSL
```

## 6. Privilégios verificados (sessão sem administrador)

| Operação | Resultado |
|---|---|
| `fsutil usn queryjournal D:` (estado do USN Journal) | permitido |
| `fsutil usn readjournal D:` (ler registros) | **Acesso negado** |
| `vssadmin list shadows` | **exige privilégios administrativos** |

Conclusão usada no ADR-006: leitura de registros do USN Journal e VSS
exigem um componente privilegiado.

## 7. CI (Fase 1)

`.github/workflows/ci.yml`, actions fixadas por SHA de commit:

- **windows-latest:** `cargo fmt --check`; `cargo clippy --workspace --all-targets --all-features --locked -D warnings`;
  `cargo test --workspace --locked`; tipos TS gerados sem diferença;
  `pnpm install --frozen-lockfile`; typecheck; lint; Vitest; `pnpm audit --prod`;
  `pnpm tauri build --no-bundle`.
- **ubuntu-latest:** `cargo-deny check` (licenças, vulnerabilidades, bans, origens) para o alvo Windows.

Repositório privado: minutos de runner Windows contam em dobro na cota do
GitHub Actions. `scripts/ci-local.ps1` reproduz os mesmos passos sem custo.
