//! Cobblemon's item tooltips (client/tooltips): TooltipManager.generateTooltips over its generators in registration
//! order (Cobblemon, RecipeSeasoningAbsorption, FishingBait, Seasoning, FishingRod, Aprijuice, TechnicalMachine).
//! PokePuffTooltipGenerator is left out: its item (POKE_PUFF) is commented out in 1.8.4's CobblemonItems.
//! In 26.3 tooltip_display replaces HIDE_ADDITIONAL_TOOLTIP. Respect both the whole-stack
//! switch and the visibility of individual Cobblemon components without changing the stack.
use mod_api::text::TextStyle;
use mod_api::{ClientHost, Compound, Host, ItemStack, ItemTooltipEvent, Tag, Text};

use crate::cooking::{self, BaitEffect, Cooked, Fits, Seasoning, FLAVOURS, RIDING_STATS};
use crate::items::tm;

/// Flavour.colour, in FLAVOURS order.
const FLAVOUR_COLOURS: [&str; 6] = ["#FA795E", "#65AFF3", "#FF82CF", "#77C96A", "#F3D465", "#9D99BF"];
/// ElementalType.primaryColor.
const TYPE_COLOURS: [(&str, &str); 18] = [
    ("normal", "#8FA689"), ("fire", "#F92D2D"), ("water", "#377AF6"), ("grass", "#0EAE95"), ("electric", "#F7AB19"),
    ("ice", "#41BAED"), ("fighting", "#C8356B"), ("poison", "#7B41DD"), ("ground", "#E08835"), ("flying", "#6083F6"),
    ("psychic", "#E553CE"), ("bug", "#9FBE1B"), ("rock", "#9F814A"), ("ghost", "#4F57DD"), ("dragon", "#4E68E2"),
    ("dark", "#465B99"), ("steel", "#628CB9"), ("fairy", "#E2678C"),
];
/// EggGroup identifiers (showdown ids lowercased, spaces and dashes to `_`).
const EGG_GROUPS: [&str; 15] = [
    "monster", "water_1", "bug", "flying", "field", "fairy", "grass", "human_like", "water_3", "mineral", "amorphous",
    "water_2", "ditto", "dragon", "undiscovered",
];
/// Stats.getStat's names for spawn::bait's stat indices.
const STAT_NAMES: [&str; 6] = ["hp", "attack", "defence", "special_attack", "special_defence", "speed"];
/// TechnicalMachineTooltipGenerator.MAX_LINE_LENGTH.
const MAX_LINE_LENGTH: usize = 35;

fn colour(c: &str) -> TextStyle {
    crate::battle::ui::style(false, false, Some(c))
}

fn lit(s: impl Into<String>, c: &str) -> Text {
    Text::literal(s.into()).with_style(colour(c))
}

fn tr(key: impl Into<String>, args: Vec<Text>) -> Text {
    Text::translate(key, args)
}

/// `lang(key)` coloured.
fn lang(key: &str, c: &str) -> Text {
    tr(format!("cobblemon.{key}"), vec![]).with_style(colour(c))
}

fn path(id: &str) -> &str {
    id.rsplit(':').next().unwrap_or(id)
}

/// What the generators read off one stack.
struct Stack<'a> {
    id: &'a str,
    fits: Fits<'a>,
    cooked: Option<&'a Cooked>,
    seasoning: Option<&'static Seasoning>,
}

const DISPLAY: &str = "minecraft:tooltip_display";

fn display_override<'a>(patch: Option<&'a Compound>, default: Option<&'a Tag>) -> Option<&'a Compound> {
    if patch.is_some_and(|p| p.contains_key(&"!minecraft:tooltip_display".into())) {
        return None;
    }
    match patch.and_then(|p| p.get(&DISPLAY.into())).or(default) {
        Some(Tag::Compound(c)) => Some(c),
        _ => None,
    }
}

fn hidden(display: Option<&Compound>, component: &str) -> bool {
    let Some(d) = display else { return false };
    if matches!(d.get(&"hide_tooltip".into()), Some(Tag::Byte(v)) if *v != 0) { return true; }
    let Some(Tag::List(ids)) = d.get(&"hidden_components".into()) else { return false };
    ids.iter().any(|id| matches!(id, Tag::String(s) if s.to_string_lossy() == component))
}

fn visible_food(c: &mut Cooked, display: Option<&Compound>) {
    if display.is_none() { return; }
    if hidden(display, "cobblemon:flavour") { c.flavours = None; }
    if hidden(display, "cobblemon:food_colour") { c.colours.clear(); }
    if hidden(display, "cobblemon:bait_effects") { c.bait.clear(); }
    if hidden(display, "cobblemon:ingredient") { c.ingredients.clear(); }
    if hidden(display, "cobblemon:food") { c.food = None; }
    if hidden(display, "cobblemon:ride_boosts") { c.ride.clear(); }
    if hidden(display, "cobblemon:mob_effects") { c.effects.clear(); }
}

#[test]
fn tooltip_display_overrides_defaults_and_filters_only_hidden_fields() {
    let mut all = Compound::new();
    all.insert("hide_tooltip".into(), Tag::Byte(1));
    let default = Tag::Compound(all);
    assert!(hidden(display_override(None, Some(&default)), ""));
    let mut display = Compound::new();
    display.insert("hidden_components".into(), Tag::List(vec![Tag::String("cobblemon:flavour".into()), Tag::String("cobblemon:tm_move".into())]));
    let mut patch = Compound::new();
    patch.insert(DISPLAY.into(), Tag::Compound(display));
    let show = display_override(Some(&patch), Some(&default));
    assert!(hidden(show, "cobblemon:tm_move"));
    assert!(!hidden(show, "cobblemon:bait"));
    let mut c = Cooked { flavours: Some([2; 6]), food: Some((2, 0.5)), ..Default::default() };
    visible_food(&mut c, show);
    assert_eq!(c.flavours, None);
    assert_eq!(c.food, Some((2, 0.5)));
    patch.remove(&DISPLAY.into());
    patch.insert("!minecraft:tooltip_display".into(), Tag::Compound(Compound::new()));
    assert!(display_override(Some(&patch), Some(&default)).is_none());
}

/// TooltipManager.generateTooltips: standard lines, the category lines unless shift shows the additional ones,
/// then the additional lines or "hold shift".
pub fn item_tooltip(host: &dyn ClientHost, ev: &mut ItemTooltipEvent<'_>) {
    let stack: &ItemStack = ev.stack;
    let h: &dyn Host = host;
    let patch = stack.components().map(|c| c.as_nbt());
    let default = h.item_default_component(stack.item(), DISPLAY);
    let display = display_override(patch, default.as_ref());
    if hidden(display, "") { return; }
    let show_rod = !hidden(display, "cobblemon:bait");
    let show_tm = !hidden(display, "cobblemon:tm_move");
    let id = stack.item().id(h);
    let fits = cooking::host_fits(h);
    let mut cooked = Cooked::of(stack);
    if let Some(c) = &mut cooked { visible_food(c, display); }
    let rod_bait = if show_rod { crate::fishing::rod_bait(stack) } else { None };
    let s = Stack { id: &id, fits: &fits, cooked: cooked.as_ref(), seasoning: cooking::seasoning(&fits, &id) };

    let mut standard = cobblemon_lines(host, stack, &id);
    if show_rod { standard.extend(crate::fishing::rod_lines(stack)); }

    let mut category = if patch.is_some_and(cooking::crafted) { vec![] } else { absorption_lines(h, &s) };
    category.extend(bait_item_lines(&s));
    category.extend(seasoning_category(&s));
    if show_tm && id == tm::ITEM {
        category.push(lang("item_class.technical_machine", "blue"));
    }

    let mut additional = bait_item_lines(&s);
    additional.extend(seasoning_additional(&s));
    // FishingRodTooltipGenerator.generateAdditionalTooltip: the bait stack's seasoning lines.
    if let Some((bait, bait_cooked)) = &rod_bait {
        additional.extend(seasoning_additional(&Stack { id: bait, fits: &fits, cooked: bait_cooked.as_ref(), seasoning: cooking::seasoning(&fits, bait) }));
    }
    additional.extend(aprijuice_lines(&s));
    if show_tm { additional.extend(tm_lines(host, stack)); }

    let shift = host.is_key_down("key.keyboard.left.shift") || host.is_key_down("key.keyboard.right.shift");
    let mut lines = standard;
    if !(shift && !additional.is_empty()) {
        lines.extend(category);
    }
    if !additional.is_empty() {
        if shift {
            lines.extend(additional);
        } else {
            lines.push(lang("tooltip.see_more_info", "yellow"));
        }
    }
    ev.lines.extend(lines.into_iter().map(|t| (t, u32::MAX)));
}

/// CobblemonTooltipGenerator: `<descriptionId>.tooltip`, then `.tooltip_1`, `_2`... while the language has them.
fn cobblemon_lines(host: &dyn ClientHost, stack: &ItemStack, id: &str) -> Vec<Text> {
    let Some(p) = id.strip_prefix("cobblemon:") else { return vec![] };
    let has = |k: &str| host.translate(k).is_some();
    let mut key = format!("item.cobblemon.{p}.tooltip");
    // A BlockItem's descriptionId is block.*; ItemNameBlockItems (berries, apricorns) keep item.*, so item.* wins.
    if !has(&key) && !has(&format!("{key}_1")) && host.item_block(stack.item()).is_some() {
        key = format!("block.cobblemon.{p}.tooltip");
    }
    let mut out = vec![];
    if has(&key) {
        out.push(tr(key.clone(), vec![]).with_style(colour("gray")));
    }
    let mut i = 1;
    while has(&format!("{key}_{i}")) {
        out.push(tr(format!("{key}_{i}"), vec![]).with_style(colour("gray")));
        i += 1;
    }
    out
}

/// RecipeSeasoningAbsorptionTooltipGenerator: which seasoning data the cooking pot recipes making this item take.
fn absorption_lines(host: &dyn Host, s: &Stack) -> Vec<Text> {
    let recipes = cooking::recipes(host);
    let uses = |p: &str| recipes.iter().any(|r| r.result == s.id && r.processors.iter().any(|x| x == p));
    let accepted: Vec<Text> = [
        ("flavour", "seasoning_flavor_header"),
        ("food", "seasoning_food_header"),
        ("mob_effects", "seasoning_mob_effect_header"),
        ("spawn_bait", "seasoning_bait_effect_header"),
    ]
    .into_iter()
    .filter(|(p, _)| uses(p))
    .map(|(_, k)| lang(k, "gray"))
    .collect();
    if accepted.is_empty() {
        return vec![];
    }
    vec![absorbs_line(accepted)]
}

/// generateSeasoningAbsorbtionTooltip: "Absorbs A seasonings", or "Absorbs A, B, and C seasonings".
fn absorbs_line(accepted: Vec<Text>) -> Text {
    let n = accepted.len();
    let mut line = Text::literal("").with_style(colour("gray")).append(lang("item_class.cooking_pot_recipe_absorbs", "gray")).append(Text::literal(" "));
    for (i, a) in accepted.into_iter().enumerate() {
        line = match (n, i + 1 == n) {
            (1, _) => line.append(a),
            (_, true) => line.append(Text::literal("and ")).append(a),
            _ => line.append(a).append(Text::literal(", ")),
        };
    }
    line.append(Text::literal(" ")).append(lang("item_class.seasonings", "gray"))
}

/// FishingBaitTooltipGenerator (category and additional alike): the item is in a spawn_bait_effects file.
fn bait_item_lines(s: &Stack) -> Vec<Text> {
    if cooking::bait_ids(s.fits, s.id).is_empty() {
        return vec![];
    }
    vec![lang("item_class.fishing_bait", "blue")]
}

/// Seasonings.getFlavoursFromItemStack: the seasoning's flavours plus the stack's, else the stack's.
// shortcut: flavours are kept as [i32; 6] with 0 for a flavour the map lacks, so an explicit 0 is not shown;
// upgrade if a seasoning ever lists one.
fn flavours(s: &Stack) -> Option<[i32; 6]> {
    let inherent = s.cooked.and_then(|c| c.flavours);
    match s.seasoning.and_then(|x| x.flavours).filter(|f| f.iter().any(|v| *v != 0)) {
        Some(f) => Some(std::array::from_fn(|i| if f[i] != 0 { f[i] + inherent.map_or(0, |x| x[i]) } else { 0 })),
        None => inherent,
    }
}

/// Seasonings.hasBaitEffects.
fn has_bait(s: &Stack) -> bool {
    !cooking::stack_bait_effects(s.fits, s.id, s.cooked).is_empty() || s.seasoning.is_some_and(|x| !x.bait.is_empty())
}

/// SeasoningTooltipGenerator.generateCategoryTooltip: what an ingredient adds, or what a cooked stack carries.
fn seasoning_category(s: &Stack) -> Vec<Text> {
    let c = s.cooked.cloned().unwrap_or_default();
    let mut out = vec![];
    if let Some(seasoning) = s.seasoning {
        if flavours(s).is_some_and(|f| f.iter().any(|v| *v != 0)) {
            out.push(lang("item_class.flavor_seasoning", "blue"));
        }
        if seasoning.food.is_some_and(|(h, sat)| h > 0 || sat > 0.0) {
            out.push(lang("item_class.food_seasoning", "blue"));
        }
        if !seasoning.effects.is_empty() {
            out.push(lang("item_class.mob_effect_seasoning", "blue"));
        }
        if has_bait(s) {
            out.push(lang("item_class.bait_effect_seasoning", "blue"));
        }
    } else if c.flavours.is_some() || !c.bait.is_empty() || !c.effects.is_empty() {
        if c.flavours.is_some_and(|f| f.iter().any(|v| *v != 0)) {
            out.push(lang("seasoning_flavor_header", "blue"));
        }
        if !c.effects.is_empty() {
            out.push(lang("seasoning_mob_effect_header", "blue"));
        }
        if !c.bait.is_empty() {
            out.push(lang("seasoning_bait_effect_header", "blue"));
        }
        if !c.ride.is_empty() {
            out.push(lang("seasoning_ride_boosts_info_header", "blue"));
        }
    }
    out
}

/// SeasoningTooltipGenerator.generateAdditionalTooltip: the flavours, bait effects and ride boosts in detail.
fn seasoning_additional(s: &Stack) -> Vec<Text> {
    if s.seasoning.is_none() && s.cooked.is_none() {
        return vec![];
    }
    let mut out = vec![];
    if let Some(f) = flavours(s).filter(|f| f.iter().any(|v| *v != 0)) {
        out.push(lang("seasoning_flavor_info_header", "blue"));
        out.push(flavour_line(&f));
    }
    if has_bait(s) || s.cooked.is_some_and(|c| !c.bait.is_empty()) {
        out.extend(bait_lines(s));
    }
    if let Some(c) = s.cooked.filter(|c| !c.ride.is_empty()) {
        out.push(lang("seasoning_ride_boosts_info_header", "blue"));
        for (stat, flavour) in RIDING_STATS {
            let Some((_, v)) = c.ride.iter().find(|(r, _)| r == stat) else { continue };
            let name = tr(format!("cobblemon.ui.stats.ride.{}", stat.to_lowercase()), vec![]).with_style(colour(FLAVOUR_COLOURS[flavour]));
            let value = if *v < 0 { lit(v.to_string(), "red") } else { lit(format!("+{v}"), "green") };
            out.push(tr("cobblemon.seasoning_ride_boost_entry", vec![name, value]));
        }
    }
    out
}

/// generateAdditionalFlavorTooltip's one line: "Spicy 2 Sweet 1", MILD left out.
fn flavour_line(f: &[i32; 6]) -> Text {
    let mut line = Text::literal("");
    for (n, (i, v)) in flavour_parts(f).into_iter().enumerate() {
        if n > 0 {
            line = line.append(Text::literal(" "));
        }
        let name = tr(format!("cobblemon.seasoning_flavor.{}", FLAVOURS[i].to_lowercase()), vec![]).with_style(colour(FLAVOUR_COLOURS[i]));
        line = line.append(name).append(Text::literal(format!(" {v}")));
    }
    line
}

/// The flavours a flavour line shows (index, value): the present ones, MILD aside.
fn flavour_parts(f: &[i32; 6]) -> Vec<(usize, i32)> {
    (0..5).filter(|i| f[*i] != 0).map(|i| (i, f[i])).collect()
}

/// generateAdditionalBaitEffectTooltip: the merged bait effects, one line each.
fn bait_lines(s: &Stack) -> Vec<Text> {
    let primary = cooking::stack_bait_effects(s.fits, s.id, s.cooked);
    let raw = match s.seasoning {
        // Seasonings.getBaitEffectsFromItemStack.
        Some(x) if primary.is_empty() => x.bait.clone(),
        _ => primary,
    };
    let effects = cooking::merge_bait(&raw);
    if effects.is_empty() {
        return vec![];
    }
    let mut out = vec![lang("seasoning_bait_effect_info_header", "blue")];
    out.extend(effects.iter().map(bait_line));
    out
}

fn bait_line(e: &BaitEffect) -> Text {
    let kind = path(&e.kind);
    let value = match kind {
        "bite_time" => (e.value * 100.0).trunc(),
        "shiny_reroll" => (e.value + 1.0).trunc(),
        "size" => e.value / 100.0,
        _ => e.value.trunc(),
    };
    let mut gold = colour("gold");
    let sub = match e.sub.as_deref().map(path).and_then(|sub| subcategory(kind, sub)) {
        Some(t) => t,
        None => {
            gold.obfuscated = Some(true);
            Text::literal("cursed")
        }
    };
    tr(
        format!("cobblemon.fishing_bait_effects.{kind}.tooltip"),
        vec![lit(decimal(e.chance * 100.0), "yellow"), sub.with_style(gold), lit(decimal(value), "green")],
    )
}

/// The subcategory's name: a stat, gender, type or egg group; None shows "cursed".
fn subcategory(kind: &str, sub: &str) -> Option<Text> {
    let key = match kind {
        "nature" | "ev" | "iv" => {
            let name = match crate::spawn::bait::stat(Some(sub)) {
                Some(i) => STAT_NAMES[i],
                None if sub.eq_ignore_ascii_case("evasion") => "evasion",
                None => "accuracy",
            };
            format!("cobblemon.stat.{name}.name")
        }
        "gender_chance" => {
            let g = sub.to_lowercase();
            ["male", "female", "genderless"].contains(&g.as_str()).then(|| format!("cobblemon.gender.{g}"))?
        }
        "typing" => {
            let t = sub.to_lowercase();
            TYPE_COLOURS.iter().any(|(n, _)| *n == t).then(|| format!("cobblemon.type.{t}"))?
        }
        "egg_group" => {
            let g = sub.to_lowercase().replace([' ', '-'], "_");
            if !EGG_GROUPS.contains(&g.as_str()) {
                return Some(Text::literal(sub));
            }
            format!("cobblemon.egg_group.{g}")
        }
        _ => return Some(Text::literal("")),
    };
    Some(tr(key, vec![]))
}

/// DecimalFormat("0.##").
fn decimal(v: f64) -> String {
    let s = format!("{v:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// AprijuiceTooltipGenerator: the cooking quality of an aprijuice with ride boosts.
fn aprijuice_lines(s: &Stack) -> Vec<Text> {
    let Some(c) = s.cooked.filter(|c| s.id.starts_with("cobblemon:aprijuice_") && !c.ride.is_empty()) else { return vec![] };
    let q = match cooking::quality(&c.ride) {
        "HIGH" => ("high", "green"),
        "MEDIUM" => ("medium", "yellow"),
        _ => ("low", "red"),
    };
    vec![tr("cobblemon.cooking.cooking_quality", vec![lang(&format!("cooking.cooking_quality.{}", q.0), q.1)])]
}

/// TechnicalMachineTooltipGenerator.generateAdditionalTooltip: the move's type, category, power, accuracy, PP and
/// description.
fn tm_lines(host: &dyn ClientHost, stack: &ItemStack) -> Vec<Text> {
    let Some(mv) = tm::stack_move(host, stack) else { return vec![] };
    let Some(m) = crate::party::move_data(&mv) else { return vec![] };
    let kind = m.kind.to_lowercase();
    let hue = TYPE_COLOURS.iter().find(|(n, _)| *n == kind).map_or("white", |(_, c)| c);
    let field = |label: &str, value: Text| lang(label, "white").append(Text::literal(": ")).append(value);
    let mut out = vec![
        lang("technical_machine_effect_header", "blue"),
        Text::literal("")
            .append(field("ui.info.type", tr(format!("cobblemon.type.{kind}"), vec![]).with_style(colour(hue))))
            .append(Text::literal("  "))
            .append(field("move.category", lang(&format!("move.category.{}", m.category.to_lowercase()), "gold"))),
        Text::literal("")
            .append(field("ui.power", lit(m.power.to_string(), "yellow")))
            .append(Text::literal("  "))
            .append(field("ui.accuracy", lit(format!("{}%", if m.accuracy == 0 { 100 } else { m.accuracy }), "yellow")))
            .append(Text::literal("  "))
            .append(field("ui.pp", lit(m.pp.to_string(), "yellow"))),
    ];
    let key = format!("cobblemon.move.{mv}.desc");
    let desc = host.translate(&key).unwrap_or(key);
    out.extend(wrap_text(&desc, MAX_LINE_LENGTH).into_iter().map(|l| lit(l, "gray")));
    out
}

/// TechnicalMachineTooltipGenerator.wrapText, as is (a first word over the limit leaves an empty first line).
fn wrap_text(text: &str, max: usize) -> Vec<String> {
    let mut lines = vec![];
    let mut cur = String::new();
    for word in text.split(' ') {
        if cur.chars().count() + word.chars().count() + 1 > max {
            lines.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

#[cfg(test)]
#[test]
fn tooltip_text() {
    assert_eq!(wrap_text("The user attacks with a strong electric blast that may paralyze.", 35), [
        "The user attacks with a strong",
        "electric blast that may paralyze.",
    ]);
    assert_eq!(wrap_text("abcdefghij", 5), ["", "abcdefghij"]);
    assert_eq!(decimal(12.5), "12.5");
    assert_eq!(decimal(100.0), "100");
    assert_eq!(decimal(0.333), "0.33");
    assert_eq!(flavour_parts(&[2, 0, 1, 0, 0, 5]), [(0, 2), (2, 1)]);
}
