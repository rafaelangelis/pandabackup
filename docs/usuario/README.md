# Manual do usuário do PANDA BACKUP

O PANDA BACKUP é um programa de backup para Windows 10 e 11. Ele guarda
cópias dos seus arquivos num **repositório**: uma pasta cifrada (protegida
por senha), de preferência num disco diferente do que tem os originais.
Cada backup fica guardado como uma versão que você pode abrir e restaurar
depois. O programa pode acompanhar as suas pastas e fazer backup sozinho
a cada alteração. Ele também manda cópias do repositório para outros
lugares (outro disco, pasta de rede, servidor SFTP ou armazenamento S3) e
avisa quando percebe algo parecido com um ataque de ransomware (programa
que embaralha os seus arquivos e pede resgate). Restaurar nunca apaga nem
sobrescreve nada: os arquivos voltam sempre numa pasta nova, conferidos um
a um.

> **Importante:** a criptografia do PANDA BACKUP ainda não foi auditada
> por especialistas independentes. Mantenha sempre outra cópia dos seus
> dados importantes. O programa mostra este aviso na tela de boas-vindas
> e ao criar um repositório; a linha de comando mostra o equivalente a
> cada gravação.

## Capítulos

1. [Instalar](01-instalar.md): requisitos, o aviso do Windows
   (SmartScreen), como conferir o instalador e a pergunta sobre o
   serviço.
2. [O primeiro backup](02-primeiro-backup.md): criar o repositório,
   guardar a chave de recuperação, escolher as pastas e fazer o primeiro
   backup.
3. [Restaurar](03-restaurar.md): trazer de volta um arquivo, uma pasta ou
   tudo, e conferir o resultado.
4. [O serviço do Windows](04-servico.md): backup automático,
   entregar os backups ao serviço e devolver, ícone da bandeja.
5. [Destinos (cópias em outros lugares)](05-destinos.md): disco externo,
   pasta de rede, SFTP e S3, e o que cada um protege.
6. [Retenção e segurança](06-retencao-e-seguranca.md): quanto tempo os
   backups ficam, avisos de possível ransomware, senha e chave de
   recuperação, e o que nunca fazer.
7. [Atualizar e desinstalar](07-atualizar-e-desinstalar.md): como
   atualizar, o que a desinstalação faz e onde os dados ficam.
8. [Perguntas frequentes](08-perguntas-frequentes.md).

Caso especial: [Perdi o computador](perdi-o-computador.md): como
recuperar tudo em outro computador.

## Palavras que aparecem no manual

- **Repositório:** a pasta cifrada onde os backups ficam guardados.
- **Backup (ou snapshot):** um ponto de recuperação: como uma pasta estava
  num determinado momento. A tela também chama cada um de "versão".
- **Versão de um arquivo:** o conteúdo de um arquivo num determinado
  backup.
- **Catálogo:** um pequeno banco de dados cifrado, no seu usuário do
  Windows, que lembra quais repositórios, pastas e destinos você
  cadastrou. Ele não guarda os seus arquivos; quem guarda é o
  repositório.
- **Destino (ou cópia):** outro lugar que recebe uma cópia do repositório.
- **Chave de recuperação:** um código longo, mostrado uma única vez, que
  abre o repositório se você esquecer a senha.
- **Serviço:** a parte do programa que roda em segundo plano no Windows,
  mesmo com a janela fechada.
- **Deduplicação:** quando um mesmo conteúdo aparece várias vezes, ele é
  guardado uma vez só.

## Sobre a linha de comando

Quase tudo se faz pela janela do programa. Alguns casos especiais (por
exemplo, recuperar tudo em outro computador) usam a **linha de comando**,
um programa que se usa digitando comandos. Ele fica em:

```
C:\Program Files\PANDA BACKUP\pandabackup-cli.exe
```

O instalador não deixa esse programa "conhecido" pelo Windows. Por isso,
sempre digite o caminho completo, entre aspas. No PowerShell, comece a
linha com `&`:

```powershell
& "C:\Program Files\PANDA BACKUP\pandabackup-cli.exe" --help
```
