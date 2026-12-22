# League

Ative `trainerLeague` no servidor. Use `/cobbleleague` para consultar a próxima etapa, nível, formato de batalha, tamanho da equipe e coordenadas do adversário se estiver carregado a até 64 blocos. Interaja com o treinador para iniciar a luta. Nas duplas, leve dois Pokémon saudáveis.

## Comparação com o Java

Referências consultadas em 22/12/2026 — [descrição do Radical Cobblemon Trainers](https://www.curseforge.com/minecraft/mc-mods/rctmod) e [formato de treinadores no manual do RCT](https://srcmc.gitlab.io/rct/docs/latest/configuration/data_pack/trainers/).

| Recurso | Java | Rust |
|---|---|---|
| Catálogo | Mais de 1.500 treinadores, várias séries | Rota própria de 12 treinadores ou até 32 campanhas locais de até 2.048 etapas cada, respeitando 8 MiB no conjunto |
| Aparição | Treinadores de acordo com o bioma | Próximo adversário perto do jogador no mundo normal. Após concluir a rota, o bioma seleciona o adversário de treino |
| Progresso | Escolha de jornada, Associação, limite de nível e cartão | Ordem de vitórias salva por jogador. Comando para localizar o próximo desafio. Cartão físico e gráfico via comando. Associação por comando com uma troca fixa. Faltam o NPC da Associação, estoque rotativo e limite global de XP |
| Revanche | Pós-jogo, saque e bônus de sorte | Cópias das equipes sem XP, EVs ou item. A primeira vitória pode render um item configurado. Sorte aplicada a um bônus de primeira vitória |
| Dados | Pacotes de dados com definições JSON e regras de batalha | Conversão manual de um subconjunto dos dados das equipes. Sem carregamento direto dos pacotes RCT |

## Encontros

A cada 600 ticks, o servidor tenta encontrar piso disponível perto de jogadores vivos, fora de batalha e fora do modo espectador. A verificação respeita `enableSpawning`, `worldSpawningBlocklist` e a regra de aparição de Pokémon. A presença de um treinador equivalente em até 64 blocos evita nova cópia. Há um limite local de quatro visitantes nessa distância. Os visitantes carregados são removidos quando todos se afastam, avançam para a próxima etapa ou a opção é desligada, após o fim de eventuais batalhas. Treinadores colocados manualmente ficam no mundo.

| Etapa | Comando de operador | Nível | Formato |
|---|---|---|---|
| 1 | `/spawnnpc league_iris` | 10 | Individual |
| 2 | `/spawnnpc league_bento` | 18 | Individual |
| 3 | `/spawnnpc league_sol` | 26 | Individual |
| 4 | `/spawnnpc league_olivia` | 32 | Individual |
| 5 | `/spawnnpc league_caio` | 38 | Individual |
| 6 | `/spawnnpc league_lua` | 44 | Individual |
| 7 | `/spawnnpc league_nilo` | 50 | Dupla |
| 8 | `/spawnnpc league_terra` | 56 | Individual |
| 9 | `/spawnnpc league_luz` | 62 | Dupla |
| 10 | `/spawnnpc league_neve` | 68 | Dupla |
| 11 | `/spawnnpc league_vento` | 74 | Individual |
| 12 | `/spawnnpc league_aurora` | 80 | Individual |

Quem concluiu a rota anterior começa na quarta etapa. Desligar a opção preserva o progresso. A ordem das etapas em `src/implementation/league.rs` faz parte do formato de salvamento.

## Equipes locais do servidor

O administrador pode trocar equipes de qualquer uma das 12 etapas sem recompilar. Salve o exemplo abaixo como `config/cobblemon/league.json` e execute `/cobblemonconfig reload`. Com `trainerLeague` ativo, o próximo desafio de Iris será uma dupla com os níveis abaixo.

```json
{
  "version": 1,
  "teams": {
    "league_iris": {
      "format": "doubles",
      "members": ["pidgey level=8 moves=tackle", "oddish level=11"]
    }
  }
}
```

A consulta `/cobbleleague` informa o maior nível da equipe atual. As etapas omitidas continuam usando as equipes padrão. Remova o arquivo e recarregue para restaurar todas. O progresso, as identidades dos adversários e as lutas já iniciadas continuam intactos. Equipes locais são geradas novamente a cada desafio. Uma falha estrutural invalida o arquivo inteiro, com aviso no log e retorno às equipes originais.

### Converter equipes próprias em formato RCT

Na raiz do projeto, indique o nome de saída e um ou mais pares de identificador e arquivo de equipe. A ferramenta cria um arquivo novo e recusa sobrescrever um existente.

```sh
python addons/league/rct_team.py --export league.json league_iris=primeira.json league_bento=segunda.json
```

Revise o arquivo antes de colocá-lo no diretório de configuração. Use os identificadores dos comandos acima. O importador aceita batalhas individuais e duplas, espécie, nível, gênero, natureza, habilidade, IVs, EVs, aspectos, até quatro golpes e um item por membro. Duplas exigem pelo menos dois membros. Cada equipe aceita até seis membros. O nível precisa estar entre 1 e 100 e o jogo pode aplicar o limite global configurado.

O conversor trabalha com equipes que você tem autorização para usar. O modo `--export` mantém a identidade e a jornada da rota padrão. Os dados locais ficam no servidor e não integram a distribuição do mod.

## Campanhas independentes

A versão 2 de `cobblemon/league.json` troca a rota ativa do servidor. Cada jogador mantém um progresso separado por identificador de campanha. Use um novo identificador ao reordenar ou remover etapas. É possível acrescentar etapas ao final mantendo o identificador. Use letras minúsculas ASCII, números e sublinhado, até 48 caracteres. O servidor aceita de 1 a 2.048 etapas e até 8 MiB. Arquivos inválidos ativam a rota padrão e deixam um aviso no log.

```json
{
  "version": 2,
  "campaign": "local_1",
  "stages": [
    {
      "name": "Vale",
      "format": "singles",
      "members": ["oddish level=8"],
      "skill": 3,
      "maxLevel": 15,
      "maxItemUses": 2,
      "bag": {"item": "cobblemon:potion", "quantity": 1},
      "reward": {"item": "minecraft:emerald", "count": 2}
    }
  ]
}
```

Para criar a campanha com equipes locais, indique os JSONs dos treinadores em ordem. O conversor exige um nome por treinador e interrompe a conversão se uma etapa for inválida.

```powershell
python addons/league/rct_team.py --campaign league.json local_1 primeira.json segunda.json
```

As campanhas personalizadas usam visitantes automáticos. As classes manuais da rota padrão ficam inativas. Mantenha a aparição habilitada. A aparência usa os modelos já presentes no mod. O nome, a equipe e a dificuldade podem mudar a cada etapa. Um limite de quatro visitantes pode exigir que jogadores com progressos diferentes se afastem em grupos grandes.

Todos os formatos aceitam `skill` de 0 a 5 e `reward` opcional. A IA usa o StrongAi do projeto, inclusive suas políticas de troca e escolha de golpes. No catálogo Java, 337 treinadores têm definições de IA. A conversão v2 aproxima `maxSelectMargin` de 0,15 por dificuldade 5 e 0,25 por 4. Para os demais, sobe um grau a cada 20 níveis a partir de 1, até 5. É uma aproximação de dificuldade. Os pesos de ação e as séries do Java seguem fora do conversor. O servidor define as jornadas disponíveis na versão 3.

Configure manualmente o prêmio com um identificador de item registrado e uma quantidade de 1 a 64 dentro do limite do item. A entrega acontece após persistir a primeira vitória. Falhas da API de entrega geram aviso ao jogador e log para o operador. Não há reentrega automática. Valide no Horizon com inventário cheio, troca de campanha, retorno ao progresso anterior e reconexão na etapa 13 ou posterior.

## Escolha de jornada por jogador

Use `/cobbleleague journey` para ver as campanhas disponíveis, o progresso de cada uma e os bloqueios. Use `/cobbleleague journey costa` para selecionar a campanha de identificador `costa`. A mudança fica indisponível durante batalhas e diálogos. Uma campanha carregada pela versão 2 continua com o mesmo progresso ao ser incluída na versão 3 com o mesmo identificador e ordem de etapas.

```json
{
  "version": 3,
  "campaigns": [
    {
      "campaign": "vale",
      "stages": [{"name": "A", "format": "singles", "members": ["oddish level=8"]}]
    },
    {
      "campaign": "costa",
      "requiredSeries": ["vale"],
      "stages": [{"name": "B", "format": "singles", "members": ["pidgey level=10"]}]
    }
  ]
}
```

O arquivo contém de uma a 32 campanhas com identificadores únicos. O campo opcional `requiredSeries` exige a conclusão de todas as campanhas listadas. Declare cada requisito antes da campanha que o usa para evitar ciclos. Use os objetos das campanhas geradas por `--campaign` na lista `campaigns`, mantendo os campos `campaign` e `stages`. O arquivo completo deve respeitar 8 MiB.

O servidor guarda a escolha e o avanço de cada jogador por identificador. A primeira campanha é a padrão se ainda não houver escolha ou se ela ficar indisponível. O cartão, a atração de visitantes e a permissão de desafio usam apenas a jornada selecionada. Visitantes de outras jornadas continuam visíveis no mundo compartilhado. Confira no Horizon com dois jogadores na mesma posição e em campanhas diferentes, troque de jornada e reconecte para verificar o progresso das duas rotas.

## Cartão, limites e bolsa

`/cobbleleague card` abre o cartão gráfico. Ele mostra a campanha ativa, a barra de progresso, o último oponente vencido, o próximo desafio com equipe, nível, formato, restrições, prêmio e coordenadas se disponíveis. Clique fora do cartão, no botão ESC ou pressione Esc para fechar. O comando sem argumentos preserva a resposta curta. A interface é uma consulta ao servidor, sem edição de progresso. O arquivo de idioma inglês do RCT 0.19.2 beta e as classes TrainerCardScreen e TrainerCard confirmam o cartão Java. O item `cobblemon_league:league_card` usa uma receita sem forma com papel, pepita de ouro e corante azul. Clique com o botão direito no ar para abrir. A receita permanece registrada mesmo com a Liga desligada. O servidor verifica a opção ao usar o cartão.

O botão Map abre um mapa esquemático com norte para cima e o jogador no centro. A consulta mostra no máximo 64 treinadores carregados desta campanha na mesma dimensão em um raio de 64 blocos. Use − e + para alternar entre 64, 32, 16 e 8 blocos. Clique em All para alternar entre todos, próximo, vencidos e bloqueados. Passe o cursor sobre o marcador para ler o nome e as coordenadas. Reabra o cartão para atualizar os dados. O mapa não inclui terreno. Com o cartão na mão principal, o visitante da próxima etapa pode se aproximar de até 12 blocos. A cada 20 ticks ele avalia o jogador elegível mais próximo e tenta caminhar até três blocos, parando a cerca de dois blocos do jogador. O movimento depende de um caminho livre. Treinadores fixos ou em batalha não seguem o cartão. Os pré-requisitos da campanha são verificados pelo servidor ao selecionar a jornada.

Em todos os formatos de configuração, `maxLevel` (1 a 100) verifica a equipe inteira antes de começar a batalha, inclusive os membros desmaiados. Não altera a XP fora da luta. `maxItemUses` (0 a 64) limita separadamente cada lado por luta. O servidor conta as ações de bolsa aceitas do jogador. O treinador usa no máximo um remédio por turno no lugar de um golpe quando o alvo está vivo e tem até um terço da vida. A escolha preserva trocas, passes e o outro golpe da dupla. O estoque é gasto na decisão, sem devolução automática se o simulador rejeitar a ação. A política de escolha e os limites por lado são decisões da adaptação em Rust.

O catálogo Java inclui 195 treinadores com limite de dois usos e 136 com limite de quatro. Todos os 331 apresentam um único tipo de remédio no campo `bag`, com uma ou duas unidades. A conversão aceita os sete itens encontrados, no namespace `cobblemon` — `potion`, `super_potion`, `hyper_potion`, `remedy`, `fine_remedy`, `superb_remedy` e `full_restore`. O estoque local aceita 1 a 64 unidades. O conversor rejeita outras regras e bolsas incompatíveis. O servidor deixa ilimitados os usos do jogador quando o limite estiver ausente e não fornece itens ao NPC sem bolsa configurada.

## Associação e sorte

Use `/cobbleleague association` para consultar a sorte e as jornadas. O comando `/cobbleleague association buy` substitui uma esmeralda comum avulsa pelo cartão no mesmo espaço do inventário. Separe uma unidade antes da compra. O servidor bloqueia a troca durante diálogo ou batalha. A escolha de jornada continua em `/cobbleleague journey <id>`.

O bytecode de `TrainerAssociation` no RCT 0.19.2 beta referencia o cartão e preços de 1 a 8 esmeraldas. O preço fixo de uma esmeralda, a venda por comando e a ausência de segundo ingrediente são escolhas locais. Faltam o NPC, as ofertas aleatórias, os limites de 2 a 4 usos e o reabastecimento em 6.000 a 24.000 ticks.

A fórmula de `TrainerPlayerData.calculateLuck` começa em zero e soma `(1 − sorte) / (8 × i)` para cada ponto de dificuldade, com `i` começando em 1. As séries do JAR têm peso 5 para `bdsp`, 9 para `radicalred` e 8 para `unbound`. O servidor usa esses pesos pelos identificadores. A rota integrada e cada campanha personalizada de outro nome valem um ponto. Contam a rota integrada e as campanhas carregadas com progresso salvo exatamente igual ao comprimento atual. Remover ou ampliar uma campanha pode reduzir o bônus. Acompanhamos uma conclusão por jornada, sem reinícios cumulativos.

A aplicação ao saque é uma adaptação. Após salvar uma vitória inédita, o jogador tem chance igual à sorte de receber uma Bola Ultra extra. No final de uma jornada recebe uma Bola Grande se não ganhar a Ultra. O cálculo inclui a jornada recém-concluída, portanto o último combate da rota integrada dá 12,5% de chance de Ultra quando não há outras conclusões. O prêmio configurado pelo servidor continua independente. Não há sorteio em revanche ou falha de gravação. As tabelas de saque completas do Java não estão incluídas.

Os testes Rust cobrem a fórmula, os limites do sorteio, o isolamento entre jogadores, a recusa de prêmios em salvamento falho ou repetido e o consumo compartilhado de remédios em duplas. No jogo, confira a compra com inventário cheio, pilha de duas esmeraldas, item nomeado, batalha ativa e cartão entregue no espaço do pagamento.

## Verificação

- Rode `python addons/league/rct_team.py --self-test` para testar 32 exemplos válidos e inválidos.
- Os testes Rust em `npc::league::tests` cobrem ordem, persistência da marca de visitante, migração da rota anterior, seleção por bioma, limites de visitantes e criação das equipes.
- Validação manual pendente no Horizon. Confira terreno, localização, salvamento após reconectar, derrota e revanche, dois jogadores próximos, batalhas duplas e desligamento durante combate.

### Teste com o catálogo real

`python addons/league/rct_team.py --audit caminho-do-rctmod.jar` lê as equipes sem instalar o addon. O [RCT 0.19.2 beta](https://www.curseforge.com/minecraft/mc-mods/rctmod/files/8951163) contém 1.559 definições de treinador e 4.223 membros de equipes. O conversor seleciona a primeira alternativa de item que aparece nos registros de itens ou blocos do Horizon e tem definição de visual de item. Confere golpes, habilidades e naturezas nas tabelas locais, sem validar a legalidade da equipe por espécie ou a existência dos aspectos. A auditoria não adiciona treinadores ao mundo. A rota integrada tem 12 etapas.

O teste aceitou 1.481 estruturas e rejeitou 78. A primeira falha encontrada em cada equipe foi espécie indisponível (67), ou EVs acima de 510 (11). Uma equipe pode ter mais de um problema. O conversor não adiciona equipes ao mundo. Veja as 78 definições recusadas. O conversor também reconhece a pepita de ouro do jogo base e as habilidades Grim Neigh e Soul-Heart do simulador local.
