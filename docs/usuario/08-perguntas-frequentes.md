# 8. Perguntas frequentes

## Instalação

**O Windows disse que o aplicativo é de um fornecedor desconhecido. É
vírus?**
Nesta versão o instalador ainda não tem certificado de assinatura, então
o aviso é esperado. Confira a impressão digital (SHA-256) antes de
instalar, como no capítulo [Instalar](01-instalar.md). Se ela não bater,
não instale.

**Preciso de internet?**
Só se o computador não tiver o WebView2: aí o instalador baixa. Depois de
instalado, o programa não consulta nenhum servidor por conta própria. A
rede só é usada pelos destinos que você cadastrar (pasta de rede, SFTP ou
S3).

**Por que o comando `pandabackup-cli` não funciona no terminal?**
O instalador não acrescenta o programa ao caminho de busca do Windows.
Use o caminho completo:
`& "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe"`.

## Backups

**Onde devo criar o repositório?**
Num disco diferente do que tem os seus arquivos, de preferência um disco
externo. Depois, cadastre um destino fora do computador
([Destinos](05-destinos.md)).

**Posso usar o mesmo repositório para várias pastas?**
Sim. Em **Meus backups**, clique em **Monitorar pasta** para cada pasta.
Conteúdos iguais são guardados uma vez só (deduplicação).

**Fiz um backup e ele demorou. Os próximos também vão demorar?**
O primeiro backup copia tudo. Os seguintes guardam só o que mudou.

**Fechei a janela. O backup continua?**
Só se o serviço estiver instalado e os backups tiverem sido entregues a
ele ([O serviço do Windows](04-servico.md)). Sem isso, use **Backup
agora** em **Meus backups**.

**O que é a "Fila local" no Painel?**
Alterações que o programa já percebeu nas pastas monitoradas e que ainda
não viraram backup. Elas ainda não podem ser restauradas.

**Um arquivo apareceu como "não copiado". Por quê?**
Normalmente porque outro programa estava com ele aberto, ou porque o seu
usuário não tem permissão de lê-lo. O motivo aparece ao explorar o
backup. Para arquivos em uso, ligue a **cópia de sombra** em
**Configurações > Serviço**.

**A pasta aparece como "Indisponível" ou "Disco trocado".**
"Indisponível": o programa não encontra a pasta (por exemplo, o disco foi
desligado). "Disco trocado": no lugar da pasta há um disco diferente do
cadastrado. Ligue o disco certo.

**A janela pede a senha toda hora.**
A chave não está lembrada neste computador. Vá em **Configurações >
Senha > Lembrar…**. Assim, os backups automáticos também passam a
funcionar.

**Quanto espaço os backups ocupam?**
No **Painel**, em **Tamanho e economia**, clique em **Medir economia**.

## Restaurar

**Posso restaurar por cima do arquivo original?**
Não. O programa sempre restaura numa pasta nova, para nunca estragar o que
você tem. Depois de conferir, copie o arquivo para onde quiser.

**Apaguei um arquivo sem querer. Dá para recuperar?**
Sim, se ele entrou em algum backup antes de ser apagado. Veja a aba
**Arquivos excluídos** em **Restaurar**.

**Quero uma versão de ontem de um documento.**
Em **Restaurar > Explorar um backup**, ache o arquivo e clique em
**Versões**.

**Devo marcar "Restaurar também as permissões"?**
Normalmente não. Deixe desmarcado, principalmente se o backup veio de
outro computador ou de outro usuário: senão você pode ficar sem acesso aos
arquivos.

## Senha

**Esqueci a senha.**
Use a chave de recuperação em **Configurações > Senha > Esqueci a senha >
Redefinir…**.

**Perdi a senha e a chave de recuperação.**
Infelizmente, os backups não podem mais ser abertos. Ninguém consegue
recuperar. Por isso a chave precisa ficar guardada longe do computador.

**Troquei a senha. A cópia no disco externo abre com qual?**
Com a nova, depois do próximo envio. Até lá, e em cópias antigas
guardadas, continua valendo a senha antiga.

## Serviço e segurança

**Preciso ser administrador?**
Para instalar o programa e para as ações que reduzem a proteção dos
backups (como entregar ou devolver os backups ao serviço). O Windows pede
a confirmação em cada uma. Para entregar os backups ao serviço, o
administrador que confirma precisa ser o seu próprio usuário.

**Apareceu "Atividade suspeita". Perdi os meus arquivos?**
Os backups de antes continuam guardados e nada foi apagado. Siga os
passos de [Retenção e segurança](06-retencao-e-seguranca.md#o-que-fazer).

**O alerta foi alarme falso. Como evito que se repita?**
Em **Segurança > Detecção por pasta > Sensibilidade e exceções…**,
diminua a sensibilidade ou acrescente as extensões ou subpastas que
costumam mudar muito (por exemplo, arquivos que já são cifrados ou
compactados).

**Onde vejo o que o programa fez?**
Na tela **Atividade**.

## Atualizar e desinstalar

**Como atualizo?**
Rode o instalador da versão nova. Os dados não mudam
([Atualizar e desinstalar](07-atualizar-e-desinstalar.md)).

**A desinstalação foi cancelada.**
Os backups ainda estão entregues ao serviço. Devolva-os em
**Configurações > Serviço > Devolver ao meu usuário…** e desinstale de
novo.

**Desinstalar apaga os meus backups?**
Não. Backups, catálogo, chaves e configurações nunca são apagados pela
desinstalação.

## Perdi o computador

**Comprei um computador novo (ou o antigo quebrou). Como pego os meus
arquivos?**
Siga [Perdi o computador](perdi-o-computador.md).
