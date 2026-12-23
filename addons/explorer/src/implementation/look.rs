//! The Explorer's screens on Cobblemon's own frames: the Pokédex case, its slots and bars, the team's boxes.
use cobblemon::battle_api::ui::{TYPES, blit, style, text};
use cobblemon::explorer_api::COLORS;
use mod_api::{ClientHost, DrawContext, Text};

const WHITE: u32 = 0xffffffff;
pub(super) const GREY: &str = "#606B6E";
/// The Pokédex case (PokedexGUI) and the strip of help under it.
pub(super) const CASE: [f32; 2] = [345., 207.];
const HELP: f32 = 12.;

/// Case coordinates to the screen's, smaller where the window has no room for the full size.
#[derive(Clone, Copy)]
pub(super) struct Frame {
    x: f32,
    y: f32,
    k: f32,
}

impl Frame {
    pub(super) fn case([sw, sh]: [f32; 2]) -> Self {
        let k = (sw / CASE[0]).min(sh / (CASE[1] + HELP)).clamp(0.1, 1.);
        let at = |free: f32| if k < 1. { free.max(0.) / 2. } else { (free / 2.).floor() };
        let extra = if sh >= CASE[1] + 2. * HELP { 0. } else { HELP };
        Self { x: at(sw - CASE[0] * k), y: at(sh - (CASE[1] + extra) * k), k }
    }
    pub(super) fn at(x: f32, y: f32, k: f32) -> Self {
        Self { x, y, k }
    }
    pub(super) fn rect(&self, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
        [self.x + x * self.k, self.y + y * self.k, w * self.k, h * self.k]
    }
    pub(super) fn fill(&self, d: &mut dyn DrawContext, r: [f32; 4], color: u32) {
        d.fill(self.rect(r), color);
    }
    pub(super) fn tex(&self, d: &mut dyn DrawContext, tex: &str, src: [f32; 4], dst: [f32; 4]) {
        blit(d, tex, src, self.rect(dst), WHITE);
    }
    /// A Pokédex texture at its own size.
    pub(super) fn dex(&self, d: &mut dyn DrawContext, tex: &str, [w, h]: [f32; 2], [x, y]: [f32; 2]) {
        self.tex(d, &format!("pokedex/{tex}"), [0., 0., w, h], [x, y, w, h]);
    }
    /// A Pokédex icon at half its size, its lit half when `on`.
    pub(super) fn icon(&self, d: &mut dyn DrawContext, tex: &str, [w, h]: [f32; 2], [x, y]: [f32; 2], on: bool) {
        self.tex(d, &format!("pokedex/{tex}"), [0., if on { h } else { 0. }, w, h], [x, y, w / 2., h / 2.]);
    }
    /// Text no wider than `width`; returns the width drawn.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn text(&self, host: &dyn ClientHost, d: &mut dyn DrawContext, t: Text, [x, y]: [f32; 2], scale: f32, width: f32) -> f32 {
        let natural = host.text_width(&t).unwrap_or(1).max(1) as f32;
        let scale = scale.min(width.max(1.) / natural);
        text(d, t, self.x + x * self.k, self.y + y * self.k, scale * self.k, 1., true, None);
        natural * scale
    }
    /// The Pokédex's heading font.
    pub(super) fn big(&self, host: &dyn ClientHost, d: &mut dyn DrawContext, t: Text, at: [f32; 2], width: f32) -> f32 {
        self.text(host, d, t.with_style(style(true, true, None)), at, 1., width)
    }
    /// Grey text for the Pokédex's white fields.
    pub(super) fn ink(&self, host: &dyn ClientHost, d: &mut dyn DrawContext, t: Text, [x, y]: [f32; 2], scale: f32, width: f32, heading: bool) {
        let t = Text::literal("").with_style(style(heading, heading, Some(GREY))).append(t);
        let natural = host.text_width(&t).unwrap_or(1).max(1) as f32;
        let scale = scale.min(width.max(1.) / natural) * self.k;
        text(d, t, self.x + x * self.k, self.y + y * self.k, scale, 1., false, None);
    }
    pub(super) fn type_icon(&self, d: &mut dyn DrawContext, t: &str, [x, y]: [f32; 2], size: f32) {
        let i = TYPES.iter().position(|(n, _)| *n == t).unwrap_or(0);
        self.tex(d, "types", [36. * i as f32, 0., 36., 36.], [x, y, size, size]);
    }
    /// The case in the device's colour, with the screen in it.
    pub(super) fn draw_case(&self, d: &mut dyn DrawContext, color: &str) {
        let r = self.rect([0., 0., CASE[0], CASE[1]]);
        let src = [0., 0., CASE[0], CASE[1]];
        if COLORS.contains(&color) {
            blit(d, &format!("pokedex/pokedex_base_{color}"), src, r, WHITE);
        } else {
            blit(d, "pokedex/pokedex_base_white", src, r, dye(color));
        }
        blit(d, "pokedex/pokedex_screen", src, r, WHITE);
    }
    /// One of the Pokédex's slots stretched to `r`, its border kept; the white frame of a selected slot when `on`.
    pub(super) fn slot(&self, d: &mut dyn DrawContext, r: [f32; 4], on: bool) {
        for tex in ["pokedex/pokedex_slot", "pokedex/slot_select"].into_iter().take(1 + usize::from(on)) {
            let (cut, side) = (3., 25.);
            let axis = |at: f32, len: f32| [(0., cut, at, cut), (cut, side - 2. * cut, at + cut, len - 2. * cut), (side - cut, cut, at + len - cut, cut)];
            for (v, sh, y, h) in axis(r[1], r[3]) {
                for (u, sw, x, w) in axis(r[0], r[2]) {
                    self.tex(d, tex, [u, v, sw, sh], [x, y, w, h]);
                }
            }
        }
    }
    /// The Pokédex's tooltip: one line on a dark strip.
    pub(super) fn strip(&self, host: &dyn ClientHost, d: &mut dyn DrawContext, t: Text, [x, y]: [f32; 2], width: f32) {
        for (tex, ex, ew) in [("tooltip_edge", x, 1.), ("tooltip_background", x + 1., width - 2.), ("tooltip_edge", x + width - 1., 1.)] {
            self.tex(d, &format!("pokedex/{tex}"), [0., 0., 1., 11.], [ex, y, ew, 11.]);
        }
        let t = Text::literal("").with_style(style(false, true, None)).append(t);
        let natural = host.text_width(&t).unwrap_or(1).max(1) as f32;
        let w = natural.min(width - 6.);
        self.text(host, d, t, [x + (width - w) / 2., y + 1.], 1., width - 6.);
    }
    /// The grey button of the starter screen.
    pub(super) fn button(&self, host: &dyn ClientHost, d: &mut dyn DrawContext, t: Text, r: [f32; 4], on: bool) {
        self.tex(d, "starterselection/choose_button", [0., if on { 14. } else { 0. }, 106., 14.], r);
        let natural = host.text_width(&t).unwrap_or(1).max(1) as f32;
        let scale = 0.75f32.min((r[2] - 6.) / natural);
        self.text(host, d, t, [r[0] + (r[2] - natural * scale) / 2., r[1] + (r[3] - 7. * scale) / 2.], scale, r[2] - 6.);
    }
    /// The team's box (62 x 30), turned round for the right side of the window.
    pub(super) fn team_box(&self, d: &mut dyn DrawContext, right: bool) {
        for tex in ["party/party_slot_active"] {
            if !right {
                self.tex(d, tex, [0., 0., 62., 30.], [0., 0., 62., 30.]);
                continue;
            }
            for i in 0..62 {
                let u = i as f32;
                self.tex(d, tex, [61. - u, 0., 1., 30.], [u, 0., 1., 30.]);
            }
        }
    }
    /// The interaction wheel as a dial of `size`, the Pokédex's blue inside.
    pub(super) fn dial(&self, d: &mut dyn DrawContext, size: f32) {
        let k = size / 170.;
        // The wheel's opening is an octagon from 27 to 143 with its corners cut by 34.
        let mut y = 26.0f32;
        while y < 144. {
            let cut = (34. - (y - 26.)).max(34. - (143. - y)).max(0.);
            let row = (1. / (k * self.k)).min(144. - y).max(0.5);
            self.fill(d, [(26. + cut) * k, y * k, (118. - 2. * cut) * k, row * k], 0xd83a96b6);
            y += row;
        }
        for r in [[84.5, 27., 1., 116.], [27., 84.5, 116., 1.]] {
            self.fill(d, [r[0] * k, r[1] * k, r[2].max(0.) * k, r[3].max(1. / k) * k], 0x9070f0f0);
        }
        self.tex(d, "interact/interact_wheel_base", [0., 0., 170., 170.], [0., 0., size, size]);
    }
}

/// What the white case is multiplied by for colours the Pokédex does not have.
fn dye(color: &str) -> u32 {
    match color {
        "orange" => 0xfff08030,
        "magenta" => 0xffc850c0,
        "light_blue" => 0xff60b8e8,
        "lime" => 0xff88d038,
        "gray" => 0xff70787c,
        "light_gray" => 0xffb0b8bc,
        "cyan" => 0xff30a8a8,
        "purple" => 0xff9050c8,
        "brown" => 0xff986840,
        "gholdengo" => 0xfff0c040,
        "netherite" => 0xff584c54,
        "wanderer" => 0xff5088a0,
        _ => 0xffffffff,
    }
}

#[test]
fn case_fits_every_window() {
    for [w, h] in [[320., 180.], [427., 240.], [471., 265.], [640., 360.]] {
        let [x, y, cw, ch] = Frame::case([w, h]).rect([0., 0., CASE[0], CASE[1] + HELP]);
        assert!(x >= 0. && y >= 0. && x + cw <= w + 0.1 && y + ch <= h + 0.1, "{w} x {h}: {y} {ch}");
    }
}
