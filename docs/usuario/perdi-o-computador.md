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

**Servidor SFTP ou bucket S3:** o PANDA BACKUP só baixa uma cópia que
esteja cadastrada no computador, e o cadastro ficou no computador
antigo. Neste caso, copie a pasta inteira da cópia (com tudo o que estiver
dentro) do servidor ou do bucket para uma pasta deste computador, usando
um programa de transferência de arquivos ou a ferramenta do seu provedor.
A pasta da cópia tem o mesmo conteúdo de um repositório. Se precisar de
ajuda, peça ao administrador do servidor ou a um técnico.

> **Importante:** se houve um ataque e o bucket S3 tem versões, peça para
> baixar os arquivos **como eram antes do ataque**.

## Passo 3: apresentar o repositório ao programa

Este passo usa a **linha de comando**, porque a janela ainda não tem um
botão para abrir um repositório que já existe.

1. Abra o menu Iniciar, digite **PowerShell** e abra o **Windows
   PowerShell** (não precisa ser como administrador).
2. Digite o comando abaixo, trocando `F:\PandaRepositorio` pelo caminho
   do seu repositório, e aperte Enter:

   ```powershell
   & "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe" catalog sync F:\PandaRepositorio
   ```

3. O programa pede **Senha do repositório**. Digite a senha (as letras não
   aparecem enquanto você digita) e aperte Enter.

   **Só tem a chave de recuperação?** Use este comando no lugar do
   anterior. Ele pede **Chave de recuperação**:

   ```powershell
   & "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe" --chave-recuperacao catalog sync F:\PandaRepositorio
   ```

4. No fim aparece uma linha começando com **Sincronização:**, com quantos
   backups foram encontrados. Pronto: o repositório agora está no
   catálogo deste computador.

## Passo 4: definir uma senha nova (só se você usou a chave de recuperação)

A janela do programa pede a **senha**. Se você não lembra a senha:

1. Abra o PANDA BACKUP e vá em **Configurações > Senha**.
2. Em **Esqueci a senha**, clique em **Redefinir…**.
3. Em **Chave de recuperação**, digite a chave. Em **Senha nova** e
   **Repita a senha nova**, digite a senha nova (pelo menos 10
   caracteres).
4. Clique em **Definir a senha nova**.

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
- **lembrar a senha**: em **Configurações > Senha > Lembrar…**, se quiser
  backup automático;
- **serviço**: se quiser, entregue os backups ao serviço (capítulo 4).

Se o repositório estiver num disco externo que você vai continuar usando,
pode seguir fazendo backup nele. Se você trabalhou numa cópia (passo 2),
decida qual pasta vai ser o repositório daqui para frente e guarde a
outra como reserva.
