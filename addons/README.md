# Addons do Cobblemon para Horizon

Cada pasta contém um mod nativo com manifesto, dependência e código próprios. Instale o Core `1.8.4-horizon.20261220.1` e apenas os pacotes desejados na Nightly `c666da0`. O Core funciona sozinho. Nenhum addon depende de outro addon. Use o mesmo conjunto no cliente e no servidor.

Abra `/cobblemonconfig`. As oito opções começam ligadas assim que o pacote é instalado e podem ser desligadas ali. Em multiplayer, o administrador configura as opções do servidor em `config/cobblemon/main.json` e usa `/cobblemonconfig reload`. As opções do cliente são individuais. Preserve os outros campos do arquivo.

| Módulo | Servidor | Cliente | Responsabilidade |
|---|---|---|---|
| [Essentials](essentials/) | `captureTeamXp`, `safePastures` | `catchIndicator` | Recompensa de captura, proteção e identificação |
| [Battle+](battle-plus/) | `battleExtras`, `catchRateDisplay` | `moveInspector` | Informações na tela de batalha |
| [Explorer](explorer/) | `localHabitat` | — | Pokédex, três aparelhos e rastreamento |
| [League](league/) | `trainerLeague` | — | Campanhas, treinadores pelo mundo, limite de nível, Associação, blocos e conquistas |

O menu mostra as opções dos pacotes instalados. Cada pacote tem um ponto de entrada em `src/lib.rs`. Veja as implementações de [Essentials](essentials/src/implementation/), [Battle+](battle-plus/src/implementation/), [Explorer](explorer/src/implementation/) e [League](league/src/implementation/).

## Mundos de teste

Na versão integrada de desenvolvimento os aparelhos e o cartão pertenciam a `cobblemon`. Agora os identificadores são `cobblemon_explorer:explorer_*` e `cobblemon_league:league_card`. Não há migração automática dos itens antigos. Use um mundo novo para testar ou faça uma cópia antes de atualizar.

## Verificação

`optional_settings_are_independent_and_have_one_owner` verifica nomes únicos no menu e a persistência das 256 combinações. Isso não testa as 256 combinações em jogo.

Teste manual combinado em um mundo de teste com as oito opções ligadas. Consulte aparições, capture um selvagem durante a batalha e confira o indicador e o XP. Confira a proteção no pasto. Vença o primeiro treinador e repita a luta. A revanche deve preservar o progresso e não conceder XP ou EVs. Reconecte e confira o progresso. Desligue as opções e verifique o comportamento original.
