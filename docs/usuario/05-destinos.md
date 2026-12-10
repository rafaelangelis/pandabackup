# 5. Destinos: cópias em outros lugares

Um **destino** recebe uma cópia do repositório. A cópia vai **já
cifrada**: quem tiver acesso ao destino vê só arquivos embaralhados, sem a
sua senha.

Ter uma cópia fora do computador protege contra a perda do disco, roubo,
incêndio e ransomware. A regra de ouro: **pelo menos uma cópia fora deste
computador**.

## Os tipos de destino

| Tipo | Exemplo | Protege contra | Não protege contra |
|---|---|---|---|
| **Pasta** num disco externo ou pendrive | `F:\PandaCopia` | Defeito no disco do repositório. Se o disco ficar guardado desligado e longe, também contra roubo, incêndio e ransomware. | Enquanto está ligado ao computador, um programa malicioso pode apagar a cópia. |
| **Pasta** de rede (servidor ou NAS da empresa) | `\\servidor\backup\pc1` | Defeito ou perda do computador e do disco. | Quem tem acesso à pasta compartilhada pode apagar ou alterar a cópia. |
| **Servidor SFTP** | `usuario@servidor:22/backups/pc1` | Defeito, perda ou roubo do computador; desastre no local, se o servidor estiver em outro lugar. | Quem controla o servidor pode apagar a cópia. O programa percebe na conferência, mas não impede. |
| **Bucket S3** (armazenamento na nuvem compatível com S3) | `https://s3.us-east-1.amazonaws.com/meu-bucket/pc1` | Defeito, perda ou roubo do computador; desastre no local. | Sem a opção imutável, quem tiver a chave de acesso pode gravar por cima. |
| **Bucket S3 imutável** | o mesmo, com Object Lock | Tudo acima e também um ataque que use a chave guardada no computador: dentro do prazo, ninguém apaga nem troca o que já foi enviado. | Quem controla a conta do bucket. |

Nenhuma cópia é apagada pela retenção do repositório (capítulo 6): o que
sai do repositório continua na cópia.

## Cadastrar um destino

Antes, crie o repositório (capítulo 2).

1. No menu, clique em **Destinos**.
2. Clique em **Novo destino**.
3. Em **Repositório**, escolha qual repositório vai ser copiado.
4. Em **Tipo**, escolha **Pasta**, **Servidor SFTP** ou **Bucket S3**.
5. Preencha os campos (veja abaixo).
6. Clique em **Cadastrar**.

O cadastro confere o acesso na hora e guarda a senha do destino protegida
pelo Windows. **Nada é enviado ainda**: o envio é o passo seguinte.

### Pasta (disco externo, pendrive ou rede)

- **Pasta da cópia**: clique em **Escolher…** e escolha uma pasta vazia.
  Pode ser num disco externo, num pendrive ou numa pasta de rede
  (`\\servidor\pasta`).
- Na pasta de rede, vale o login do Windows. O programa não guarda senha
  da rede.

> **Importante:** depois que os backups foram entregues ao serviço
> (capítulo 4), uma cópia em pasta de rede só pode ser cadastrada por um
> administrador, pela linha de comando, informando um usuário da pasta
> compartilhada (opção `--usuario-rede`). Use sempre o caminho
> `\\servidor\pasta`, não uma letra de unidade mapeada.

### Servidor SFTP

- **Endereço**: no formato `usuario@servidor:porta/pasta`, por exemplo
  `usuario@servidor:22/backups/pc1`. A pasta no servidor precisa estar
  vazia ou ainda não existir.
- **Impressão digital do servidor**: começa com `SHA256:`. Ela confirma
  que você está falando com o servidor certo. **Peça ao administrador do
  servidor.** Se não bater, o programa recusa.
- **Arquivo de chave SSH** (opcional): se você entra no servidor com uma
  chave SSH (do tipo ed25519), escolha o arquivo dela. Sem chave, o
  programa usa a senha.
- **Senha do servidor** (ou **Frase da chave**, se escolheu uma chave com
  frase).

Se a impressão digital do servidor mudar depois (por exemplo, o servidor
foi trocado), o programa para de enviar, conferir e baixar até alguém
confirmar a chave nova. Fale com o administrador do servidor antes.

### Bucket S3

- **Endereço do bucket**: começa com `https://`, por exemplo
  `https://s3.us-east-1.amazonaws.com/meu-bucket/pc1`. A pasta dentro do
  bucket precisa estar vazia.
- **Região**: por exemplo `us-east-1` ou `sa-east-1` (o provedor informa).
- **Chave de acesso** e **Segredo da chave de acesso**: criados no painel
  do provedor.
- **Imutável por quantos dias** (opcional): veja a seção seguinte.

Recomendações para o S3:

- Crie uma chave de acesso **só para este backup**, que só possa ler,
  gravar e listar naquele bucket, **sem permissão de apagar**.
- Ligue o **versionamento** do bucket. Assim, nem quem roubar a chave
  consegue destruir as versões anteriores.

### S3 imutável

Preencha **Imutável por quantos dias** para que cada arquivo enviado fique
travado por esse número de dias. Durante o prazo, o próprio provedor
recusa apagar ou trocar o arquivo, mesmo com a chave do programa.

Para funcionar:

- o **dono do bucket** precisa ligar no provedor o **versionamento** e o
  **Object Lock**, com retenção padrão de **pelo menos** o número de dias
  que você digitar. O PANDA BACKUP nunca muda a configuração do bucket;
- a chave de acesso precisa ter permissão de estender a trava
  (`s3:PutObjectRetention`).

No cadastro, o programa **testa** a trava de verdade. Se ela não
funcionar, o destino não é cadastrado. Os envios seguintes renovam a trava
dos arquivos já enviados.

## Enviar e conferir

Na tela **Destinos**, cada destino mostra o estado do último envio:
**Em dia**, **Desatualizado**, **Nunca enviado** ou **Último envio
falhou**, e quantos backups a cópia tem.

- **Enviar agora**: envia o que falta. Se o envio for interrompido, o
  próximo continua de onde parou. Não pede a senha (os arquivos já vão
  cifrados).
- **Conferir**: relê cada arquivo da cópia e confere se está inteiro, sem
  senha.
- **Conferir completo**: abre a cópia com a senha e decifra tudo. Prova
  que dá para restaurar dela. Para SFTP e S3, a cópia é baixada inteira
  antes: o programa pede uma **pasta local vazia** (com espaço para a
  cópia inteira); cancelar a escolha não faz nada.
- Ícone da **lixeira**: **Remover cadastro**. Remove só o cadastro e a
  senha guardada. **A cópia que já está no destino não é apagada.**

Com os backups entregues ao serviço, o envio e as conferências rodam
sozinhos (capítulo 4, tarefas automáticas).

Se uma conferência achar problema, a tela diz quantos arquivos estão
danificados. Envie de novo; se continuar, troque o destino.

## Restaurar de uma cópia

Se o repositório original se perdeu ou estragou, restaure da cópia: na
janela **Restaurar**, escolha a cópia em **Restaurar de** (capítulo 3). Se
você perdeu o computador inteiro, veja
[Perdi o computador](perdi-o-computador.md).

## Trocou a senha do repositório?

A senha nova chega à cópia no **próximo envio**. Até lá, a cópia continua
abrindo com a senha antiga. Uma cópia antiga guardada (por exemplo, um
disco externo que ficou na gaveta) continua abrindo com a senha antiga.

## Pela linha de comando (alternativa avançada)

```powershell
& "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe" destino listar
& "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe" destino enviar F:\PandaCopia
& "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe" destino verificar F:\PandaCopia --completo
```

Conferência completa de uma cópia SFTP ou S3 (troque `<destino>` pelo
identificador mostrado em `destino listar`; a pasta local precisa estar
vazia, ainda não existir ou ser de um download anterior da mesma cópia):

```powershell
& "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe" destino verificar <destino> --completo --baixar-em D:\Conferencia
```

Outros comandos úteis: `destino confiar <destino>` (o servidor SFTP trocou
de chave e o administrador confirmou), `destino senha <destino>` (a senha
do servidor ou o segredo do S3 mudou), `destino historico <destino>`
(S3 com versões: mostra o que foi gravado por cima ou apagado na cópia, e
quando).
