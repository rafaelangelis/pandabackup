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
