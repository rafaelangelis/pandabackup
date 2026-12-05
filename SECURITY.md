# SECURITY --- Modelo de segurança

## 1. Objetivos

Confidencialidade, integridade, disponibilidade e recuperação. Proteger
conteúdo, metadados, credenciais, chaves e operações administrativas.

## 2. Modelo de ameaças

Considerar: - Roubo/perda do computador ou disco. - Acesso de outro
usuário local. - Malware/ransomware com privilégios de usuário. -
Administrador local comprometido. - Roubo de credenciais de nuvem. -
Alteração, truncamento ou substituição de objetos. - Falha de energia,
crash e corrupção. - Destino remoto malicioso ou indisponível. - Perda
da senha/chave de recuperação.

Limite importante: software executado em um computador totalmente
comprometido não consegue garantir sozinho que o atacante não altere ou
apague backups locais. Para defesa forte, manter cópia remota com
credenciais separadas e retenção/imutabilidade do lado do provedor.

## 3. Criptografia

-   Usar AEAD reconhecida: avaliar XChaCha20-Poly1305 ou AES-256-GCM com
    biblioteca madura.
-   Nonce deve ser único por chave. Definir contador/geração segura ou
    chave por objeto; testar crash e concorrência.
-   Chaves de dados aleatórias; não derivar diretamente da senha.
-   Argon2id deriva uma KEK a partir da senha, com salt único e
    parâmetros armazenados/versionados.
-   Master Key envelopa chaves de dados e metadados.
-   Derivar subchaves por contexto com KDF segura.
-   Identificadores de chunks usam HMAC com chave secreta.
-   Autenticar contexto: repository UUID, object ID, codec version e
    crypto version.
-   Nunca reutilizar nonce sob a mesma chave.
-   Nunca inventar algoritmo criptográfico.

Implementado na Fase 7 (formato 3, REPOSITORY_FORMAT §12, ADR-017):
XChaCha20-Poly1305 com nonce aleatório de 192 bits por gravação e
auditoria de nonces na verificação completa; Argon2id calibrado (~1 s,
mínimo 64 MiB/t=3) para a KEK da senha; chave mestra aleatória que só
cifra o keyset; chaves independentes de índice (HMAC), metadados e
dados (com id, para rotação); subchaves HKDF-SHA-256 por finalidade;
contexto autenticado com tipo, id do repositório, nome lógico, versão,
codec e id da chave. **Ainda sem revisão profissional independente**
(RISKS R45).

## 4. Gestão de chaves

-   Senha não é recovery key.
-   Oferecer recovery key de alta entropia, exibida uma vez e exportável
    de modo seguro.
-   Permitir re-envelopar chaves para troca de senha sem recriptografar
    todos os dados, se o desenho suportar.
-   Planejar rotação de chaves de dados e índice.
-   Proteger credenciais de destinos com Windows Credential
    Manager/DPAPI ou mecanismo adequado.
-   Não colocar segredo no banco em texto puro, arquivo de configuração,
    log ou crash dump.
-   Documentar que perder todas as cópias de chave torna o backup
    irrecuperável.

Fase 7: chave de recuperação obrigatória (256 bits + conferência,
mostrada uma vez e digitada de volta); troca de senha regrava só o
slot da senha; "lembrar neste computador" opcional guarda a chave
mestra com DPAPI **fora** do repositório (RISKS R42); senha nunca por
argumento ou variável de ambiente; rotação da chave de dados prevista
no formato (sem comando); a chave do índice não roda.

## 5. Metadados

Nomes, caminhos, estrutura de diretórios, timestamps e tamanhos podem
revelar informações. Proteger manifests e catálogo. Minimizar metadados
expostos a provedores. Não usar nome de arquivo como object key.

## 6. Integridade

-   Hash do conteúdo original para validação de restauração.
-   AEAD para autenticidade de blocos.
-   Manifest autenticado e versionado.
-   Checksums de transferência e validação pós-upload.
-   Scrubbing periódico configurável.
-   Relatórios de objetos ausentes/corrompidos.
-   Não confundir hash de integridade com assinatura de autoria.

## 7. Segurança Windows

-   Menor privilégio.
-   ACLs restritas em diretórios, serviço e IPC.
-   Não executar todo o aplicativo como administrador.
-   VSS pode exigir privilégios específicos; elevar apenas operação
    necessária. Fase 8: o VSS exige o processo inteiro elevado (o
    usuário abre o terminal como administrador); o auxiliar com
    operações fechadas fica para a fase do agente (ADR-018, R47). Sem
    administrador o app não tenta o VSS.
-   Validar caminhos e evitar symlink/reparse point escape.
-   Proteger contra DLL search-order hijacking e atualização não
    autenticada.
-   Assinar binários/instalador no lançamento.

## 8. Ransomware e imutabilidade

Detecção por anomalias é heurística, não antivírus. Permitir pausa,
alertas e recuperação. Não apagar histórico automaticamente durante
suspeita. Para imutabilidade real, usar Object Lock/WORM ou retenção
controlada por credenciais separadas no destino remoto.

## 8.1 Destinos (Fase 9)

- Cadastrar um destino é o consentimento para gravar nele (inclusive na
  rede); nada é enviado sem `destino enviar`.
- Repositório sem criptografia nunca vai para pasta de rede.
- Os arquivos vão cifrados como estão no original: o envio não usa nem
  pede a senha. A conferência completa e a restauração da cópia pedem.
- SMB usa a identidade do Windows; nenhuma senha de compartilhamento é
  guardada pelo aplicativo.
- A pasta da cópia recebe a mesma DACL restrita do repositório quando é
  criada pelo aplicativo em disco local ou removível (melhor esforço). Em
  pasta de rede ela não é aplicada: valem as permissões do
  compartilhamento, configuradas no servidor.
- Junções e links dentro da cópia são recusados (desviariam gravações).
- A cópia não é imutável: quem acessa a pasta pode apagar ou alterar
  arquivos (R57). A conferência detecta, mas não impede.
- Troca de senha chega à cópia no próximo envio; até lá a cópia abre com
  a senha antiga, e uma cópia antiga guardada continua abrindo com ela
  (R46).

## 9. Auditoria e privacidade

Registrar alterações de configuração, restaurações, exclusões e falhas.
Não registrar conteúdo nem segredos. Permitir exportação de diagnóstico
com redaction.

## 10. Revisão

Antes do lançamento, realizar revisão criptográfica e teste de invasão
por profissional independente. Documentar dependências, CVEs, licenças e
processo de resposta a incidentes.
