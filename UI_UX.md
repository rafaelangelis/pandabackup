# UI/UX --- Interface premium

## 1. Direção visual

Aplicativo premium, moderno, profissional e discreto. Menu lateral,
hierarquia clara, cartões com contraste, gráficos legíveis e animações
funcionais. Não copiar marcas ou interfaces proprietárias.

## 2. Temas

-   Escuro: fundo azul-marinho/grafite, superfícies diferenciadas, texto
    de alto contraste e acentos azuis.
-   Claro: fundo claro, menu lateral escuro, cartões bem separados e
    acentos azuis.
-   Persistir preferência por usuário.
-   Respeitar contraste e acessibilidade.

## 3. Navegação

-   Dashboard
-   Meus backups
-   Linha do tempo
-   Explorador
-   Restauração
-   Destinos
-   Segurança
-   Relatórios
-   Configurações

## 4. Dashboard

Mostrar dados reais: - estado do serviço; - perfis ativos; - pastas
monitoradas; - último snapshot confirmado; - versões capturadas; - bytes
lógicos; - bytes físicos; - economia por deduplicação; - economia por
compressão; - fila local/remota; - alertas e falhas.

Não somar deduplicação e compressão de modo enganoso. Explicar como cada
indicador é calculado.

## 5. Estados de operação

Representar claramente: - monitorando; - evento recebido; - aguardando
estabilidade; - capturando; - fragmentando; - deduplicando; -
comprimindo; - criptografando; - gravando; - verificando; - enviando; -
concluído; - degradado; - falhou; - pausado.

## 6. Timeline

Filtrar por arquivo, pasta, perfil, data e estado. Exibir apenas versões
comprometidas como restauráveis. Mostrar eventos não capturados
separadamente. Permitir comparar metadados e, quando aplicável,
conteúdo.

## 7. Animações

-   Transições suaves.
-   Progresso real.
-   Gráficos animados sem distorcer valores.
-   Brilho discreto em status relevantes.
-   Não animar excessivamente.
-   Respeitar `prefers-reduced-motion`.
-   Preferência de intensidade e duração.
-   Nunca atrasar ação crítica ou esconder erros.

## 8. Acessibilidade

Navegação por teclado, foco visível, labels, contraste, escalonamento de
fonte e mensagens de erro compreensíveis. Interface inicial em pt-BR,
preparada para internacionalização.

## 9. Estado da implementação (Fase 12a, ADR-028)

-   Menu lateral com as telas que existem: Painel, Meus backups, Destinos
    e Aparência. Linha do tempo, explorador e restauração entram na 12b;
    segurança, relatórios e configurações na 12c.
-   Painel: serviço, pastas monitoradas, último backup confirmado,
    versões guardadas, fila local (alterações esperando backup), cópias
    desatualizadas (destino com menos snapshots que o repositório) e
    alertas de segurança. Cada indicador explica como é calculado
    (dica). Tamanho e economia só depois de "Medir economia" (lê o
    repositório): soma das versões, conteúdo único e gravado, em barras
    na mesma escala a partir do zero; deduplicação e compressão
    separadas, cada uma sobre a sua base, e a compressão negativa
    explicada. Sem medir: "não medido".
-   Progresso real: com total, barra proporcional; sem total (backup),
    contagem que sobe e barra indeterminada, nunca porcentagem
    inventada.
-   Animações: Seguir o sistema (respeita `prefers-reduced-motion`),
    Normal, Discreta, Sem animações. Nenhuma animação atrasa ação ou
    esconde erro; brilho discreto só em indicador de erro.
-   Ícones e gráfico desenhados à mão em SVG (sem bibliotecas).
-   Ações destrutivas (parar de monitorar, remover destino) pedem
    confirmação e dizem o que **não** é apagado.


## 10. Restaurar (Fase 12b, ADR-029)

-   Menu: Painel, Meus backups, **Restaurar**, Destinos, Aparência.
-   Três abas: Linha do tempo (cada backup com o resumo "3 novos · 1
    alterado", lista das mudanças, "Explorar" e "Restaurar tudo"; aviso
    de alterações ainda sem backup), Explorar um backup (escolher o
    backup pela data, navegar pelas pastas com trilha clicável, tamanho e
    data; nas pastas, quantos arquivos e bytes há dentro; o que não foi
    copiado naquela pasta e por quê; "Versões" de cada arquivo) e
    Arquivos excluídos (última versão guardada de cada um).
-   Janela Restaurar: onde criar a pasta nova (seletor) e o nome
    (sugestão "Restaurado AAAA-MM-DD HHhMM"; nome inválido no Windows
    explicado na hora), de onde restaurar (repositório ou uma cópia;
    SFTP pede onde baixar), o caminho final mostrado antes de confirmar,
    progresso real e resultado (arquivos, pastas e bytes conferidos;
    avisos de itens não copiados, de versão anterior e de datas ou
    atributos que não voltaram).
-   A senha é pedida uma vez por repositório enquanto a tela está
    aberta.

## 11. Configurações (Fase 12c1, ADR-030)

-   Menu: Painel, Meus backups, Restaurar, Destinos, **Configurações**,
    Aparência.
-   Quatro abas. **Tarefas automáticas**: cada tarefa com o que faz, "a
    cada 1 dia" ou "desligada", a última vez e o resultado; "Mudar…"
    (número e unidade; ligar, salvar, desligar) e "Rodar agora" com
    progresso. Aviso de que só rodam sozinhas pelo serviço.
    **Retenção e limpeza**: as regras em frases ("Um por mês, de 12
    meses"; o mais recente de cada pasta sempre fica), o período de
    segurança, "Usar a sugestão", prévia com a tabela Fica/Sai e o porquê
    e quanto espaço volta; marcar pede confirmação e explica que continua
    restaurável; marcados com "Desfazer a marca"; "Limpar agora…" mostra
    o que sai e só apaga depois de "não tem volta". **Senha**: trocar,
    esqueci a senha (chave de recuperação), lembrar e esquecer neste
    computador, cada um com o que significa. **Serviço**: estado,
    instalar, entregar os backups, devolver, desinstalar (só depois de
    devolver) e cópia de sombra.
-   Ação que exige administrador: a tela explica ("reduz a proteção ou o
    histórico") e pergunta antes; o Windows confirma; recusar não faz
    nada e diz isso.
