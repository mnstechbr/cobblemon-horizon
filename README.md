# Cobblemon para Horizon — Bugs / Bug reports

Port nativo em Rust do [Cobblemon](https://cobblemon.com) 1.8.4 para o [Horizon](https://playhorizon.dev), feito por **Jean Vitor** e **MNS Tech**.
O Cobblemon original é do **The Cobblemon Team**.

## Cobblemon e addons / Cobblemon and add-ons

[Core](core/) e [quatro addons opcionais](addons/) para a Nightly `c666da0`. Os oito recursos estão distribuídos entre Essentials, Battle+, Explorer e League, e já vêm ligados quando instalados. Cada addon precisa do Cobblemon 1.8.4-horizon.20261220.1.

[Core](core/) and [four optional add-ons](addons/) for Nightly `c666da0`. Features start on once their add-on is installed. Each add-on needs Cobblemon 1.8.4-horizon.20261220.1.

Na raiz, use Python 3.11 ou superior e execute `python tools/build_packages.py --stage target/native`. Escolha uma pasta de estágio nova a cada execução. Os cinco arquivos ficam em `target/packages/`. Para compilar apenas alguns mods, copie a pasta `cobblemon` do estágio e as pastas desejadas para outro diretório vazio e use esse diretório no comando de compilação.

## Compatibilidade / Compatibility

| Cobblemon | Horizon Nightly | Game | Download |
| --- | --- | --- | --- |
| 1.8.4 | 2026-12-20 (`c666da0`) | 26.3 | [1.8.4-horizon.20261220.1 + addons](https://github.com/mnstechbr/cobblemon-horizon/releases/tag/v1.8.4-horizon.20261220.1) |
| 1.8.4 | 2026-12-20 (`c666da0`) | 26.3 | [1.8.4-horizon.20261220](https://github.com/mnstechbr/cobblemon-horizon/releases/tag/v1.8.4-horizon.20261220) |
| 1.8.4 | 2026-12-13 (`7ec3f5b`) | 26.3 | [1.8.4-horizon.20261213](https://github.com/mnstechbr/cobblemon-horizon/releases/tag/v1.8.4-horizon.20261213) |

No launcher, instale a versão da sua Nightly em **Mods** e escolha **Build**. A compilação pode levar alguns minutos. Faça uma cópia do mundo antes de atualizar. Os barcos do Cobblemon estão indisponíveis e alguns shaders limitam a iluminação dos Pokémon.

Install the version matching your Nightly under **Mods** and choose **Build**. Compilation can take several minutes. Back up your world before upgrading. Custom Cobblemon boats are unavailable and some shaders limit Pokémon lighting.

## Como reportar um bug

O jeito mais fácil é pelo próprio jogo: aperte **Esc** e clique em **Reportar bug** no canto de baixo do menu.
Só ao confirmar o envio o mod envia o log para mclo.gs e abre a página de relato no GitHub. Você só precisa de uma conta no GitHub.

Também dá para abrir uma issue direto aqui: **Issues → New issue**.

## How to report a bug

In game, press **Esc** and click **Report a bug** in the bottom-left corner. Only when you press **Send** does the mod upload the log to mclo.gs and open the GitHub issue page. You only need a GitHub account. You can also open an issue here directly.

## Código / Source

Código e dados: MPL 2.0, a mesma do Cobblemon (veja `LICENSE`). Modelos, texturas e sons do Cobblemon: CC BY-NC 3.0 (veja `LICENSE-ASSETS`). / Code and data: MPL 2.0, like Cobblemon (see `LICENSE`). Cobblemon's models, textures and sounds: CC BY-NC 3.0 (see `LICENSE-ASSETS`).

- `core/src/`: o mod em Rust / the Rust mod.
- `core/assets/`, `core/data/`: recursos convertidos do Cobblemon 1.8.4 / resources converted from Cobblemon 1.8.4.
- `core/tools/`: scripts Python que geram os dados a partir do Cobblemon original. Eles leem uma pasta `java-original` ao lado desta:
  / Python scripts that generate the data from the original Cobblemon. They read a `java-original` folder next to this one:
  `git clone --depth 1 --branch 1.8.4 https://gitlab.com/cable-mc/cobblemon.git ../java-original`

Build: `horizon-launcher native-build target/native --version nightly-2026-12-20-c666da0`
