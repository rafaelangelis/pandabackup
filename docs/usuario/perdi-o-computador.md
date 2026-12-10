# Perdi o computador: recuperar tudo em outro computador

Este guia é para quando o computador antigo foi roubado, queimou ou não
liga mais, e você quer os seus arquivos de volta em **outro** computador.

Respire: se você tem o repositório (ou uma cópia dele) e a senha (ou a
chave de recuperação), os seus backups estão lá.

## O que você precisa

1. **O repositório ou uma cópia dele**, em pelo menos um destes lugares:
   - um disco externo ou pendrive;
   - uma pasta de rede;
   - um servidor SFTP;
   - um bucket S3.
2. **A senha do repositório OU a chave de recuperação.**

> **Importante:** sem a senha e sem a chave de recuperação, os backups não
> abrem. Não existe outro jeito.

O **catálogo** do computador antigo (a lista de repositórios, pastas e
destinos) não é necessário: ele é refeito a partir do próprio
repositório.

## Passo 1: instalar o programa no computador novo

1. Instale o PANDA BACKUP como no capítulo [Instalar](01-instalar.md),
   conferindo a impressão digital do instalador.
2. Se o instalador perguntar sobre o serviço, pode responder **Sim** ou
   **Não**. Mas **não entregue os backups ao serviço** antes de terminar
   este guia.
3. Abra o programa e clique em **Preparar** na tela de boas-vindas.

## Passo 2: deixar o repositório ao alcance do computador

**Disco externo ou pendrive:** ligue o disco no computador novo e anote a
letra dele (por exemplo, `F:`) e o caminho da pasta do repositório (por
exemplo, `F:\PandaRepositorio`).

**Pasta de rede:** anote o caminho, no formato `\\servidor\pasta`.

**Recomendado:** se houver espaço, copie antes a pasta inteira do
repositório para um disco deste computador (pelo Explorador de Arquivos)
e use essa cópia nos passos seguintes. Assim, o original fica guardado
sem nenhuma mudança.

**Servidor SFTP ou bucket S3:** não precisa copiar nada antes. O
programa baixa a cópia no passo 3, conferindo cada arquivo. Tenha em
mãos:

- **SFTP:** o endereço da cópia (`usuario@servidor:porta/pasta`), a
  senha do servidor (ou o arquivo da chave SSH) e a **impressão digital**
  do servidor (`SHA256:...`), que o administrador do servidor informa;
- **S3:** o endereço da cópia no bucket (`https://...`), a região, a
  chave de acesso e o segredo dela.

Essas senhas do servidor são usadas só para baixar e **não ficam
guardadas** neste computador.

> **Importante:** se houve um ataque e o bucket S3 tem versões, informe
> a data e a hora **de antes do ataque** em "Como a cópia era em". O
> programa baixa a cópia como ela estava naquele momento.

## Passo 3: abrir o repositório no programa

1. No PANDA BACKUP, clique em **Meus backups** e depois em **Abrir
   repositório existente**.
2. Em **Onde ele está**:
   - **Pasta:** em **Pasta do repositório**, clique em **Escolher…** e
     escolha a pasta do repositório (por exemplo, `F:\PandaRepositorio`);
   - **Servidor SFTP** ou **Bucket S3:** preencha os dados do passo 2 e,
     em **Pasta onde baixar a cópia**, escolha uma pasta **vazia** num
     disco deste computador. Ela vira o repositório aqui.
3. Em **Como abrir**:
   - **Com a senha:** digite a senha do repositório;
   - **Esqueci a senha: usar a chave de recuperação:** digite a chave
     de recuperação, como foi anotada.
4. Deixe **Lembrar a chave neste computador** marcado se quiser backup
   automático sem digitar a senha.
5. Clique em **Abrir** (ou **Baixar e abrir**, para servidor). Baixar
   pode demorar, conforme o tamanho da cópia e a internet. A janela
   mostra quantas versões foram encontradas. Pronto: o repositório agora aparece em **Meus backups** e
   em **Restaurar**. Nada dentro do repositório é alterado.

Se a senha ou a chave estiverem erradas, a janela avisa e nada é
registrado: confira e tente de novo (a cópia já baixada não é baixada
outra vez). Se a cópia não vier inteira (conexão caiu, arquivo
corrompido no servidor), nada é aberto; tentar de novo continua de onde
parou.

## Passo 4: definir uma senha nova (só se você usou a chave de recuperação)

Se você não lembra a senha, crie uma nova agora:

1. Vá em **Configurações > Senha**.
2. Em **Esqueci a senha**, clique em **Redefinir…**.
3. Em **Chave de recuperação**, digite a chave. Em **Senha nova** e
   **Repita a senha nova**, digite a senha nova (pelo menos 10
   caracteres).
4. Clique em **Definir a senha nova**.

**Pela linha de comando** (para técnicos): `pandabackup-cli repo abrir
F:\PandaRepositorio --lembrar` (pede a senha; com `--chave-recuperacao`
antes de `repo`, pede a chave). De um servidor, antes:
`pandabackup-cli destino recuperar D:\Baixada --sftp usuario@servidor:22/pasta
--impressao SHA256:...` ou `... --s3 https://... --regiao ... --chave-acesso ...
[--em "AAAA-MM-DD HH:MM"]`.

## Passo 5: restaurar

1. No programa, clique em **Restaurar**. Se houver mais de um
   repositório, escolha o certo em **Repositório**.
2. Abra a aba **Explorar um backup**. (No computador novo, a aba **Linha
   do tempo** pode dizer que os backups são "de arquivos soltos" e pedir
   para usar **Explorar um backup**: é normal, porque o caminho original
   das pastas ficava no catálogo antigo.)
3. Em **Backup de**, escolha o backup mais recente (ou o de antes do
   problema).
4. Clique em **Restaurar tudo**, ou entre numa pasta e clique em
   **Restaurar esta pasta**.
5. Na janela **Restaurar**, escolha onde criar a pasta nova, deixe
   **Restaurar também as permissões** **desmarcado** (as permissões do
   computador antigo podem deixar você sem acesso aos arquivos) e clique
   em **Restaurar**.

Detalhes no capítulo [Restaurar](03-restaurar.md).

## Passo 6: conferir

1. Leia a mensagem final: quantos arquivos e pastas foram restaurados e
   conferidos, e se há algum quadro **Atenção**.
2. Abra a pasta restaurada no Explorador de Arquivos.
3. Abra alguns arquivos importantes (documentos, planilhas, fotos) para
   ver se estão bons.
4. Só então copie os arquivos para os lugares definitivos.

## Passo 7: voltar a fazer backup

O que ficava no catálogo do computador antigo precisa ser refeito neste
computador:

- **pastas monitoradas**: em **Meus backups**, clique em **Monitorar
  pasta** para cada pasta (capítulo 2);
- **destinos (cópias)**: em **Destinos**, cadastre de novo, numa pasta
  **nova e vazia** (capítulo 5);
- **regras de retenção**: em **Configurações > Retenção e limpeza**
  (capítulo 6);
- **lembrar a senha**: se não marcou no passo 3, em **Configurações >
  Senha > Lembrar…**, para backup automático;
- **serviço**: se quiser, entregue os backups ao serviço (capítulo 4).

Se o repositório estiver num disco externo que você vai continuar usando,
pode seguir fazendo backup nele. Se você trabalhou numa cópia (passo 2),
decida qual pasta vai ser o repositório daqui para frente e guarde a
outra como reserva.
