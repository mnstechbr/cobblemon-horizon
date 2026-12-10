# Cobblemon para Horizon — Bugs / Bug reports

Port nativo em Rust do [Cobblemon](https://cobblemon.com) 1.8.4 para o [Horizon](https://playhorizon.dev), feito por **Jean Vitor** e **MNS Tech**.
O Cobblemon original é do **The Cobblemon Team**.

## Como reportar um bug

O jeito mais fácil é pelo próprio jogo: aperte **Esc** e clique em **Reportar bug** no canto de baixo do menu.
O mod envia o log do jogo e abre esta página com tudo preenchido. Você só precisa de uma conta no GitHub.

Também dá para abrir uma issue direto aqui: **Issues → New issue**.

## How to report a bug

In game, press **Esc** and click **Report a bug** in the bottom-left corner. The mod uploads the game log and opens
this page prefilled. You only need a GitHub account. You can also open an issue here directly.

## Código / Source

Código e dados: MPL 2.0, a mesma do Cobblemon (veja `LICENSE`). Modelos, texturas e sons do Cobblemon: CC BY-NC 3.0 (veja `LICENSE-ASSETS`). / Code and data: MPL 2.0, like Cobblemon (see `LICENSE`). Cobblemon's models, textures and sounds: CC BY-NC 3.0 (see `LICENSE-ASSETS`).

- `src/`: o mod em Rust / the Rust mod.
- `assets/`, `data/`: recursos convertidos do Cobblemon 1.8.4 / resources converted from Cobblemon 1.8.4.
- `tools/`: scripts Python que geram os dados a partir do Cobblemon original. Eles leem uma pasta `java-original` ao lado desta:
  / Python scripts that generate the data from the original Cobblemon. They read a `java-original` folder next to this one:
  `git clone --depth 1 --branch 1.8.4 https://gitlab.com/cable-mc/cobblemon.git ../java-original`

Build: `horizon-launcher native-build . --trust-native-code`
