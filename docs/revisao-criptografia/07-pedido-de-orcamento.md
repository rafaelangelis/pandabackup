# 07 — Kit para pedir orçamentos da revisão independente (R45)

Tudo o que você precisa para pedir orçamento a empresas de auditoria. **O
envio é seu**: nada aqui foi mandado a ninguém.

## 1. O que mandar

- Link do repositório (público): `https://github.com/rafaelangelis/pandabackup`
- Commit a revisar: o do `main` no dia do pedido (informe o hash curto).
- Pasta do pacote: `docs/revisao-criptografia/` (README, 01 a 06).
- Tamanho do escopo (linhas de código Rust sem comentários e sem testes,
  medido em 2026-12-11):

| Parte | Linhas |
|---|---|
| `crates/panda-crypto` (primitivas, chaves, slots) | ~530 |
| `crates/panda-repository` (formato, envelope, pacotes, coleta) | ~7 400 |
| `crates/panda-keystore` (DPAPI) | ~490 |
| `crates/panda-catalog` (SQLCipher) | ~3 800 |
| `crates/panda-storage` (S3 SigV4, Object Lock, SFTP) | ~4 400 |
| `crates/panda-agent` + adoção/senhas na CLI | ~3 400 |
| **Total** | **~20 000** |

Sugestão de escopo para baratear: **essencial** = `panda-crypto` +
`panda-repository` + `panda-keystore` (~8 400 linhas, formato e
criptografia); **opcional** = catálogo, S3/SFTP e serviço.

## 2. Texto do e-mail (português)

> Assunto: Pedido de orçamento — revisão de criptografia de aplicativo de backup (Rust)
>
> Olá,
>
> Desenvolvo o PANDA BACKUP, um aplicativo de backup para Windows 10/11
> escrito em Rust, com repositórios cifrados (XChaCha20-Poly1305,
> Argon2id, HKDF, HMAC, DPAPI, SQLCipher). Gostaria de um orçamento para uma
> revisão independente da criptografia: desenho do formato, composição das
> bibliotecas (nonces, contexto autenticado, derivação de chaves, ordem de
> verificação) e robustez dos leitores contra arquivos e servidores
> maliciosos.
>
> O repositório é público: https://github.com/rafaelangelis/pandabackup.
> Preparei um pacote para os revisores em `docs/revisao-criptografia/`
> (desenho com referências arquivo:linha, modelo de ameaças, mapa do código,
> testes e 29 perguntas abertas). O escopo essencial tem cerca de 8 400
> linhas de Rust (crates `panda-crypto`, `panda-repository`,
> `panda-keystore`); o completo, cerca de 20 000.
>
> Poderiam informar valor, prazo, formato do relatório e se incluem uma
> rodada de reteste após as correções? Também me interessa saber se o
> relatório pode ser publicado.
>
> Obrigado,
> [seu nome]

## 3. Texto do e-mail (inglês)

> Subject: Quote request — cryptography review of a Rust backup application
>
> Hello,
>
> I develop PANDA BACKUP, a Windows 10/11 backup application written in
> Rust with encrypted repositories (XChaCha20-Poly1305, Argon2id, HKDF,
> HMAC, DPAPI, SQLCipher). I would like a quote for an independent review of
> its cryptography: format design, composition of the libraries (nonces,
> authenticated context, key derivation, verification order) and robustness
> of the readers against malicious files and servers.
>
> The repository is public: https://github.com/rafaelangelis/pandabackup.
> A reviewer package is in `docs/revisao-criptografia/` (in Portuguese:
> design with file:line references, threat model, code map, tests and 29
> open questions). The core scope is about 8,400 lines of Rust
> (`panda-crypto`, `panda-repository`, `panda-keystore`); the full scope is
> about 20,000.
>
> Could you share price, timeline, report format, and whether a retest after
> fixes is included? I would also like to know whether the report may be
> published.
>
> Thank you,
> [your name]

O pacote está em português; algumas empresas podem pedir tradução (dá para
gerar uma versão em inglês do pacote se for o caso).

## 4. Empresas para consultar

Empresas conhecidas por revisar criptografia aplicada (conferir no site o
contato atual; preços variam muito, de alguns milhares a dezenas de
milhares de dólares para este tamanho):

| Empresa | País | Site | Observação |
|---|---|---|---|
| Trail of Bits | EUA | https://www.trailofbits.com | Muita revisão de Rust e criptografia; publica relatórios. |
| NCC Group (Cryptography Services) | Reino Unido/EUA | https://www.nccgroup.com | Equipe dedicada a criptografia. |
| Cure53 | Alemanha | https://cure53.de | Auditou vários aplicativos de código aberto; relatórios públicos. |
| X41 D-Sec | Alemanha | https://x41-dsec.de | Auditorias de código e criptografia. |
| Radically Open Security | Países Baixos | https://www.radicallyopensecurity.com | Sem fins lucrativos; costuma ter preço menor. |
| Quarkslab | França | https://www.quarkslab.com | Criptografia e engenharia reversa. |
| Kryptus | Brasil | https://www.kryptus.com | Empresa brasileira de criptografia. |
| Tempest Security Intelligence | Brasil | https://www.tempest.com.br | Consultoria brasileira de segurança. |

Dica: peça 3 ou mais orçamentos, com o escopo essencial e o completo
separados, e pergunte se aceitam o relatório da revisão interna
(`06-revisao-interna-2026-12-11.md`) como ponto de partida.
