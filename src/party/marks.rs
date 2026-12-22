//! Marks and ribbons (api/mark/Mark.kt, Marks.kt, Pokemon.exchangeMark / addPotentialMark / applyPotentialMarks)
//! and where Cobblemon 1.8.4 awards them: its molang callbacks (pokemon_entity_spawn apply_marks and
//! apply_potential_marks, pokemon_captured, fossil_revived, bobber_spawn_pokemon_post, player_tick_pre partner_mark),
//! plus `/givemark`, `/takemark` and `/giveallmarks` (MarkGiveCommand, MarkTakeCommand, MarkGiveAllCommand).
//! The active mark's aspects (MARK_ASPECT: alpha_eyes) are kept in `Pokemon.aspects` by `set_active`.
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use mod_api::{CommandArgumentValue as Arg, CommandInvocation, CommandSource, Flow, LevelRef, PlayerRef, ServerHost, Text};

use super::{load, rand, save, Pokemon};

pub struct Mark {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub title: &'static str,
    /// Hex RGB, empty for none.
    pub title_colour: &'static str,
    /// GUI sprite path (`mark/mark_rare`).
    pub texture: &'static str,
    pub replace: Vec<&'static str>,
    pub group: &'static str,
    pub chance: f32,
    pub aspects: Vec<&'static str>,
    pub sort_order: i32,
}

impl Mark {
    /// Mark.getTitle: the title around the name (the name keeps its own colour), in the title colour.
    pub fn title(&self, name: Text) -> Text {
        if self.title.is_empty() {
            return name;
        }
        let colour = u32::from_str_radix(self.title_colour, 16).ok().map(|c| format!("#{c:06X}"));
        let t = Text::translate(self.title, vec![name]);
        match colour {
            Some(c) => t.with_style(crate::battle::ui::style(false, false, Some(&c))),
            None => t,
        }
    }

    /// Mark.getChanceGroup: the group (or the chance as text when there is none) and the chance.
    fn chance_group(&self) -> String {
        if self.group.is_empty() { format!("{:?}", self.chance) } else { self.group.into() }
    }
}

/// Marks.all(), in data file order.
pub fn all() -> &'static [Mark] {
    static T: OnceLock<Vec<Mark>> = OnceLock::new();
    T.get_or_init(|| {
        super::marks_data::MARKS
            .lines()
            .filter_map(|l| {
                let f: Vec<&'static str> = l.split('|').collect();
                let list = |s: &'static str| s.split(',').filter(|x| !x.is_empty()).collect();
                Some(Mark {
                    id: f[0],
                    name: f[1],
                    description: f[2],
                    title: f[3],
                    title_colour: f[4],
                    texture: f[5],
                    replace: list(f[6]),
                    group: f[7],
                    chance: f[8].parse().unwrap_or(0.0),
                    aspects: list(f.get(10)?),
                    sort_order: f.get(11)?.parse().unwrap_or(0),
                })
            })
            .collect()
    })
}

/// Marks.getByIdentifier; a bare path means `cobblemon:` (asIdentifierDefaultingNamespace).
pub fn get(id: &str) -> Option<&'static Mark> {
    if id.is_empty() {
        return None;
    }
    let full = if id.contains(':') { id.to_string() } else { format!("cobblemon:{id}") };
    all().iter().find(|m| m.id == full)
}

/// Pokemon.exchangeMark: giving adds it after removing the marks it replaces; taking also clears the active mark.
pub fn exchange(p: &mut Pokemon, id: &str, give: bool) {
    let Some(m) = get(id) else { return };
    if give {
        for r in &m.replace {
            exchange(p, r, false);
        }
        if !p.marks.iter().any(|x| x == m.id) {
            p.marks.push(m.id.into());
        }
    } else {
        p.marks.retain(|x| x != m.id);
        if p.active_mark == m.id {
            set_active(p, "");
        }
    }
}

/// Pokemon.activeMark's setter: the mark shown as the title ("" for none), and updateAspects with MARK_ASPECT (the
/// old active mark's aspects go, the new one's come).
/// shortcut: the mark aspects live in `Pokemon.aspects` (no aspect providers in this port), so a feature aspect
/// with the same name as a mark aspect would be taken with it; no 1.8.4 mark aspect collides with one.
pub fn set_active(p: &mut Pokemon, id: &str) {
    if let Some(old) = get(&p.active_mark) {
        p.aspects.retain(|a| !old.aspects.contains(&a.as_str()));
    }
    p.active_mark = get(id).map(|m| m.id.to_string()).unwrap_or_default();
    if let Some(new) = get(&p.active_mark) {
        for a in &new.aspects {
            if !p.aspects.iter().any(|x| x == a) {
                p.aspects.push((*a).into());
            }
        }
    }
}

/// Pokemon.addPotentialMark for each known id (molang add_potential_marks).
pub fn add_potential(p: &mut Pokemon, ids: &[&str]) {
    for id in ids {
        if let Some(m) = get(id) {
            if !p.potential_marks.iter().any(|x| x == m.id) {
                p.potential_marks.push(m.id.into());
            }
        }
    }
}

/// Molang add_marks_with_chance: each mark rolls its own chance. True when one was given.
pub fn add_with_chance(p: &mut Pokemon, ids: &[&str], roll: &mut dyn FnMut() -> f64) -> bool {
    let mut applied = false;
    for id in ids {
        if let Some(m) = get(id) {
            if roll() * 100.0 < (m.chance.clamp(0.0, 1.0) * 100.0) as f64 {
                exchange(p, m.id, true);
                applied = true;
            }
        }
    }
    applied
}

/// Pokemon.applyPotentialMarks: the potential marks it doesn't own, grouped by chance group and tried from the
/// rarest group up, one random mark of the first group whose roll passes. The potentials are cleared either way.
/// `roll` gives 0..1.
pub fn apply_potential(p: &mut Pokemon, chance: f64, roll: &mut dyn FnMut() -> f64) -> bool {
    let potentials: Vec<&Mark> = p.potential_marks.iter().filter(|m| !p.marks.contains(m)).filter_map(|m| get(m)).collect();
    if potentials.is_empty() {
        return false;
    }
    let mut groups: Vec<((String, f32), Vec<&Mark>)> = vec![];
    for m in potentials {
        let key = (m.chance_group(), m.chance);
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, g)) => g.push(m),
            None => groups.push((key, vec![m])),
        }
    }
    // toSortedMap(compareBy { it.second }): by chance only, so groups with equal chances collapse into the first.
    groups.sort_by(|a, b| a.0 .1.total_cmp(&b.0 .1));
    groups.dedup_by(|b, a| a.0 .1 == b.0 .1);
    let mut picked = None;
    for ((_, c), g) in &groups {
        let probability = (c.clamp(0.0, 1.0) * 100.0) as f64;
        if roll() * 100.0 / chance < probability {
            picked = Some(g[((roll() * g.len() as f64) as usize).min(g.len() - 1)].id);
            break;
        }
    }
    p.potential_marks.clear();
    match picked {
        Some(id) => {
            exchange(p, id, true);
            true
        }
        None => false,
    }
}

fn roll() -> f64 {
    rand(1_000_000) as f64 / 1_000_000.0
}

const PERSONALITY: &[&str] = &[
    "mark_rare", "mark_uncommon", "mark_personality_absent-minded", "mark_personality_angry", "mark_personality_calmness",
    "mark_personality_charismatic", "mark_personality_crafty", "mark_personality_excited", "mark_personality_ferocious",
    "mark_personality_flustered", "mark_personality_jittery", "mark_personality_joyful", "mark_personality_intellectual",
    "mark_personality_intense", "mark_personality_kindly", "mark_personality_scowling", "mark_personality_rowdy",
    "mark_personality_peeved", "mark_personality_pumped-up", "mark_personality_smiley", "mark_personality_teary",
    "mark_personality_upbeat", "mark_personality_zoned-out", "mark_personality_humble", "mark_personality_prideful",
    "mark_personality_slump", "mark_personality_thorny", "mark_personality_unsure", "mark_personality_vigor",
    "mark_personality_zero_energy",
];

/// What the spawn callbacks read about the place and time.
pub struct Place {
    pub y: f64,
    /// Level time of day, 0..24000.
    pub time: i64,
    pub raining: bool,
    pub thundering: bool,
    pub raining_here: bool,
    pub snowing_here: bool,
    pub tag: Box<dyn Fn(&str) -> bool>,
}

/// callbacks/pokemon_entity_spawn/apply_marks.molang: the Mini Mark for an XS non-alpha, the Jumbo Mark for an XL
/// or an alpha (add_marks: exchangeMark, not a potential).
pub fn spawn_size_marks(p: &mut Pokemon) {
    let alpha = crate::spawn::alpha::is_alpha(p);
    let size = crate::spawn::alpha::size_category(crate::spawn::alpha::scale(p));
    if size == "XS" && !alpha {
        exchange(p, "cobblemon:mark_mini", true);
    }
    if size == "XL" || alpha {
        exchange(p, "cobblemon:mark_jumbo", true);
    }
}

/// callbacks/pokemon_entity_spawn/apply_potential_marks.molang.
pub fn spawn_potentials(p: &mut Pokemon, at: &Place) {
    let mut add = |id: &str| add_potential(p, &[id]);
    let not_cold_or_sandy = !(at.tag)("cobblemon:is_freezing") && !(at.tag)("cobblemon:is_sandy");
    if not_cold_or_sandy && at.raining_here && !at.thundering {
        add("mark_weather_rainy");
    }
    if not_cold_or_sandy && at.raining_here && at.thundering {
        add("mark_weather_stormy");
    }
    let overworld = (at.tag)("minecraft:is_overworld");
    if overworld && at.y > 191.0 {
        add("mark_weather_cloudy");
    }
    if (at.tag)("minecraft:increased_fire_burnout") {
        add("mark_weather_misty");
    }
    if ((at.tag)("minecraft:snow_golem_melts") || (at.tag)("cobblemon:is_arid")) && !at.raining_here && (6000..=12000).contains(&at.time) {
        add("mark_weather_dry");
    }
    if (at.tag)("cobblemon:is_sandy") && (at.raining || at.thundering) {
        add("mark_weather_sandstorm");
    }
    if at.snowing_here && !at.thundering {
        add("mark_weather_snowy");
    }
    if at.snowing_here && at.thundering {
        add("mark_weather_blizzard");
    }
    if overworld {
        match at.time {
            22300..=23999 | 0..=5999 => add("mark_time_dawn"),
            6000..=11833 => add("mark_time_lunchtime"),
            11834..=13701 => add("mark_time_dusk"),
            13702..=22299 => add("mark_time_sleepy-time"),
            _ => {}
        }
    }
    add_potential(p, PERSONALITY);
}

// MotionBlocking includes glass roofs that can_see_sky alone would miss.
// Values are the first free Y in each column, stored in x + z * 16 order.
fn above_roof(map: &[i16], [x, y, z]: [i32; 3]) -> bool {
    let index = x.rem_euclid(16) + 16 * z.rem_euclid(16);
    map.get(index as usize).is_some_and(|height| y >= i32::from(*height))
}

#[test]
fn snow_mark_requires_clear_column_even_at_negative_coordinates() {
    let mut map = [64; 256];
    map[15 + 16 * 2] = 73;
    assert!(!above_roof(&map, [-17, 72, -14]));
    assert!(above_roof(&map, [-17, 73, -14]));
    assert!(above_roof(&map, [-16, 64, -14]));
    assert!(!above_roof(&[], [0, 64, 0]));
}

/// The natural-spawn hook (CobblemonEvents.ENTITY_SPAWN callbacks, apply_marks then apply_potential_marks, in file
/// order) for a Pokémon about to be saved on its entity.
pub fn on_spawn(host: &dyn mod_api::Host, level: LevelRef, pos: [f64; 3], p: &mut Pokemon) {
    spawn_size_marks(p);
    let b = [pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32];
    let biome = level.biome_at(host, b).unwrap_or_default();
    let raining = level.is_raining(host).unwrap_or(false);
    let local_rain = level.is_raining_at(host, b);
    let raining_here = local_rain == Some(true);
    let tag = |t: &str| level.biome_in_tag(host, &biome, t).unwrap_or(false);
    // is_raining_at applies the biome's height and frozen-ocean adjustments; a biome with precipitation
    // under open sky that currently gets no rain receives snow, even if a pack gave it no snowy tag.
    let snowing_here = raining && local_rain == Some(false) && level.can_see_sky(host, b) == Some(true)
        && level.biome_properties(host, &biome).is_some_and(|climate| climate.has_precipitation)
        && host.chunk(level, [b[0].div_euclid(16), b[2].div_euclid(16)])
            .and_then(|chunk| chunk.heightmap(host, mod_api::Heightmap::MotionBlocking))
            .is_some_and(|map| above_roof(&map, b));
    let tags: HashMap<&str, bool> = [
        "cobblemon:is_freezing", "cobblemon:is_sandy", "cobblemon:is_arid", "minecraft:is_overworld",
        "minecraft:increased_fire_burnout", "minecraft:snow_golem_melts",
    ]
    .into_iter()
    .map(|t| (t, tag(t)))
    .collect();
    let at = Place {
        y: pos[1],
        time: level.day_time(host).unwrap_or(0).rem_euclid(24000),
        raining,
        thundering: level.is_thundering(host).unwrap_or(false),
        raining_here,
        snowing_here,
        tag: Box::new(move |t| tags.get(t).copied().unwrap_or(false)),
    };
    spawn_potentials(p, &at);
}

/// The pokemon_captured callbacks: apply_marks.molang, then remove_aspects.molang (the honey and Poké Snack
/// aspects a lure left on it).
pub fn on_capture(p: &mut Pokemon) {
    apply_potential(p, 1.0, &mut roll);
    p.aspects.retain(|a| a != "honey_drenched" && a != "poke_snack_crumbed");
}

/// FishingSpawnCause.alterMarksAttempt (a bait's mark_chance): with no marks yet, the potential marks rolled at
/// 1 + value / 100 times their chance.
pub fn bait_marks(p: &mut Pokemon, value: f64) {
    if p.marks.is_empty() {
        apply_potential(p, 1.0 + value / 100.0, &mut roll);
    }
}

/// callbacks/fossil_revived/apply_marks.molang: personality, rare/uncommon and revival marks, applied when a player
/// took it.
pub fn on_fossil_revived(p: &mut Pokemon, by_player: bool) {
    add_potential(p, PERSONALITY);
    add_potential(p, &["mark_revival"]);
    if by_player {
        apply_potential(p, 1.0, &mut roll);
    }
}

/// callbacks/bobber_spawn_pokemon_post/apply_marks.molang: the Fishing Mark becomes possible, rolled at capture.
/// (A bait's mark effect, FishingSpawnCause.alterMarksAttempt, runs before this with no potentials yet: a no-op;
/// on lure spawns it runs after the spawn callbacks, so it rolls their potentials.)
pub fn on_fished(p: &mut Pokemon) {
    add_potential(p, &["mark_fishing"]);
}

// ---- partner mark (callbacks/player_tick_pre/partner_mark.molang) ---------------------------------------------

const STEPS_REQUIRED: f64 = 10000.0;
const FRIENDSHIP_REQUIRED: u32 = 200;
const MOVE_STATS: &[&str] = &[
    "minecraft:walk_one_cm", "minecraft:crouch_one_cm", "minecraft:sprint_one_cm", "minecraft:walk_on_water_one_cm",
    "minecraft:fall_one_cm", "minecraft:climb_one_cm", "minecraft:fly_one_cm", "minecraft:walk_under_water_one_cm",
    "minecraft:minecart_one_cm", "minecraft:boat_one_cm", "minecraft:pig_one_cm", "minecraft:horse_one_cm",
    "minecraft:aviate_one_cm", "minecraft:swim_one_cm", "minecraft:strider_one_cm",
    "cobblemon:riding_land", "cobblemon:riding_air", "cobblemon:riding_liquid",
];

/// Every 10 s (the callback's `game_time % 200`; counted in server ticks here): each 10000 blocks travelled, party
/// Pokémon with 200+ friendship roll the Partner Mark.
pub fn partner_tick(host: &mut dyn ServerHost) {
    static TICKS: Mutex<u64> = Mutex::new(0);
    {
        let mut t = TICKS.lock().unwrap();
        *t += 1;
        if *t % 200 != 0 {
            return;
        }
    }
    for player in host.players().server_players() {
        // The callback also adds cobblemon:riding_land/air/liquid, which 1.8.4 registers but never awards (always 0).
        let total: f64 = MOVE_STATS.iter().map(|s| player.stat(&*host, mod_api::StatType::Custom, s).unwrap_or(0) as f64).sum::<f64>() / 100.0;
        let uuid = player.uuid();
        // t.player_data.last_partner_mark_check, saved with the player's MoLang data (0 at first).
        let last = crate::npc::player_data_num(host, uuid, "last_partner_mark_check", Some(total));
        if (total / STEPS_REQUIRED).floor() > (last / STEPS_REQUIRED).floor() {
            let mut party = load(host, uuid);
            let mut changed = false;
            for p in party.iter_mut().filter(|p| p.friendship >= FRIENDSHIP_REQUIRED) {
                changed |= add_with_chance(p, &["mark_partner"], &mut roll);
            }
            if changed {
                save(host, uuid, &party);
            }
        }
    }
}

// ---- commands ------------------------------------------------------------------------------------------------

pub const COMMANDS: [&str; 3] = ["givemark", "takemark", "giveallmarks"];

/// CobblemonPermissions.CHANGE_MARK is an operator-level permission.
pub fn register_commands(out: &mut Vec<mod_api::Command>) {
    out.push(mod_api::Command::op("givemark <player:player> <slot:integer> <mark:id>", 2));
    out.push(mod_api::Command::op("takemark <player:player> <slot:integer> <mark:id>", 2));
    out.push(mod_api::Command::op("giveallmarks <player:player> <slot:integer>", 2));
}

fn red(t: Text) -> Text {
    t.with_style(crate::battle::ui::style(false, false, Some("red")))
}

pub fn run_command(host: &mut dyn ServerHost, source: &CommandSource, cmd: &CommandInvocation) -> Flow {
    let line = command(host, source, cmd);
    let _ = host.commands().feedback(line);
    Flow::Cancel
}

fn command(host: &mut dyn ServerHost, source: &CommandSource, cmd: &CommandInvocation) -> Text {
    let Some(Arg::Player(target)) = cmd.argument("player").cloned() else { return Text::literal("") };
    let target: PlayerRef = target;
    let slot = match cmd.argument("slot") {
        Some(Arg::Integer(n)) => *n,
        _ => 0,
    };
    let uuid = target.uuid();
    let who = Text::literal(target.name(&*host).unwrap_or_default());
    let mut party = load(host, uuid);
    // PartySlotArgumentType: 1..6 with a Pokémon there.
    if slot < 1 || slot > super::PARTY_SIZE as i32 || slot as usize > party.len() {
        return red(Text::translate("cobblemon.command.general.invalid-party-slot", vec![Text::literal(slot.to_string())]));
    }
    let p = &mut party[slot as usize - 1];
    let mark = match cmd.argument("mark") {
        Some(Arg::String(s)) => Some(s.clone()),
        _ => None,
    };
    let lit = cmd.literals.first().map(String::as_str).unwrap_or("");
    let line = match lit {
        "giveallmarks" => {
            p.marks = all().iter().map(|m| m.id.to_string()).collect();
            Text::translate("cobblemon.command.giveallmarks", vec![who, p.name()])
        }
        _ => {
            let Some(m) = mark.as_deref().and_then(get) else {
                return red(Text::translate("argument.id.unknown", vec![Text::literal(mark.unwrap_or_default())]));
            };
            let mark_name = Text::translate(m.name, vec![]);
            let has = p.marks.iter().any(|x| x == m.id);
            if lit == "givemark" {
                if has {
                    return red(Text::translate("cobblemon.command.givemark.already_has", vec![who, p.name(), mark_name]));
                }
                exchange(p, m.id, true);
                Text::translate("cobblemon.command.givemark", vec![who, p.name(), mark_name])
            } else {
                if !has {
                    return red(Text::translate("cobblemon.command.takemark.does_not_have", vec![who, p.name(), mark_name]));
                }
                exchange(p, m.id, false);
                Text::translate("cobblemon.command.takemark", vec![mark_name, who, p.name()])
            }
        }
    };
    save(host, uuid, &party);
    // The target hears it too when someone else ran it.
    let me = matches!(source, CommandSource::Player { player, .. } if player.uuid() == uuid);
    if !me {
        let _ = target.tell(host, line.clone());
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_and_exchange() {
        assert_eq!(all().len(), 168);
        let rare = get("mark_rare").unwrap();
        assert_eq!((rare.group, rare.chance, rare.texture), ("rare", 0.001, "mark/mark_rare"));
        let mut p = Pokemon::new("bulbasaur", 5).unwrap();
        exchange(&mut p, "cobblemon:ribbon_memory_battle", true);
        p.active_mark = "cobblemon:ribbon_memory_battle".into();
        exchange(&mut p, "cobblemon:ribbon_memory_battle_gold", true);
        assert_eq!(p.marks, ["cobblemon:ribbon_memory_battle_gold"]);
        assert!(p.active_mark.is_empty());
        assert_eq!(Pokemon::from_json(&p.to_json()), Some(p));
    }

    #[test]
    fn potentials_roll_rarest_group_first() {
        let mut p = Pokemon::new("bulbasaur", 5).unwrap();
        add_potential(&mut p, &["mark_rare", "mark_uncommon", "nonsense"]);
        assert_eq!(p.potential_marks.len(), 2);
        // A roll of 0 passes the rarest group (rare, 0.1%) first.
        assert!(apply_potential(&mut p, 1.0, &mut || 0.0));
        assert_eq!(p.marks, ["cobblemon:mark_rare"]);
        assert!(p.potential_marks.is_empty());
        // A high roll fails every group and still clears the potentials.
        add_potential(&mut p, &["mark_uncommon"]);
        assert!(!apply_potential(&mut p, 1.0, &mut || 0.99));
        assert!(p.potential_marks.is_empty() && p.marks.len() == 1);
    }

    #[test]
    fn active_mark_aspects_and_capture() {
        let mut p = Pokemon::new("bulbasaur", 5).unwrap();
        exchange(&mut p, "mark_alpha", true);
        set_active(&mut p, "cobblemon:mark_alpha");
        assert!(p.aspects.iter().any(|a| a == "alpha_eyes"));
        set_active(&mut p, "cobblemon:mark_curry");
        assert!(!p.aspects.iter().any(|a| a == "alpha_eyes") && p.active_mark == "cobblemon:mark_curry");
        set_active(&mut p, "cobblemon:mark_alpha");
        exchange(&mut p, "mark_alpha", false);
        assert!(p.active_mark.is_empty() && !p.aspects.iter().any(|a| a == "alpha_eyes"));
        p.aspects.extend(["honey_drenched".to_string(), "poke_snack_crumbed".to_string()]);
        on_capture(&mut p);
        assert!(!p.aspects.iter().any(|a| a == "honey_drenched" || a == "poke_snack_crumbed"));
        // mark_chance: no marks yet, a roll of 0 takes the rarest potential.
        add_potential(&mut p, &["mark_rare"]);
        bait_marks(&mut p, 50.0);
        assert!(p.potential_marks.is_empty());
    }

    #[test]
    fn size_marks() {
        let mut p = Pokemon::new("bulbasaur", 5).unwrap();
        crate::spawn::alpha::set_scale(&mut p, 0.95);
        spawn_size_marks(&mut p);
        assert_eq!(p.marks, ["cobblemon:mark_mini"]);
        let mut q = Pokemon::new("bulbasaur", 5).unwrap();
        crate::spawn::alpha::set_scale(&mut q, 1.0);
        crate::spawn::alpha::set_alpha(&mut q, true);
        spawn_size_marks(&mut q);
        assert!(q.marks.iter().any(|m| m == "cobblemon:mark_jumbo") && !q.marks.iter().any(|m| m == "cobblemon:mark_mini"));
    }

    #[test]
    fn spawn_rules() {
        let mut p = Pokemon::new("bulbasaur", 5).unwrap();
        let at = Place { y: 200.0, time: 7000, raining: false, thundering: false, raining_here: false, snowing_here: false,
            tag: Box::new(|t| t == "minecraft:is_overworld") };
        spawn_potentials(&mut p, &at);
        assert!(p.potential_marks.iter().any(|m| m == "cobblemon:mark_weather_cloudy"));
        assert!(p.potential_marks.iter().any(|m| m == "cobblemon:mark_time_lunchtime"));
        assert!(!p.potential_marks.iter().any(|m| m == "cobblemon:mark_time_dawn"));
        assert_eq!(p.potential_marks.len(), 2 + PERSONALITY.len());
    }
}
