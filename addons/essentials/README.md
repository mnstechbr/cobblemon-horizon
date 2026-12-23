# Essentials

As três funções são independentes e começam ligadas. Use `/cobblemonconfig` → Essentials e Essentials · Ajustes. A comparação combina as páginas dos autores e a leitura estática dos três JARs, sem executar código Java. A equivalência dos cálculos e da apresentação em jogo ainda requer validação lado a lado.

## [Capture XP 1.3.0](https://www.curseforge.com/minecraft/mc-mods/cobblemon-capture-xp)

O [projeto Java](https://github.com/timinc-cobble/cobblemon-capture-xp) anuncia XP configurável, EVs opcionais e Exp. All separado por modalidade. No Rust, `captureTeamXp` habilita o conjunto no servidor.

| Recompensa | Batalha | Campo | Padrão |
|---|---|---|---|
| Percentual de XP | `captureBattlePercent` | `captureFieldPercent` | 100, faixa de 0 a 1.000 |
| Equipe inteira | `captureBattleAll` | `captureFieldAll` | Não |
| Desmaiados | `captureBattleFainted` | `captureFieldFainted` | 1 exclui por padrão, 0 segue o jogo, 2 inclui |
| EVs | `captureBattleEvs` | `captureFieldEvs` | Não |

A captura precisa ser armazenada. O Pokémon recém-capturado fica de fora. Em batalha a recompensa aguarda a restauração da equipe. Sem Exp. All, participam os que enfrentaram o selvagem. Uma lista de participantes vazia não promove o primeiro membro da equipe a combatente. No campo vale o primeiro elegível. O port preserva Exp. Share, bônus de itens, limites de EV e a regra de desmaio. Exp. All estende a elegibilidade aos reservas, que recebem a fração de compartilhamento. Em batalha o percentual multiplica a participação antes do cálculo. No campo multiplica o resultado ainda sem arredondamento.

### Evidências do JAR NeoForge 1.8.4-1.3.0

Em `CaptureXp$CaptureXpConfig`, cada modalidade declara um multiplicador de precisão dupla e três booleanos para Exp. All, EVs e desmaiados. O construtor inicializa os dois multiplicadores em 1,0 e deixa os seis booleanos falsos. Para reproduzir esses padrões no Rust, desative as duas opções de equipe inteira e as duas de EVs e use 1 para os dois campos de desmaiados. Os dois percentuais aceitam casas decimais com ponto. Por exemplo, `75.625` representa o multiplicador `0.75625`. Configurações inteiras antigas continuam válidas.

`CaptureInBattleHandler` referencia os oponentes enfrentados e o calculador de experiência de batalha. `CaptureOutOfBattleHandler` referencia o primeiro membro, Exp. Share, Lucky Egg, o treinador original e arredondamento. O bytecode mostra a multiplicação antes de `calculate` em batalha e antes de `roundToInt` no campo. O port segue essa ordem. A integração externa com `hasExpAllFor` do Java foi substituída pelas opções do mod. A equivalência numérica em jogo ainda requer confirmação.

No método `handle` de `CaptureInBattleHandler`, os offsets 442–469 verificam participação e Exp. Share. Os offsets 548–625 calculam a fração e multiplicam antes de chamar o calculador. No campo, `CaptureOutOfBattleHandler.handle` usa a fração nos offsets 523–534, soma 1 em 582, aplica o último multiplicador em 985 e usa `roundToInt` em 986. Por isso os testes cobrem 4,99 × 0,5 → 2, 5 × 0,5 → 3 e 2,51 × 0,9 → 2. A configuração Java do multiplicador global passa por um float de 32 bits. Na captura em campo a implementação também converte o valor para 32 bits antes da multiplicação, sem alterar a precisão armazenada nem os outros modos.

## [SafePastures 1.1.2](https://www.curseforge.com/minecraft/mc-mods/cobblemon-safepastures)

Assim como no Java, `safePastures` bloqueia dano em Pokémon vinculados ao pasto e permite exceções. Preencha `pastureAllowDamage` com IDs separados por vírgula, como `minecraft:lava, minecraft:freeze`. Vazio protege contra todos os tipos que consultam o evento de invulnerabilidade. A opção `pastureUseExceptions` começa ativa para preservar as configurações existentes.

Após qualquer dano bloqueado, o próximo ciclo do servidor apaga o fogo, remove todos os efeitos ativos da entidade, recompõe o ar e zera o congelamento. Isso também remove efeitos benéficos. A rotina preserva o estado de batalha da equipe e ignora entidades recolhidas antes do ciclo seguinte, inclusive se outra criatura passar a usar o mesmo ID de entidade com um novo vínculo de pasto. A remoção é reativa, sem imunidade permanente a efeitos que não causam dano. Ainda é preciso verificar a remoção visual de partículas e se todos os tipos de dano passam pelo evento do Horizon.

No JAR Fabric 1.1.2, `PokemonEntityMixin` referencia `preventPokemonDamageInPasture`, `useBlackList`, `damageSourceBlackList` e `handleDamageEffects`. O método `handleDamageEffects` executa as quatro ações para qualquer fonte bloqueada. O offset 17 chama [method_6012, clearStatusEffects](https://maven.fabricmc.net/docs/yarn-1.21.1%2Bbuild.3/net/minecraft/entity/LivingEntity.html#clearStatusEffects()). A lista no Rust aceita apenas os IDs liberados. Para desativar as exceções mantendo a proteção, desligue `pastureUseExceptions`. Os IDs ficam salvos.

## [Catch Indicator 3.2](https://www.curseforge.com/minecraft/mc-mods/catch-indicator)

No cliente, habilite `catchIndicator` com etiquetas de nome visíveis. O registro da Pokédex controla `[+]` capturado, `[~]` visto ou `[?]` desconhecido. A sincronização inicial não dispara notificações.

- `indicatorDistance` limita as etiquetas de 1 a 64 blocos. O valor 0 tira o limite. `indicatorTargetOnly` começa ativo. Desligue para incluir outros Pokémon visíveis dentro do alcance. Apenas o alvo da mira recebe a dica de desafio. Pokémon ocultos pelo servidor continuam ocultos.
- `indicatorForms` separa formas ou usa o melhor registro da espécie. `indicatorReveal` revela nomes ocultos como `???`.
- `indicatorShiny`, `indicatorGender`, `indicatorSize` e `indicatorTraits` controlam os detalhes. Tamanho aparece após a descoberta. A coroa depende de o servidor enviar o aspecto boss, special ou alpha.
- `indicatorNotify` usa a fila existente de avisos animados com retrato ao descobrir uma forma, inclusive a primeira da espécie. Uma captura posterior da mesma forma já vista não repete o aviso.
- `indicatorStyle` escolhe o sprite de captura em ordem de 0 a 47. Os índices 0 a 5 preservam as bolas Poké, Azure, Verdant, Cherish, Luxury e Master do próprio mod. Os demais seguem a ordem alfabética dos IDs restantes e o cursor sobre o campo revela o nome da bola. `indicatorPartyBall` prefere a bola do primeiro membro da equipe da mesma espécie e usa o estilo escolhido quando não há correspondência.
- `indicatorOrder` é editado pelo botão **Editar…** da tela de configurações, com prévia: arraste uma linha ou use as setas. No arquivo, aceita elementos separados por vírgulas. O padrão é `ball,shiny,alpha,gender,size,name`. Por exemplo, `name,ball,size` coloca esses três primeiro. O port ignora repetições e completa elementos omitidos na ordem padrão.
- O JAR contém 29 arquivos de idioma. A contagem inclui variantes regionais e não garante que todas as traduções estejam completas. Os textos novos do Rust estão em português do Brasil, inglês, espanhol, russo e ucraniano, todos escritos para este port. Sprites, retratos, glifos e tamanhos ainda precisam de verificação visual.

### Evidências do JAR Fabric 3.2

A classe `CatchIndicatorClientConfig` inclui `usePartyCaughtBall` e `displayOrderPositions`. O enum `DisplayElement` identifica alfa, bola, gênero, nome, brilho e tamanho. O editor Java permite reorganizar esses elementos e usar a bola de captura da equipe. O inicializador de `SUPPORTED_STYLE_ORDER` lista variantes de bolas além dos seis arquivos de fonte numerados. A versão 3.2 contém chaves de idioma para distância, mas o método `shouldShowWorldNameplate` verifica diretamente o alvo da mira. O alcance ajustável e as etiquetas simultâneas são opções extras no Rust. No Rust, um campo de texto controla a ordem e a etiqueta desenha a bola com a textura do painel da equipe. O Java também contém integração com FancyToasts. O Rust aproveita a fila de avisos do próprio mod.

Compare a categoria da etiqueta com a do scanner para um bebê e um alfa. A etiqueta e o scanner usam o tamanho intrínseco. O servidor envia esse valor separadamente da escala visual, que recebe ajustes para bebês e alfas. Dados antigos sem o novo campo usam a escala visual até a próxima sincronização completa do Pokémon.

## Testes

A suíte Rust cobre cálculo de XP, EV, exclusão do capturado, envio ao PC, vínculo de pasto, exceções por tipo, conhecimento por forma e deduplicação de descobertas, ordem personalizada, seleção da bola de captura, distância das etiquetas, configuração de XP decimal e ativação da lista de exceções. O roteiro em jogo inclui capturar dentro e fora da batalha, conferir XP e EV antes e depois, testar lava, afogamento, gelo, cacto e recolhimento no pasto, depois observar uma forma inédita, capturá-la e reconectar. Confira também o comportamento com as opções desligadas.

Para testar as etiquetas, coloque dois Pokémon a distâncias diferentes. Alterne a mira e a opção de alvo único, varie o alcance e confira se apenas o alvo pode exibir a dica de desafio. Verifique o custo em áreas com muitos Pokémon.

### Casos de regressão dos três módulos

| Módulo | Verificação automatizada | Validação em jogo que exige sessão própria |
|---|---|---|
| Capture XP | Contra um Pidgey nível 5 no campo, o primeiro membro está desmaiado e fica sem prêmio. O seguinte recebe 8 EVs de Ataque do Power Bracer e 1 de Velocidade. A reserva com Exp. Share recebe 1 de Velocidade. O capturado fica sem prêmio. O teste compara a XP de cada um após salvar e reler o JSON. Em batalha há um participante duplicado e limites de 252 por atributo e 510 no total. | Medir XP e EV antes e depois da captura nos dois modos, inclusive ao enviar para o PC. |
| SafePastures | A limpeza diferida, a remoção e a recuperação fora da área conferem se a entidade ainda tem as marcas do pasto e do vínculo. Um ID de execução reutilizado sozinho não autoriza essas ações. | Conferir fogo, efeitos, congelamento e ar no tick seguinte ao dano. Repetir com exceções ligadas e desligadas. |
| Catch Indicator | Dois conjuntos de dados de jogadores diferentes recebem atualizações de Rattata. A forma Alola gera um aviso novo. Repetição, sincronização completa e reconexão não geram avisos indevidos. | Observar rótulos e notificações de dois clientes simultâneos e conferir tamanhos, glifos e bolas. |

O teste de dois conjuntos de dados roda em memória. Ele não mede a entrega dos pacotes pela rede.

### Verificação das placas

O ícone acima da entidade usa miniaturas próprias de 12 × 12 em texturas dinâmicas do Horizon. A equipe e o inventário conservam as ilustrações usuais. A ordem dos 48 estilos foi preservada. O teste `plate_styles_have_distinct_visible_icons_and_clear_corners` verifica que os ícones são distintos, com centro visível e cantos transparentes.
