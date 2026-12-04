# DECISIONS --- Registro de decisões técnicas

## Decisões do produto confirmadas

-   Plataforma inicial: Windows 10/11.
-   Armazenamento: local, removível, rede, NAS, servidor e nuvem.
-   Monitoramento: contínuo.
-   Distribuição: software independente.
-   Interface: premium.
-   Linguagem do motor: Rust.
-   Interface: Tauri 2 + React + TypeScript.

## Decisões técnicas propostas, sujeitas a prova de conceito

-   Compressão Zstandard.
-   Hash de conteúdo BLAKE3.
-   CDC para fragmentação.
-   HMAC para identificadores privados de chunks.
-   AEAD com XChaCha20-Poly1305 ou AES-256-GCM.
-   Argon2id para derivação de chave da senha.
-   SQLite protegido para catálogo.
-   Watcher Windows combinado com USN Journal.
-   VSS para captura consistente quando necessário.
-   Providers por adaptadores.

## ADR-001 --- Captura contínua não é histórico perfeito de cada save

Notificações do sistema podem ser agrupadas e aplicativos podem
sobrescrever arquivos rapidamente. O produto registra estados completos
efetivamente capturados. Para cada transação de aplicação, será
necessária integração específica ou mecanismo compatível.

## ADR-002 --- Catálogo não é a única fonte de verdade

Manifests autenticados e objetos persistentes permitem reconstruir o
índice. Isso reduz risco de perda por corrupção do SQLite.

## ADR-003 --- Deduplicação antes da criptografia

Permite reutilização de blocos idênticos. Identificadores usam HMAC com
chave secreta do repositório para reduzir vazamento de igualdade entre
repositórios.

## ADR-004 --- Backup local e cópia externa

Backup local oferece velocidade; cópia externa com credenciais separadas
e retenção do lado do destino oferece defesa melhor contra
comprometimento do PC.

## ADRs pendentes

-   Serviço Windows versus processo por usuário.
-   Criptografia de catálogo: SQLCipher versus alternativa com
    criptografia por campo.
-   Algoritmo AEAD definitivo e estratégia de nonce.
-   Parâmetros de CDC.
-   Limites de concorrência e política de compressão.
-   Política de suporte a NTFS, ReFS e volumes removíveis.
-   Estratégia de atualização e assinatura de código.
-   Licenças e distribuição das dependências. Cada decisão deve conter
    contexto, opções, escolha, consequências e testes.
