# Explorer

Comparação com [CobbleNav 2.5.0](https://www.curseforge.com/minecraft/mc-mods/cobblemon-pokenav/files/10505014). O Java oferece um aparelho de consulta, FishingNav, PokéFinder, rastreamento, receitas, comandos e uma API de extensão. No Rust, habilite `localHabitat`, abra a Pokédex em uma das mãos e use os atalhos fora da busca.

| Tecla | O que o servidor consulta | Limites |
|---|---|---|
| N | Distribuição de aparições pelo cálculo de `/checkspawn` | Relativa à faixa, incluindo resultados vazios. Não é chance por minuto |
| F | Pesca no bloco de água mais próximo em até quatro blocos | Usa a vara na outra mão, isca e encantamentos. Sem vara, simula a básica sem isca |
| R | Até 64 Pokémon selvagens, em 32 blocos por padrão (`navRadarWidth` e `navRadarHeight`, de 8 a 64) | A cada 1,2 segundo, mostra direção relativa, rumo, altura e distância. Ignora Pokémon no pasto, em batalha ou em captura |

Use N para mudar de faixa, ↑ ↓ ou a roda para escolher, ← → para rolar os detalhes, Tab para trocar de aba e Esc para voltar. Na lista de aparições, Enter procura por perto a espécie escolhida e mostra os melhores primeiro (`navFindWeights`). O painel da direita traz as condições de aparição ou os dados do Pokémon encontrado. Dos IVs, o servidor envia só quantos são perfeitos. As consultas de pesca e aparições compartilham um intervalo de três segundos. O radar tem limite independente de 900 ms no servidor. Com R aberto, selecione uma linha com ↑ ou ↓ e pressione Enter para seguir o indivíduo destacado. A consulta continua com o painel fechado. O HUD projeta o vetor tridimensional numa bússola inclinada com distância e altura. O marcador acompanha a rotação horizontal e é ocultado durante batalhas. Selecione o mesmo indivíduo e pressione Enter para parar. O rastreamento termina quando o alvo deixa de aparecer na consulta ou após quatro segundos sem confirmação.

## Filtros e painel na tela

A aba Filtros do radar aceita cliques e texto. Basta combinar com um dos termos: `nome`, `shiny`, `alpha`, `uncaught`, `type:fire`, `ability:static`, `gender:f`, `level:<20`, `level:10-20`, `size:xl`, `ev:atk+spe`, `label:legendary` ou `tier:rare`. O filtro fica salvo em `navFilter`.

Com um localizador na mão, o painel mostra o Pokémon mais próximo que passa no filtro. A aba Painel na tela muda lugar, tamanho e forma (cartão, radar redondo ou uma linha). `navOverlay` desliga.

No servidor, `navHideUnknown` troca por ??? o que o jogador nunca encontrou, `navHideConditions` esconde as condições dessas espécies, `navKnownHerd` define quanto do bando precisa ser conhecido e `navHideNatural` omite o chão natural.

## Aparelhos e receitas

Com `localHabitat` ativo, o clique direito abre a consulta correspondente. A Pokédex comum continua aceitando as três. O servidor valida o aparelho em uma das mãos em cada consulta. O registro estático das receitas e itens independe da opção.

| Item | Uso | Receita em três linhas |
|---|---|---|
| `cobblemon_explorer:explorer_navigator` | Aparições locais | `CIC / EDU / CRC` |
| `cobblemon_explorer:explorer_finder` | Radar | `_A_ / ABA / CEC` |
| `cobblemon_explorer:explorer_fishing` | Pesca | `SPS / EGU / SRS` |

C representa cobre, I ferro, E Electirizer, D diamante, U Upgrade, R redstone, A bolota da cor desejada, B bússola, S fragmento de prismarinho, P cristais de prismarinho e G gema de água. O sublinhado representa uma casa vazia. As combinações foram verificadas contra as receitas do JAR 2.5.0. O navegador sai verde e o aparelho de pesca azul. Para o localizador, use três bolotas da mesma cor. As sete receitas do Java estão presentes, com vermelho como versão básica. Combine qualquer navegador com um corante para obter uma das outras 15 cores. Coloque o navegador tingido sozinho na grade para remover a tinta. Sete moedas-relíquia e uma gema fantasma em volta dele fazem a versão Gholdengo. O navegador gasto aparece em cidades ancestrais (1 em 8) e como tesouro de pesca (1 em 20), e vira um novo com diamante, cobre e redstone. Netherite e Andarilho não têm receita, como no original. O Rust também preserva a opção de tingir o localizador vermelho. As sete opções do localizador são preto, branco, azul, verde, amarelo, rosa e vermelho. As artes foram feitas para este mod com IA (GPT, da OpenAI), sem usar as imagens do original como base. No Rust, a cor também aparece na barra de título. Os 28 itens e suas referências de itens, receitas, modelos, texturas e traduções podem ser revisados com `python -B addons/explorer/check_devices.py`.

## Personalização no servidor

Copie [explorer.example.json](explorer.example.json) para `config/cobblemon/explorer.json` no servidor. O arquivo opcional é lido junto das configurações do mod. As entradas de `biomes` e `dimensions` permitem criar marcadores com nome de até 20 caracteres e uma cor hexadecimal RGB. O bioma tem prioridade sobre a dimensão. A chave `tiers` permite substituir os nomes das faixas por rótulos de até 18 caracteres. Os nomes podem mudar sem alterar probabilidades ou a vara equipada. A exibição da região exige pelo menos 290 unidades de largura no painel. Cada seção admite até 512 entradas e o arquivo inteiro até 128 KiB. Dados inválidos restauram a apresentação padrão.

O registro em Rust substitui uma parte dos recursos de personalização do Java. O JAR analisado contém classes para plataformas de bioma, dimensões, nuvens e adaptação de condições. A extensão local personaliza os marcadores e as legendas. Ela não executa classes Java, nem renderiza as plataformas e nuvens originais.

## Catálogo

O símbolo ✓ marca espécies conhecidas segundo a Pokédex ou a escolha administrativa. Operadores de nível 2 podem usar `/pokedex catalogue list <jogador>`, `/pokedex catalogue grant <jogador> <espécie|all>` e `/pokedex catalogue revoke <jogador> <espécie|all>`. O registro explícito fica nos dados da espécie. A mudança de catálogo preserva encontros, capturas e bônus de captura. A edição integral usa somente espécies implementadas.

Os arquivos de classe Java confirmam comandos de catálogo, com diferenças de rota e armazenamento no Rust. A bússola usa o HUD e não insere um objeto no mundo. As telas são desenho próprio, sem equivalência visual com as originais. A validação dentro do Horizon deve incluir fabricação, clique direito, rotação, saída de alcance e duas entidades da mesma espécie. O código está em `src/implementation/habitat.rs`, Core `src/spawn/mod.rs` e Core `src/spawn/fishing.rs`.

## Testes de receitas e radar

O verificador offline compara os nove espaços de cada receita com formato fixo, rejeita grades incompletas e confere as misturas com corante e os retornos à versão básica. Essa verificação dos arquivos não executa a bancada do Horizon. As receitas espelhadas de pesca e navegação dependem do suporte do motor a espelhamento.

O teste Rust `stale_finder_drops_positions_and_recovers_after_new_scan` cobre a expiração de linhas antigas no radar aberto depois de quatro segundos sem confirmação. A próxima resposta válida repõe a lista sem reativar o rastreamento anterior.

## Auditoria de espécies

Execute `python addons/explorer/audit_species.py` para atualizar [species.csv](species.csv). Em 1.025 entradas da Pokédex, 905 estão marcadas como implementadas, todas com modelos e resolvers próprios. Dessas, 873 têm entrada direta na tabela de aparições. Evolução e outros métodos de obtenção precisam de verificação separada.

As outras 120 não têm entrada direta nem pasta própria de modelo ou resolver nos pacotes analisados. A auditoria compara nomes de pasta e campos de dados. Recursos compartilhados e referências indiretas podem escapar dessa contagem.

A [página do Complete Cobblemon Collection](https://www.curseforge.com/minecraft/mc-mods/complete-cobblemon-collection-mod-version) exclui aparições naturais de lendários nesta edição. A compatibilidade de cada espécie e as permissões de redistribuição ainda precisam ser verificadas. Nenhum recurso externo foi importado. Inclusões futuras devem passar pelo cadastro central de espécies.

## Verificação do arquivo Java

O índice ZIP de [modccc-1.8.4.jar](https://www.curseforge.com/minecraft/mc-mods/complete-cobblemon-collection-mod-version/files/9506418) contém 2.647 entradas contando diretórios. [Comparação por número nacional](ccc-1.8.4.csv) para as 120 espécies sem implementação local.

- 120 com modelo, textura, resolver e configuração de pose.
- 119 com uma entrada própria de animação. Spectrier (897) pode compartilhar recursos.
- 45 com pelo menos um arquivo de aparição identificado pelo número. As outras 75 exigem conferência de regras indiretas e obtenção. A presença de um arquivo não comprova que uma espécie apareça.

Para repetir com o arquivo local, use `python addons/explorer/collection.py modccc-1.8.4.jar`. A opção `--output novo.csv` salva um relatório separado. A ferramenta só lê o índice. Não há importação de conteúdo, liberação de espécies nem demonstração de compatibilidade dos modelos no Horizon.
