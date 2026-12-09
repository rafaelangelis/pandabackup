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
-   Manifest v4 (ADR-032): caixa "Restaurar também as permissões"
    (só ao restaurar de um backup, não numa versão de arquivo),
    **desmarcada**; o texto embaixo muda ao marcar e explica o risco de
    ficar sem acesso (R115). O resultado conta as informações extra que
    voltaram (fluxos, "baixado da internet"), os nomes refeitos como
    hard link, as permissões aplicadas (e onde o dono ficou sendo o
    usuário) e avisa quando o backup tinha permissões que não foram
    aplicadas.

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

## 12. Segurança e Atividade (Fase 12c2, ADR-031)

-   Menu: Painel, Meus backups, Restaurar, Destinos, **Segurança**,
    **Atividade**, Configurações, Aparência.
-   **Segurança**: sem nada aberto, "Tudo certo" e o que a detecção faz.
    Com alerta: cartão vermelho com o título ("Atividade suspeita em
    <pasta>" ou "Repositório alterado"), quando, os motivos, "N de M
    arquivos lidos pareciam suspeitos", o que já foi feito (pasta
    pausada, nada apagado, exclusões congeladas), "Ver os exemplos"
    (por sinal, rolagem própria) e o último backup bom. Ações:
    "Restaurar a versão de antes…" (abre Restaurar nesse backup, com um
    aviso em cima), "Foi eu…" e "É ataque…" (digitar o nome da pasta).
    Depois: pastas pausadas ("Retomar…"), exclusões dos repositórios
    (congelar/descongelar), detecção por pasta (sensibilidade com
    explicação de cada nível; exceções como etiquetas que dá para tirar
    e desfazer; campos para acrescentar, conferidos enquanto digita) e
    alertas já decididos.
-   **Atividade**: exportar (opção de caminhos desmarcada, aviso e
    confirmação quando marcada; mensagem clara se o arquivo já existe) e
    a tabela de eventos (quando, o quê, resultado, detalhes) com filtro
    por tipo e "só falhas", contando "N de M eventos".
-   Painel: aviso do resumo com o título e "Ver e decidir"; cartão de
    alertas com "Abrir a tela Segurança".
-   Acessibilidade e animações (revisão): todas as telas passam no
    axe-core; foco preso nas janelas e devolvido ao botão de origem;
    contraste AA nos dois temas (botão vermelho do tema escuro com texto
    escuro); "Discreta" sem brilho piscando sem parar.
