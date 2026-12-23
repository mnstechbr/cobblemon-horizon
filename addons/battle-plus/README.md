# Battle+

As três opções usam a mesma interface de batalha. O servidor controla `battleExtras` e `catchRateDisplay`. Cada jogador controla `moveInspector`. Todas começam ligadas. O painel de batalha reserva espaço para retratos, mensagens e botões. Abaixo de 294 unidades de largura ou sem espaço vertical para uma linha, ele fica oculto. Em telas pequenas, role à esquerda do histórico para acessar as linhas adicionais.

## Comparação com as descrições dos autores

A comparação considera as funções anunciadas nas páginas abaixo. Não houve execução paralela de um cliente Java.

### [Cobblemon Battle Extras 1.13.47](https://www.curseforge.com/minecraft/mc-mods/cobblemon-battle-extras)

Em Rust há contadores de turnos, clima, terreno, salas, barreiras, vento favorável e camadas de armadilhas por equipe. O tempo mostrado conta os turnos decorridos para preservar a duração oculta de efeitos. Na troca, passe o cursor sobre um membro da equipe para ver velocidade sem modificadores de batalha, habilidade e golpes. Os dados privados são removidos para espectadores. Usa os modos selvagem, treinador e PvP existentes. O histórico padrão do mod já oferece rolagem e expansão. A inspeção de golpes abaixo evita dois painéis concorrentes.

No menu de ações ou golpes, passe o mouse sobre o retrato ou a barra de vida do adversário. A ficha cinza aparece abaixo das barras dos adversários e fecha ao sair. Em duplas, os ícones de tipo ficam junto à barra selecionada. Os 18 ícones seguem a mesma ordem. Fraquezas aparecem em cor com 2× ou 4× e os outros tipos ficam escurecidos. Os campos de habilidade, item e quatro movimentos usam `???` até o protocolo revelar a informação. O atalho B foi removido. A consulta não ocupa o espaço dos golpes.

O histórico integrado do Battle+ usa um separador por turno, identifica quem agiu e diferencia aliados em verde, inimigos em vermelho e golpes em roxo. A seta no canto inferior direito expande o quadro. O turno fica apenas no histórico. Passe o cursor sobre ele para consultar os efeitos ativos. A ficha mantém a largura da barra do adversário em unidades da interface, inclusive na versão compacta. Com Battle+ desligado, permanece a apresentação padrão.

A troca limpa estágios e efeitos temporários. O servidor guarda golpes revelados, item, habilidade e teracristalização para o retorno do mesmo combatente, inclusive em outra posição. Não há identificação privada dos adversários nesse resumo.

A comparação considera alterações de tipo comunicadas por `typechange` e teracristalização de tipos convencionais durante a presença atual. Formas especiais, transformações, tipo Stellar e regras condicionais de golpes ainda precisam de verificação. O painel mostra 17 efeitos temporários reconhecidos, habilidades e itens comunicados pelo protocolo público. O histórico inclui a variação arredondada de vida. Permanecem diferenças em placas 3D, temas, links, integração com Battle Tower, controles externos e regras de habilidades que são copiadas ou suprimidas.

### Estimativas de dano

Ao inspecionar um ataque, o painel estima o intervalo de dano de um acerto sem crítico e a parcela das 16 rolagens que causariam nocaute. A chance é condicional ao acerto. Para comparar reservas, passe o cursor sobre a troca. A interface escolhe o golpe revelado de maior dano máximo de cada rival e usa os atributos reais do reserva. Não aparece estimativa se nenhum ataque compatível foi revelado.

O cálculo usa os atributos da equipe do jogador e uma referência neutra para os do rival, com 31 IVs e 0 EVs. Considera tipos, bônus pelo tipo do usuário, estágios públicos, queimadura, sol, chuva, neve, areia, barreiras e alguns golpes condicionais. Omite ataques de estado, sem poder e vários casos de poder variável. Não inclui todos os efeitos de itens, habilidades, terreno e golpes múltiplos. A estimativa da troca desconta os danos de Stealth Rock e Spikes e verifica botas, imunidades e levitação. Os controles locais são `moveDamagePreview`, `switchDamagePreview` e `battlePanelOpacity` (20 a 100).

### [Cobblemon Catch Rate Display 2.12.11](https://www.curseforge.com/minecraft/mc-mods/cobblemon-catch-rate-display)

Com `battleExtras` ligado no servidor, cada jogador ajusta na tela de configurações: `battlePopupSeconds` (aviso de habilidade, 0 desliga), `battleTeamCount`, `battleSkin` (visual próprio de botões, blocos e registro), `battleEffectIcons` (ícones de confusão, Leech Seed e outros), `battleGimmickTracker`, `battleSpeedRange`, `battleSwitchHint`, `battleStandbyOpacity`, `battleLogExpanded`, `battleLogChat`, `battleLogFile` (salva em `horizon-mod-data` no fim da batalha) e `battleInstantForfeit`, que vale só contra treinadores do jogo. O servidor controla `battleInstantRun` e `battleAnimationSpeed` (100 a 400%). `battlePlates` põe uma placa sobre cada Pokémon em batalha (0 desliga, 1 completa, 2 compacta, 3 só o nome) e `battlePlateBrightness` ajusta o brilho. `battleXpSummary` mostra por seis segundos o XP ganho. `battleNavigation` permite usar os menus com controle ou setas; mexer o mouse volta ao ponteiro. A velocidade do rival é uma faixa calculada por espécie e nível, sem dados ocultos.

Com uma bola na mão e fora de batalha, o teclado numérico posiciona o painel: 4, 6, 8 e 2 movem, 5 troca o canto e 0 redefine. Essas teclas, além de K e G, podem ser trocadas em Controles. `captureHideUnknown` troca a chance por "???" enquanto a espécie não foi vista na sua Pokédex.

Segure uma bola na mão principal. Em batalha selvagem, segure **G** ou passe o cursor em **Capturar** para consultar a estimativa e ver até seis alternativas disponíveis no inventário por padrão, por ordem de chance. **K** oculta ou restaura as chances. O atalho cede prioridade às teclas de depuração habilitadas e à tecla de envio da equipe. Fora da batalha, mire num selvagem com uma bola na mão. O servidor confirma a mira e a bola antes de responder. A resposta expira e só é exibida enquanto bola e alvo coincidirem.

As 48 bolas registradas usam as mesmas fórmulas da captura, com vida, estado, turno, condições especiais e captura crítica. Mudanças antes do impacto podem alterar o resultado. Diferentemente da implementação Java puramente local, esta versão usa dados do servidor e requer a opção ativada nele. Segure G também fora do combate para comparar o inventário. A comparação de campo só é solicitada enquanto G está pressionada. Os fatores exibidos são bola, PS, estado, nível, campo e probabilidade de ativar a captura crítica. Uma bola garantida dispensa os fatores. Configure `captureBreakdown`, `captureComparisons` (1 a 48), `captureAnchor` (0 centro, 1 e 2 alto, 3 e 4 baixo, esquerda antes da direita) e `captureOffsetX/Y`. A lista fora da batalha é limitada ao espaço disponível. O painel explica a condição de 17 bolas especiais. Faltam integração com bolas externas e o conjunto completo de traduções.

### [Cobblemon Move Inspector 1.3.1](https://www.curseforge.com/minecraft/mc-mods/cobblemon-move-inspector)

Segure G com o cursor sobre um golpe. Sem a tecla, nenhuma caixa de detalhes aparece na batalha, nem na troca de Pokémon. O painel mostra descrição, poder, precisão ajustada pelos estágios públicos de precisão e evasão, tipo, PP e percentuais de efeitos secundários disponíveis. A prioridade e a chance básica de crítico usam os valores da tabela de golpes e da rolagem de geração 9 do motor Showdown integrado. Os casos especiais estão em `src/implementation/extra_roll.rs` e precisam de revisão quando a tabela mudar. Para ataques, mostra o multiplicador por adversário com a tabela da IA. A forma base é usada quando não há uma mudança pública de tipo registrada pelo Battle Extras. Golpes de estado não mostram multiplicador. O Java anuncia suporte a tipos personalizados. A tabela Rust cobre os 18 tipos nativos. Habilidades, itens e demais modificadores podem mudar o resultado. Os percentuais não são uma previsão do dano final.

## Verificação

Os testes em `src/implementation/extras.rs` e Core `src/capture.rs` exercitam clima, terrenos, salas, barreiras, armadilhas, imunidade, tipos duplos, arredondamento, inventário, captura crítica e bolas condicionais. Os nomes das 48 bolas foram conferidos nos arquivos de idioma em inglês e português brasileiro.

Para validar em jogo, confira uma captura dentro e outra fora de batalha, mude de bola e alvo, verifique o estoque com G e a alternância com K. Compare o primeiro turno com o décimo e confira se o painel desaparece em uma troca de alvo. Em treino ou PvP, teste troca, golpe de estado, imunidade, barreiras dos dois lados e remoção de armadilhas. Confirme com um espectador que ele não recebe dados de estoque ou de equipe.

## Evidência da inspeção dos JARs

Foram lidos os manifestos e os nomes das classes diretamente nos arquivos compactados. Nenhum JAR foi executado. A existência de uma classe identifica uma área da implementação Java, mas não comprova seu comportamento em jogo.

| Arquivo e versão declarada | Exemplos de classes | Diferença relevante no Rust |
|---|---|---|
| `cobblemon-battle-extras-fabric-1.13.47.jar`, Fabric 1.13.47 | `StatStageRenderer`, `CritChanceCache`, `MoveDamagePreviewCalculator`, `RevealedBattleInfo`, `BattleLogScreen` | O Rust preserva golpes revelados após trocas e mostra estágios e crítico base. A estimativa de dano é aproximada e o histórico de golpes é limitado aos quatro mais recentes por combatente. |
| `catchrate-display-neoforge-2.12.11.jar`, NeoForge 2.12.11 | `BallComparisonCalculator`, `CatchRatePredictionReliability`, `CatchRateBallRegistry`, `CatchRateModifierRegistry`, `CobbleCuisineCompat` | A comparação usa o catálogo interno de bolas. Faltam extensões externas e indicador de confiabilidade equivalente. |
| `CobblemonMoveInspector-fabric-1.3.1.jar`, Fabric 1.3.1 | `GraalTypeChartGetter`, `MoveEffectivenessLookup`, `BattleMoveSelectionGUIMixin` | O painel Rust usa a tabela fixa de tipos do motor de batalha. |

### Proteções e testes de regressão

- `compact_layout_preserves_tiles_and_controls` verifica a altura disponível para a lista em batalhas simples e múltiplas. Em 320 × 180, com um aliado, o limite é de cinco linhas no total.
- `odds_shortcut_respects_chat_and_registered_keys` verifica as condições em que o atalho pode ser acionado.
- `spectator_has_no_trainer_details` verifica que o pacote de espectador descarta estimativas, ações pendentes e detalhes de troca, preservando o turno e a fração de vida pública.
- A desconexão limpa o estado da batalha, a última estimativa de campo e a fila de ações do cliente.

- `public_slots_do_not_expose_identifiers_or_keep_switch_state` verifica estágios, troca e ausência de identificadores privados no painel.
- `public_type_changes_affect_preview_and_tera_has_precedence` verifica a eficácia após mudança e restauração dos tipos e teracristalização.
- `gen9_base_priorities_and_critical_rates` cobre exemplos de prioridades e chances básicas de crítico.

### Pontos de regressão para a validação em jogo

- Em 320 × 180 unidades, exiba uma bola na mão, seis alternativas e o turno apenas no histórico. Confira se a lista preserva o retrato e o estado do aliado. Repita em duplas e triplas.
- Com teclas de depuração habilitadas, confira o atalho K do editor de retratos. Digitar no chat também não deve alternar o HUD de captura.
- Ao sair de um mundo com a prévia ativa, abra outro mundo com uma bola na mão. Confirme que a estimativa antiga não reaparece.
- A revisão de `wild::send_state`, `wild::send_spectators` e `pvp::state_for` encontrou separação entre os dados do treinador e os do espectador. Ainda é necessário confirmar o comportamento em duas sessões.
