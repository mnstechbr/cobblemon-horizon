//! The player's party (Cobblemon's PlayerPartyStore): up to six Pokémon in a player attachment, saved with the
//! player. `/givepokemon <properties>` (alias `pokegive`) and `/healpokemon` as Cobblemon's commands.
pub mod client;
pub(crate) mod data;
pub mod drops;
mod drops_data;
pub mod heal;
pub mod marks;
mod marks_data;
pub mod sendout;
pub(crate) mod summary_tabs;

use std::collections::HashMap;
use std::sync::OnceLock;

use mod_api::{AttachmentCodec, AttachmentType, CommandSource, Compound, Holder, PayloadBytes, PayloadId, PlayerRef, ServerHost, Tag, Text};
use serde_json::{json, Value};

use crate::battle::team::{BattleMon, MoveSlot};

pub const PARTY_SIZE: usize = 6;
/// Sâ†’C: the party as JSON (`client_view`) whenever it changes, and at login.
pub const SYNC: &str = "cobblemon:party";
/// Cobblemon config maxPokemonLevel.
/// Cobblemon config maxPokemonLevel.
#[allow(non_snake_case)]
pub(crate) fn MAX_LEVEL() -> u32 {
    crate::config::get().maxPokemonLevel as u32
}
pub(crate) const NATURES: &[&str] = &[
    "hardy", "lonely", "brave", "adamant", "naughty", "bold", "docile", "relaxed", "impish", "lax", "timid", "hasty",
    "serious", "jolly", "naive", "modest", "mild", "quiet", "bashful", "rash", "calm", "gentle", "sassy", "careful", "quirky",
];

pub struct SpeciesData {
    pub base_hp: u32,
    pub abilities: Vec<String>,
    /// -1 genderless.
    pub male_ratio: f32,
    pub level_moves: Vec<(u32, String)>,
    /// hp, atk, def, spa, spd, spe.
    pub base: [u32; 6],
    pub types: Vec<String>,
    pub exp_group: String,
    pub base_exp: u32,
    pub dex: u32,
    pub catch_rate: u32,
    /// The `h:` abilities (HiddenAbility, Priority.LOW).
    pub hidden_abilities: Vec<String>,
    /// Species.weight, in hectograms (as the species JSON gives it).
    pub weight: f64,
}

pub struct MoveData {
    pub kind: String,
    /// physical, special, status.
    pub category: String,
    pub pp: u32,
    pub name: String,
    pub power: u32,
    /// 0 never misses.
    pub accuracy: u32,
    /// MoveTemplate.effectChances: each secondary effect's chance in percent, in order.
    pub effect_chances: Vec<f64>,
}

pub fn species(name: &str) -> Option<&'static SpeciesData> {
    static T: OnceLock<HashMap<&'static str, SpeciesData>> = OnceLock::new();
    T.get_or_init(|| {
        data::SPECIES
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split('|').collect();
                let n = |i: usize, d: u32| f.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
                let mut base = [50; 6];
                for (b, v) in base.iter_mut().zip(f.get(5).unwrap_or(&"").split(',')) {
                    *b = v.parse().unwrap_or(50);
                }
                let moves = f[4].split(',').filter_map(|m| m.split_once(':')).map(|(l, m)| (l.parse().unwrap_or(1), m.to_owned()));
                Some((f[0], SpeciesData {
                    base_hp: f[1].parse().ok()?,
                    abilities: f[2].split(',').filter(|a| !a.is_empty()).map(Into::into).collect(),
                    male_ratio: f[3].parse().unwrap_or(0.5),
                    level_moves: moves.collect(),
                    base,
                    types: f.get(6).unwrap_or(&"normal").split(',').map(Into::into).collect(),
                    exp_group: f.get(7).unwrap_or(&"medium_fast").to_string(),
                    base_exp: n(8, 50),
                    dex: n(9, 0),
                    catch_rate: n(10, 45),
                    hidden_abilities: f.get(11).unwrap_or(&"").split(',').filter(|a| !a.is_empty()).map(Into::into).collect(),
                    weight: f.get(12).and_then(|v| v.parse().ok()).unwrap_or(1.0),
                }))
            })
            .collect()
    })
    .get(name)
}

/// The form's key in the generated tables: `species/FormName` for a non-standard form (Species.getForm on the
/// aspects), else the species.
pub fn form_key(species: &str, aspects: &[String]) -> String {
    match crate::pokedex::data().species.get(species).map(|s| (s, s.form(aspects))) {
        Some((s, f)) if !std::ptr::eq(f, &s.forms[0]) => format!("{species}/{}", f.name),
        _ => species.into(),
    }
}

/// FormData for `species` with `aspects` (every getter already falls back to the species').
pub fn form_data(species: &str, aspects: &[String]) -> Option<&'static SpeciesData> {
    self::species(&form_key(species, aspects)).or_else(|| self::species(species))
}

pub fn move_data(id: &str) -> Option<&'static MoveData> {
    static T: OnceLock<HashMap<&'static str, MoveData>> = OnceLock::new();
    T.get_or_init(|| {
        data::MOVES
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split('|').collect();
                let n = |i: usize| f.get(i).and_then(|v| v.parse().ok()).unwrap_or(0);
                let effect_chances = f.get(7).unwrap_or(&"").split(',').filter_map(|c| c.parse().ok()).collect();
                Some((f[0], MoveData { kind: f[2].into(), category: f[3].into(), pp: f[4].parse().ok()?, name: f[1].into(), power: n(5), accuracy: n(6), effect_chances }))
            })
            .collect()
    })
    .get(id)
}

/// AbilityTypeChanger.performChange's pick: the Ability Capsule (`patch` false) moves between common abilities; the
/// Ability Patch turns a common ability into a hidden one and a hidden one back into a common one. None when the
/// current ability is not one of the species' (forced) or there is nothing else to pick.
pub fn ability_change(p: &Pokemon, patch: bool) -> Option<String> {
    let s = p.data()?;
    let hidden = s.hidden_abilities.contains(&p.ability);
    if !hidden && !s.abilities.contains(&p.ability) || hidden && !patch {
        return None;
    }
    let pool = if hidden || !patch { &s.abilities } else { &s.hidden_abilities };
    let picks: Vec<&String> = pool.iter().filter(|a| **a != p.ability).collect();
    (!picks.is_empty()).then(|| picks[rand(picks.len() as u32) as usize].clone())
}

/// ExperienceGroups.getExperience: total experience at the start of `level`.
pub fn exp_for(group: &str, level: u32) -> u32 {
    let n = level as i64;
    if n <= 1 {
        return 0;
    }
    let c = n * n * n;
    let e = match group {
        "erratic" if n < 50 => c * (100 - n) / 50,
        "erratic" if n < 68 => c * (150 - n) / 100,
        "erratic" if n < 98 => c * ((1911 - 10 * n) / 3) / 500,
        "erratic" => c * (160 - n) / 100,
        "fast" => 4 * c / 5,
        "medium_slow" => (c * 6 / 5 - 15 * n * n + 100 * n - 140).max(0),
        "slow" => 5 * c / 4,
        "fluctuating" if n < 15 => c * ((n + 1) / 3 + 24) / 50,
        "fluctuating" if n < 36 => c * (n + 14) / 50,
        "fluctuating" => c * (n / 2 + 32) / 50,
        _ => c,
    };
    e as u32
}

/// ExperienceGroup.getLevel: the highest level whose threshold `exp` reaches.
pub fn level_for(group: &str, exp: u32) -> u32 {
    (1..=MAX_LEVEL()).take_while(|&l| exp_for(group, l) <= exp).last().unwrap_or(1)
}

pub fn rand(n: u32) -> u32 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static S: AtomicU64 = AtomicU64::new(0);
    let mut x = S.load(Ordering::Relaxed);
    if x == 0 {
        x = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1;
    }
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    S.store(x, Ordering::Relaxed);
    ((x >> 32) % n.max(1) as u64) as u32
}

pub const DEFAULT_BALL: &str = "cobblemon:poke_ball";
/// SetNicknameHandler.MAX_NAME_LENGTH.
pub const MAX_NAME_LENGTH: usize = 12;
/// config maxDynamaxLevel.
pub const MAX_DMAX_LEVEL: u32 = 10;

#[derive(Clone, Debug, PartialEq)]
pub struct Pokemon {
    pub uuid: String,
    pub species: String,
    pub level: u32,
    pub nature: String,
    pub ability: String,
    /// Showdown's M, F or N.
    pub gender: String,
    /// hp, atk, def, spa, spd, spe.
    pub ivs: [u32; 6],
    pub moves: Vec<MoveSlot>,
    pub hp: u32,
    pub exp: u32,
    /// The held item's id (`cobblemon:leftovers`), empty for none.
    pub held_item: String,
    /// Persistent status as Showdown names it (par, slp, frz, brn, psn, tox), empty for none.
    pub status: String,
    /// hp, atk, def, spa, spd, spe.
    pub evs: [u32; 6],
    pub friendship: u32,
    /// A mint's nature, which overrides `nature` for stats and battles (Pokemon.mintedNature).
    pub minted_nature: String,
    /// Moves it knew and left (Pokemon.benchedMoves), relearnable from the summary.
    pub benched: Vec<String>,
    /// Evolution ids waiting for the player (Pokemon.evolutionProxy pending).
    pub pending: Vec<String>,
    pub shiny: bool,
    /// Species-feature aspects ("alolan", "bluestriped"); crate::aspects::full adds shiny and gender.
    pub aspects: Vec<String>,
    /// Original trainer's uuid and name (Pokemon.originalTrainer / originalTrainerName), empty until owned.
    pub ot: String,
    pub ot_name: String,
    /// Friendship cached when it left its OT in a trade (Pokemon.cacheFriendship), restored if it comes back.
    pub ot_friendship: Option<u32>,
    pub tradeable: bool,
    /// The pasture tether id it roams under (Pokemon.tetheringId), empty for none.
    pub tethering: String,
    /// PokemonProperties values with no field of their own (crate::properties::EXTRA_KEYS: labels and the custom
    /// flags), as JSON.
    pub extra: serde_json::Map<String, Value>,
    /// IVs.hyperTrainedIVs: the hyper trained value per stat slot, which battles and stats use instead.
    pub hyper_ivs: [Option<u32>; 6],
    /// IntSpeciesFeatures by key (blocks_traveled, gimmighoul_netherite...).
    pub int_features: std::collections::BTreeMap<String, i32>,
    /// EvolutionProgress: (kind "defeat" or "use_move", target properties or move id, amount).
    pub evolution_progress: Vec<(String, String, u32)>,
    /// Pokemon.nickname, empty for none (getDisplayName falls back to the species name). At most 12 characters.
    pub nickname: String,
    /// Pokemon.caughtBall as the ball item's id (`cobblemon:great_ball`); POKE_BALL by default.
    pub caught_ball: String,
    /// Pokemon.teraType: the elemental type's name (TeraTypes.forElementalType(primaryType) by default).
    pub tera_type: String,
    /// Pokemon.dmaxLevel, 0..=10 (config maxDynamaxLevel).
    pub dmax_level: u32,
    pub gmax_factor: bool,
    /// Mark ids (`cobblemon:mark_rare`) it owns, the one it shows as its title, and the ones it may still roll
    /// (Pokemon.marks, activeMark, potentialMarks).
    pub marks: Vec<String>,
    pub active_mark: String,
    pub potential_marks: Vec<String>,
    /// Pokemon.cosmeticItem's id, empty for none.
    pub cosmetic_item: String,
    /// Move.raisedPpStages per move id (0..=3); moves not listed have none.
    pub pp_ups: Vec<(String, u32)>,
    /// Whether `ability` is one of the species' hidden abilities (the ability's Priority.LOW / HiddenAbilityType).
    pub hidden_ability: bool,
    /// PersistentStatusContainer.secondsLeft; None until the out-of-battle tick gives a new status its period.
    pub status_timer: Option<u32>,
    /// Pokemon.faintedTimer, None while not fainted (armed at the first second it is seen fainted).
    pub faint_timer: Option<i32>,
    /// Pokemon.healTimer (-1 when idle).
    pub heal_timer: i32,
    /// Pokemon.isAlpha; change it with set_alpha, which keeps the alpha mark, the `alpha` aspect (ALPHA_ASPECT) and
    /// the scale in step.
    pub is_alpha: bool,
    /// Pokemon.scaleModifier (at least 0.05); effective_scale adds the baby and alpha sizes.
    pub scale_modifier: f32,
    /// Pokemon.currentFullness, 0..=max_fullness().
    pub fullness: u32,
    /// Pokemon.markings: the summary's six markings, each 0 (off), 1 or 2.
    pub markings: [u8; 6],
    /// Pokemon.rideStamina (0..=1): kept between rides, applied when mounting.
    pub ride_stamina: f32,
    /// Pokemon.interactionCooldowns: ticks left per interaction grouping (`cobblemon:shears`).
    pub interaction_cooldowns: std::collections::BTreeMap<String, i32>,
    /// Pokemon.rideBoosts: RidingStat name (`SPEED`) -> points, each within 0..=getMaxRideBoost (riding::boost).
    pub ride_boosts: std::collections::HashMap<String, f32>,
    /// The held stack's item NBT (count 1, components and all) as hex network bytes when it has components; empty
    /// for a plain stack. Only used while its id is still `held_item` (held_stack), so id-only writers stay safe.
    pub held_item_nbt: String,
    /// Pokemon.heldItemVisible: the Summary's eye button; a hidden item is not shown on the entity.
    pub held_item_visible: bool,
    /// Pokemon.canDropHeldItem's field (read it through can_drop_held_item): swapHeldItem's aiCanDrop.
    pub can_drop_held_item: bool,
}

/// RidingStat.entries, the order of the summary's ride pentagon (clockwise from the top).
pub const RIDE_STATS: [&str; 5] = ["ACCELERATION", "SKILL", "SPEED", "STAMINA", "JUMP"];

/// The alpha mark isAlpha's setter gives and makes active.
pub const ALPHA_MARK: &str = "cobblemon:mark_alpha";
/// ALPHA_ASPECT.
pub const ALPHA_ASPECT: &str = "alpha";

/// UUID.randomUUID's text form (version 4).
pub fn new_uuid() -> String {
    let r = || rand(u32::MAX);
    format!("{:08x}-{:04x}-4{:03x}-{:04x}-{:08x}{:04x}", r(), r() & 0xffff, r() & 0xfff, 0x8000 | (r() & 0x3fff), r(), r() & 0xffff)
}

impl Pokemon {
    /// Pokemon() + PokemonProperties.apply: random nature, IVs, gender and non-hidden ability; moves from the wild
    /// moveset builder (Pokemon.initializeMovesetFromDefault).
    pub fn new(species_name: &str, level: u32) -> Option<Pokemon> {
        let s = species(species_name)?;
        let uuid = new_uuid();
        let gender = if s.male_ratio < 0.0 { "N" } else if (rand(1000) as f32) < s.male_ratio * 1000.0 { "M" } else { "F" };
        let mut p = Pokemon {
            uuid,
            species: species_name.into(),
            level: level.clamp(1, MAX_LEVEL()),
            nature: NATURES[rand(NATURES.len() as u32) as usize].into(),
            ability: s.abilities.get(rand(s.abilities.len() as u32) as usize).cloned().unwrap_or_default(),
            gender: gender.into(),
            ivs: [0; 6].map(|_| rand(32)),
            moves: vec![],
            hp: 0,
            exp: 0,
            held_item: String::new(),
            status: String::new(),
            evs: [0; 6],
            friendship: crate::evolution::base_friendship(species_name),
            minted_nature: String::new(),
            benched: vec![],
            pending: vec![],
            shiny: rand(crate::aspects::SHINY_RATE()) == 0,
            aspects: crate::aspects::defaults(species_name),
            ot: String::new(),
            ot_name: String::new(),
            ot_friendship: None,
            tradeable: true,
            tethering: String::new(),
            extra: Default::default(),
            hyper_ivs: [None; 6],
            int_features: Default::default(),
            evolution_progress: vec![],
            nickname: String::new(),
            caught_ball: DEFAULT_BALL.into(),
            tera_type: s.types.first().cloned().unwrap_or_else(|| "normal".into()),
            dmax_level: 0,
            gmax_factor: false,
            marks: vec![],
            active_mark: String::new(),
            potential_marks: vec![],
            cosmetic_item: String::new(),
            pp_ups: vec![],
            hidden_ability: false,
            status_timer: None,
            faint_timer: None,
            heal_timer: -1,
            is_alpha: false,
            scale_modifier: 1.0,
            fullness: 0,
            markings: [0; 6],
            ride_stamina: 1.0,
            interaction_cooldowns: Default::default(),
            ride_boosts: Default::default(),
            held_item_nbt: String::new(),
            held_item_visible: true,
            can_drop_held_item: false,
        };
        // Pokemon.initialize: initializeMovesetFromDefault, from the form of the default aspects.
        p.moves = crate::ai::moveset::build(crate::ai::moveset::WILD, &p);
        p.hp = p.max_hp();
        p.exp = exp_for(&s.exp_group, p.level);
        Some(p)
    }

    /// Pokemon.isAlpha's setter: an alpha gets the alpha mark as its active mark; losing it takes the mark away and
    /// resets the scale. The `alpha` aspect follows (updateAspects).
    pub fn set_alpha(&mut self, value: bool) {
        if self.is_alpha == value {
            return;
        }
        self.is_alpha = value;
        if !value {
            self.scale_modifier = 1.0;
        }
        marks::exchange(self, ALPHA_MARK, value);
        if value {
            marks::set_active(self, ALPHA_MARK);
        }
        self.aspects.retain(|a| a != ALPHA_ASPECT);
        if value {
            self.aspects.push(ALPHA_ASPECT.into());
        }
    }

    /// Pokemon.swapHeldItem's write for an item id (a plain stack of one): the AI may drop it when `ai_can_drop` or
    /// when nothing is held.
    pub fn set_held_item(&mut self, id: impl Into<String>, ai_can_drop: bool) {
        self.held_item = id.into();
        self.held_item_nbt.clear();
        self.can_drop_held_item = self.held_item.is_empty() || ai_can_drop;
    }

    /// Pokemon.swapHeldItem with a real stack: one of it is held, components kept.
    pub fn hold_stack(&mut self, host: &dyn mod_api::Host, stack: Option<&mod_api::ItemStack>, ai_can_drop: bool) {
        let Some(s) = stack else { return self.set_held_item("", ai_can_drop) };
        self.set_held_item(s.item().id(host), ai_can_drop);
        if s.components().is_some() {
            let mut one = s.clone();
            let _ = one.set_count(1);
            let bytes = one.to_nbt(host).and_then(|c| mod_api::Tag::Compound(c).to_network_bytes().ok()).unwrap_or_default();
            self.held_item_nbt = bytes.iter().map(|b| format!("{b:02x}")).collect();
        }
    }

    /// Pokemon.heldItem(): the held stack with its components; None when nothing is held.
    pub fn held_stack(&self, host: &dyn mod_api::Host) -> Option<mod_api::ItemStack> {
        if self.held_item.is_empty() {
            return None;
        }
        let bytes: Vec<u8> = (0..self.held_item_nbt.len() / 2).filter_map(|i| u8::from_str_radix(&self.held_item_nbt[2 * i..2 * i + 2], 16).ok()).collect();
        let full = mod_api::Tag::from_network_bytes(&bytes, None).ok().and_then(|(t, _)| match t {
            mod_api::Tag::Compound(c) => mod_api::ItemStack::from_nbt(host, &c),
            _ => None,
        });
        full.filter(|s| s.item().id(host) == self.held_item)
            .or_else(|| host.item_key(&mod_api::Identifier::parse(&self.held_item).ok()?).map(mod_api::ItemStack::of))
    }

    /// Pokemon.canDropHeldItem.
    pub fn can_drop_held_item(&self) -> bool {
        self.can_drop_held_item || self.held_item.is_empty()
    }

    /// Pokemon.scaleModifier's setter.
    pub fn set_scale_modifier(&mut self, value: f32) {
        self.scale_modifier = value.max(0.05);
    }

    /// Pokemon.initializeScale: 1 for an alpha, else an intrinsic size between the config bounds, rounded to a tenth
    /// of a percent (setIntrinsicScale).
    pub fn initialize_scale(&mut self) {
        if self.is_alpha {
            self.scale_modifier = 1.0;
            return;
        }
        let c = crate::config::get();
        let r = rand(1_000_000) as f64 / 1_000_000.0;
        let value = (c.pokemonIntrinsicSizeMin + (c.pokemonIntrinsicSizeMax - c.pokemonIntrinsicSizeMin) * r) as f32;
        let rounded = ((value - 1.0) * 100.0 * 10.0).round() / 10.0;
        self.set_scale_modifier(1.0 + rounded / 100.0);
    }

    /// Pokemon.effectiveScale: an alpha's size from its hitbox, else the scale modifier times the baby size (config
    /// babyPokemonSizeMultiplier at level 1, growing to 1 at babyPokemonLevelDuration).
    pub fn effective_scale(&self) -> f32 {
        if self.is_alpha {
            let aspects = self.all_aspects();
            let base = crate::aspects::form(&self.species, &aspects).map_or(1.0, |f| f.hitbox[0].max(f.hitbox[1]) * f.base_scale);
            return (1.1 + 0.8 * 0.5f64.powf((base as f64).clamp(0.25, 5.0))) as f32;
        }
        let c = crate::config::get();
        let (min, duration) = (c.babyPokemonSizeMultiplier as f32, c.babyPokemonLevelDuration);
        let baby = if self.level <= 1 {
            min
        } else if duration <= 1 || self.level as i32 >= duration {
            1.0
        } else {
            min + (1.0 - min) * ((self.level - 1) as f32 / (duration - 1) as f32)
        };
        baby * self.scale_modifier
    }

    /// Pokemon.getMaxFullness: from the Grass Knot power of the species' weight.
    pub fn max_fullness(&self) -> u32 {
        let w = species(&self.species).map_or(1.0, |s| s.weight);
        let power = match w {
            w if (0.1..=21.8).contains(&w) => 20,
            w if (21.9..=54.9).contains(&w) => 40,
            w if (55.0..=110.1).contains(&w) => 60,
            w if (110.2..=220.3).contains(&w) => 80,
            w if (220.4..=440.8).contains(&w) => 100,
            w if w >= 440.9 => 120,
            _ => 0,
        };
        power / 10 / 2 + 1
    }

    pub fn is_full(&self) -> bool {
        self.fullness >= self.max_fullness()
    }

    /// Pokemon.currentFullness's setter: clamped to the maximum.
    pub fn set_fullness(&mut self, value: i64) {
        self.fullness = value.clamp(0, self.max_fullness() as i64) as u32;
    }

    /// Pokemon.feedPokemon(count, playSound = false): nothing when full; the first berry restarts the metabolism
    /// cycle. [feed] plays the sounds too.
    pub fn feed(&mut self, count: i64) {
        if self.is_full() {
            return;
        }
        self.set_fullness(self.fullness as i64 + count);
        if self.fullness == 1 {
            heal::reset_metabolism(&self.uuid);
        }
    }

    /// Pokemon.getMetabolismRate: ticks to lose one fullness, from the species' speed share of its base stat total.
    pub fn metabolism_rate(&self) -> i32 {
        let Some(s) = species(&self.species) else { return 60 * 20 };
        let bst: u32 = s.base.iter().sum();
        let speed = s.base[5] as f64;
        let mut secs = ((20.0 - (speed / bst.max(1) as f64) * 20.0 * 4.0) * 60.0) as i32;
        if secs <= 0 {
            secs = 60;
        }
        secs * 20
    }

    /// What the summary's Ride page needs of form.riding.behaviours (None when it has none): per style, its name,
    /// behaviour key and RidingStat ranges in the page's order (ACCELERATION, SKILL, SPEED, STAMINA, JUMP).
    /// shortcut: styles come in AIR, LAND, LIQUID order (the generated riding data keeps no JSON order).
    fn ride_view(&self) -> Value {
        let aspects = self.all_aspects();
        let form = crate::aspects::form(&self.species, &aspects).map(|f| f.aspects.join(",")).unwrap_or_default();
        let Some(props) = crate::riding::props::props(&self.species, &form).filter(|p| !p.styles.is_empty()) else { return Value::Null };
        let mut styles: Vec<_> = props.styles.iter().collect();
        styles.sort_by_key(|(s, _)| s.name());
        Value::Array(styles.into_iter().map(|(style, st)| {
            let stats: Vec<[i32; 2]> = RIDE_STATS.iter().map(|k| st.stats.get(*k).copied().unwrap_or([0, 0])).collect();
            json!({"style": style.name().to_lowercase(), "key": st.key.name(), "stats": stats})
        }).collect())
    }

    /// Pokemon.isOnInteractionCooldown.
    pub fn on_interaction_cooldown(&self, group: &str) -> bool {
        self.interaction_cooldowns.get(group).is_some_and(|t| *t > 0)
    }

    /// Pokemon.tickInteractionCooldown.
    pub fn tick_interaction_cooldowns(&mut self, ticks: i32) {
        let step = ticks.max(1);
        self.interaction_cooldowns.retain(|_, t| {
            *t -= step;
            *t > 0
        });
    }

    /// Pokemon.effectiveNature: the mint's nature when one was used.
    /// Pokemon.aspects: crate::aspects::full plus PokemonAspects' characteristic rainbow colour.
    pub fn all_aspects(&self) -> Vec<String> {
        let mut a = crate::aspects::full(&self.aspects, self.shiny, &self.gender);
        a.extend(self.rainbow_aspect().map(String::from));
        a
    }

    /// The characteristicRainbow aspect provider (smeargle is the only species that sets it): the colour for the
    /// nature's increased stat against Characteristic.calculate's stat (the highest IV, ties broken by a start that
    /// rotates with the UUID's Java hashCode).
    fn rainbow_aspect(&self) -> Option<&'static str> {
        if self.species != "smeargle" {
            return None;
        }
        let u = u128::from_str_radix(&self.uuid.replace('-', ""), 16).unwrap_or(0);
        let x = (u >> 64) as u64 ^ u as u64;
        let hash = ((x >> 32) as i32) ^ (x as i32);
        let start = (hash.unsigned_abs() % 6) as usize;
        let ch = (0..6).map(|k| (start + k) % 6).fold(start, |best, i| if self.ivs[i] > self.ivs[best] { i } else { best });
        let up = nature_stats(&self.nature).map(|n| n.0);
        // Stat indexes: 0 hp, 1 atk, 2 def, 3 spa, 4 spd, 5 spe; None is a neutral nature.
        Some(match (up, ch) {
            (Some(1), 1) | (Some(1), 0) | (None, 1) | (Some(5), 2) | (Some(2), 5) => "rainbow-red",
            (Some(1), 2) | (Some(2), 1) => "rainbow-orange",
            (Some(2), 2) | (Some(2), 0) | (None, 2) | (Some(1), 4) | (Some(4), 1) => "rainbow-yellow",
            (Some(2), 4) | (Some(4), 2) => "rainbow-lime",
            (Some(4), 4) | (Some(4), 0) | (None, 4) | (Some(2), 3) | (Some(3), 2) => "rainbow-green",
            (Some(4), 3) | (Some(3), 4) => "rainbow-cyan",
            (Some(3), 3) | (Some(3), 0) | (None, 3) | (Some(4), 5) | (Some(5), 4) => "rainbow-blue",
            (Some(3), 5) | (Some(5), 3) => "rainbow-purple",
            (Some(5), 5) | (Some(5), 0) | (None, 5) | (Some(3), 1) | (Some(1), 3) => "rainbow-magenta",
            (Some(5), 1) | (Some(1), 5) => "rainbow-pink",
            (None, 0) => "rainbow-light-blue",
            _ => return None,
        })
    }

    pub fn effective_nature(&self) -> &str {
        if self.minted_nature.is_empty() { &self.nature } else { &self.minted_nature }
    }

    /// Stats.HP: floor((2 * base + iv + ev / 4) * level / 100) + level + 10.
    pub fn max_hp(&self) -> u32 {
        let base = self.data().map_or(50, |s| s.base_hp);
        (2 * base + self.iv(0) + self.evs[0] / 4) * self.level / 100 + self.level + 10
    }

    /// IVs.getEffectiveBattleIV: the hyper trained value when there is one.
    pub fn iv(&self, stat: usize) -> u32 {
        self.hyper_ivs[stat].unwrap_or(self.ivs[stat])
    }

    /// Pokemon.hyperTrainIV (IVs.setHyperTrainedIV): back to the natural IV drops the training; HP keeps its ratio.
    pub fn hyper_train_iv(&mut self, stat: usize, value: u32) {
        let ratio = (self.hp as f32 / self.max_hp().max(1) as f32).clamp(0.0, 1.0);
        self.hyper_ivs[stat] = (value != self.ivs[stat]).then_some(value.min(31));
        if stat == 0 && self.hp > 0 {
            self.hp = ((ratio * self.max_hp() as f32).round() as u32).clamp(1, self.max_hp());
        }
    }

    /// Stats.getStat for atk..spe: floor((2 * base + iv + ev / 4) * level / 100 + 5) * nature; [0] is max HP.
    pub fn stats(&self) -> [u32; 6] {
        let base = self.data().map_or([50; 6], |s| s.base);
        // Natures in index order are 5 * raised + lowered over [atk, def, spe, spa, spd] (stat slots 1, 2, 5, 3, 4).
        let i = NATURES.iter().position(|n| *n == self.effective_nature()).unwrap_or(0);
        let slot = |k: usize| [1, 2, 5, 3, 4][k];
        let (up, down) = (slot(i / 5), slot(i % 5));
        let mut out = [self.max_hp(); 6];
        for s in 1..6 {
            let v = (2 * base[s] + self.iv(s) + self.evs[s] / 4) * self.level / 100 + 5;
            out[s] = if up == down { v } else if s == up { v * 11 / 10 } else if s == down { v * 9 / 10 } else { v };
        }
        out
    }

    pub fn exp_group(&self) -> &'static str {
        self.data().map_or("medium_fast", |s| s.exp_group.as_str())
    }

    /// Pokemon.addExperience: adds `xp`, levels up (cap 100) and learns the new level-up moves that fit in the
    /// moveset. The old level and the moves learned.
    pub fn add_exp(&mut self, xp: u32) -> (u32, Vec<String>) {
        let old = self.level;
        if xp == 0 || old >= MAX_LEVEL() {
            return (old, vec![]);
        }
        self.exp += xp;
        let new = level_for(self.exp_group(), self.exp).min(MAX_LEVEL());
        let old_max = self.max_hp();
        self.level = new;
        // Pokemon.level's setter: currentHealth = ceil(old ratio * new maxHealth).
        self.hp = hp_after_level(self.hp, old_max, self.max_hp());
        let mut learned = vec![];
        for (l, m) in self.data().map_or(&[][..], |s| &s.level_moves[..]) {
            if *l > old && *l <= new && self.moves.len() < 4 && !self.moves.iter().any(|x| x.id == *m) {
                if let Some(d) = move_data(m) {
                    self.moves.push(MoveSlot { id: m.clone(), pp: d.pp, max_pp: d.pp });
                    learned.push(m.clone());
                }
            }
        }
        crate::evolution::level_up_friendship(self, new - old);
        (old, learned)
    }

    /// What the client's party overlay, switch screen and summary show.
    pub fn client_view(&self) -> Value {
        let s = self.data();
        let group = self.exp_group();
        json!({
            "uuid": self.uuid, "species": self.species, "aspects": self.all_aspects(), "level": self.level, "gender": self.gender, "hp": self.hp,
            "maxhp": self.max_hp(), "ivs": self.ivs, "hyperIvs": self.hyper_ivs, "nature": self.effective_nature(), "ability": self.ability, "stats": self.stats(),
            "exp": self.exp, "expLevel": exp_for(group, self.level), "expNext": exp_for(group, (self.level + 1).min(MAX_LEVEL())),
            "types": s.map_or(vec![], |s| s.types.clone()), "dex": s.map_or(0, |s| s.dex),
            "heldItem": self.held_item, "status": self.status, "evs": self.evs, "friendship": self.friendship,
            "ot": self.ot_name, "tradeable": self.tradeable, "tethering": self.tethering, "shiny": self.shiny,
            "nickname": self.nickname, "ball": self.caught_ball, "teraType": self.tera_type, "dmaxLevel": self.dmax_level,
            "gmaxFactor": self.gmax_factor, "marks": self.marks, "activeMark": self.active_mark,
            "cosmeticItem": self.cosmetic_item, "hiddenAbility": self.hidden_ability, "fainted": self.hp == 0,
            "isAlpha": self.is_alpha, "scaleModifier": self.scale_modifier, "fullness": self.fullness,
            "maxFullness": self.max_fullness(), "markings": self.markings, "rideStamina": self.ride_stamina,
            "interactionCooldowns": self.interaction_cooldowns, "ride": self.ride_view(),
            "rideBoosts": RIDE_STATS.map(|k| self.ride_boosts.get(k).copied().unwrap_or(0.0)),
            "heldItemVisible": self.held_item_visible, "featureBars": self.feature_bars(),
            "moves": self.moves.iter().map(|m| {
                let d = move_data(&m.id);
                json!({"id": m.id, "pp": m.pp, "maxpp": m.max_pp, "ppUps": self.pp_stages(&m.id), "type": d.map_or("normal", |d| d.kind.as_str()),
                    "category": d.map_or("status", |d| d.category.as_str()), "power": d.map_or(0, |d| d.power),
                    "accuracy": d.map_or(0, |d| d.accuracy), "effect": d.and_then(|d| d.effect_chances.first().copied()).unwrap_or(0.0)})
            }).collect::<Vec<_>>(),
            "friendship": self.friendship,
            "evolutions": self.pending.iter().filter_map(|id| {
                let to = crate::evolution::evolution(&self.form_key(), id).and_then(crate::evolution::result)?;
                Some(json!({"id": id, "species": to, "aspects": self.all_aspects(), "types": form_data(to, &self.all_aspects()).map_or(vec![], |s| s.types.clone())}))
            }).collect::<Vec<_>>(),
            "relearnable": crate::evolution::relearnable(self).iter().map(|m| {
                let d = move_data(m);
                json!({"id": m, "pp": d.map_or(0, |d| d.pp), "type": d.map_or("normal", |d| d.kind.as_str()),
                    "category": d.map_or("status", |d| d.category.as_str()), "power": d.map_or(0, |d| d.power),
                    "accuracy": d.map_or(0, |d| d.accuracy)})
            }).collect::<Vec<_>>(),
        })
    }

    /// StatWidget's Other page list: universalFeatures (friendship, fullness), then the species' IntSpeciesFeatures
    /// with `display` (species-mentioned, then global blocks_traveled only with a blocks_traveled evolution), less
    /// the `hide-<name>` aspects. Bar features carry their display data.
    fn feature_bars(&self) -> Vec<Value> {
        // gimmighoul_coins/netherite.json and global_species_features/blocks_traveled.json: key, name, colour, overlay, max.
        const BARS: [(&str, &str, u32, &str, i32); 3] = [
            ("gimmighoul_coins", "cobblemon.ui.stash.gold", 0xE5BD1D, "coin", 999),
            ("gimmighoul_netherite", "cobblemon.ui.stash.netherite", 0x7F493D, "scrap", 256),
            ("blocks_traveled", "cobblemon.ui.stats.blocks_traveled", 0x96D2A0, "steps", 1000),
        ];
        let hidden = |n: &str| self.aspects.iter().any(|a| a.strip_prefix("hide-") == Some(n));
        let mut out: Vec<Value> = ["friendship", "fullness"].into_iter().filter(|n| !hidden(n)).map(|n| json!({"name": n})).collect();
        for (key, label, rgb, overlay, max) in BARS {
            let has = if key == "blocks_traveled" { crate::evolution::counts_blocks(&self.form_key()) } else { crate::aspects::has_feature(&self.species, key) };
            if has && !hidden(key) {
                let v = self.int_features.get(key).copied().unwrap_or(0);
                out.push(json!({"name": key, "label": label, "value": v, "max": max, "rgb": rgb, "overlay": overlay}));
            }
        }
        out
    }

    /// PlayerPartyStore.add / PCStore.add: a Pokémon with no original trainer takes its new owner.
    pub fn claim(&mut self, host: &dyn ServerHost, player: u128) {
        if self.ot.is_empty() {
            self.ot = uuid_string(player);
            self.ot_name = host.player(player).and_then(|p| p.name(host)).unwrap_or_default();
        }
    }

    /// Pokemon.heal: full HP and PP, no status, timers reset.
    pub fn heal(&mut self) {
        self.hp = self.max_hp();
        self.status.clear();
        self.status_timer = None;
        self.faint_timer = None;
        self.heal_timer = -1;
        for m in &mut self.moves {
            m.pp = m.max_pp;
        }
    }

    /// A battle HP line (`20/31 par`): HP, and the status unless fainted.
    pub fn set_hp(&mut self, hp: &crate::battle::protocol::Hp) {
        self.hp = hp.cur;
        if hp.status != "fnt" {
            self.status = hp.status.clone();
        }
    }

    /// Pokemon.getDisplayName: the nickname, else the species' name.
    pub fn name(&self) -> Text {
        if self.nickname.trim().is_empty() {
            Text::translate(format!("cobblemon.species.{}.name", self.species), vec![])
        } else {
            Text::literal(self.nickname.clone())
        }
    }

    /// Pokemon.getDisplayName(showTitle = true): the active mark's title around the name.
    pub fn titled_name(&self) -> Text {
        marks::get(&self.active_mark).map_or_else(|| self.name(), |m| m.title(self.name()))
    }

    /// The caught ball's path (`great_ball`), for its textures and models.
    pub fn ball_name(&self) -> &str {
        let b = self.caught_ball.strip_prefix("cobblemon:").unwrap_or(&self.caught_ball);
        if crate::ball::BALLS.contains(&b) { b } else { "poke_ball" }
    }

    /// Move.raisedPpStages of a move it knows.
    pub fn pp_stages(&self, id: &str) -> u32 {
        self.pp_ups.iter().find(|(m, _)| m == id).map_or(0, |(_, n)| *n)
    }

    pub fn set_pp_stages(&mut self, id: &str, n: u32) {
        self.pp_ups.retain(|(m, _)| m != id);
        if n > 0 {
            self.pp_ups.push((id.into(), n.min(3)));
        }
    }

    /// Pokemon.updateAbility: the new ability and whether it is one of the form's hidden ones.
    pub fn set_ability(&mut self, ability: &str) {
        self.ability = ability.into();
        self.hidden_ability = self.data().is_some_and(|s| s.hidden_abilities.iter().any(|a| a == ability));
    }

    /// `species/FormName` of Pokemon.form (see [form_key]).
    pub fn form_key(&self) -> String {
        form_key(&self.species, &self.all_aspects())
    }

    /// Pokemon.form: its FormData.
    pub fn data(&self) -> Option<&'static SpeciesData> {
        form_data(&self.species, &self.all_aspects())
    }

    /// Pokemon.form's setter after a species or form change, given the old form and HP ratio: attemptAbilityUpdate
    /// (same index and priority, else the nearest lower index, else a reroll; a forced ability, one the old form
    /// can't have, stays), checkGender and updateHP. Nothing when the form did not change.
    pub fn form_changed(&mut self, old: Option<&'static SpeciesData>, ratio: f32) {
        let Some(new) = self.data() else { return };
        if old.is_some_and(|o| std::ptr::eq(o, new)) {
            return;
        }
        let at = |l: &[String]| l.iter().position(|a| *a == self.ability);
        let slot = old.and_then(|o| at(&o.abilities).map(|i| (false, i)).or(at(&o.hidden_abilities).map(|i| (true, i))));
        if self.ability.is_empty() || slot.is_some() {
            let (hidden, i) = slot.unwrap_or((false, 0));
            let pool = if hidden { &new.hidden_abilities } else { &new.abilities };
            match pool.get(i.min(pool.len().saturating_sub(1))) {
                Some(a) => (self.ability, self.hidden_ability) = (a.clone(), hidden),
                // rollAbility: AbilityPool.select's common pick.
                None => (self.ability, self.hidden_ability) = (new.abilities.get(rand(new.abilities.len() as u32) as usize).cloned().unwrap_or_default(), false),
            }
        }
        self.check_gender(new.male_ratio);
        self.hp = (self.max_hp() as f32 * ratio).round() as u32;
    }

    /// Pokemon.checkGender: a gender the form can't have is rerolled (50/50 when the species has a male-only and a
    /// female-only form).
    fn check_gender(&mut self, r: f32) {
        let ok = match self.gender.as_str() {
            "N" => !(0.0..=1.0).contains(&r),
            "M" => (0.0..=1.0).contains(&r) && r != 0.0,
            _ => (0.0..=1.0).contains(&r) && r != 1.0,
        };
        if ok {
            return;
        }
        let ratios: Vec<f32> = crate::pokedex::data().species.get(self.species.as_str()).map_or(vec![], |s| {
            s.forms.iter().enumerate().filter_map(|(i, f)| species(&if i == 0 { self.species.clone() } else { format!("{}/{}", self.species, f.name) })).map(|d| d.male_ratio).collect()
        });
        self.gender = if ratios.contains(&1.0) && ratios.contains(&0.0) {
            if rand(2) == 0 { "F" } else { "M" }
        } else if !(0.0..=1.0).contains(&r) {
            "N"
        } else if r == 1.0 || (rand(1_000_000) as f32 / 1_000_000.0) <= r {
            "M"
        } else {
            "F"
        }
        .into();
    }

    pub fn to_battle(&self) -> BattleMon {
        BattleMon {
            uuid: self.uuid.clone(),
            // FormData.showdownId: the species id plus the form's name (`vulpixalola`).
            species: self.form_key().replace('/', "").to_lowercase().chars().filter(char::is_ascii_alphanumeric).collect(),
            level: self.level,
            ability: self.ability.clone(),
            moves: self.moves.iter().map(|m| MoveSlot { id: m.id.clone(), pp: m.pp, max_pp: m.max_pp }).collect(),
            hp: Some(self.hp),
            nature: self.effective_nature().into(),
            gender: self.gender.clone(),
            ivs: (0..6).map(|i| self.iv(i).to_string()).collect::<Vec<_>>().join(","),
            item: crate::items::showdown_id(&self.held_item),
            status: self.status.clone(),
            evs: self.evs.map(|e| e.to_string()).join(","),
            happiness: self.friendship,
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        json!({
            "uuid": self.uuid, "species": self.species, "level": self.level, "nature": self.nature, "ability": self.ability,
            "gender": self.gender, "ivs": self.ivs, "hp": self.hp, "exp": self.exp, "heldItem": self.held_item,
            "status": self.status, "evs": self.evs, "friendship": self.friendship, "mintedNature": self.minted_nature,
            "benched": self.benched, "pending": self.pending, "shiny": self.shiny, "aspects": self.aspects,
            "ot": self.ot, "otName": self.ot_name, "otFriendship": self.ot_friendship, "tradeable": self.tradeable,
            "tethering": self.tethering, "extra": self.extra,
            "hyperIvs": self.hyper_ivs, "intFeatures": self.int_features,
            "evolutionProgress": self.evolution_progress.iter().map(|(k, t, a)| json!({"kind": k, "key": t, "amount": a})).collect::<Vec<_>>(),
            "nickname": self.nickname, "caughtBall": self.caught_ball, "teraType": self.tera_type, "dmaxLevel": self.dmax_level,
            "gmaxFactor": self.gmax_factor, "marks": self.marks, "activeMark": self.active_mark,
            "potentialMarks": self.potential_marks, "cosmeticItem": self.cosmetic_item, "hiddenAbility": self.hidden_ability,
            "ppUps": self.pp_ups.iter().map(|(m, n)| (m.clone(), json!(n))).collect::<serde_json::Map<_, _>>(),
            "statusTimer": self.status_timer, "faintTimer": self.faint_timer, "healTimer": self.heal_timer,
            // PokemonP3's IsAlpha, ScaleModifier, Fullness, Markings, RideStamina, InteractionCooldown and RideBoosts.
            "isAlpha": self.is_alpha, "scaleModifier": self.scale_modifier, "fullness": self.fullness,
            "markings": self.markings, "rideStamina": self.ride_stamina, "interactionCooldowns": self.interaction_cooldowns,
            "rideBoosts": self.ride_boosts,
            // PokemonP3's HeldItemVisible and HeldItemDroppableByAI; the held stack's components (HeldItem).
            "heldItemVisible": self.held_item_visible, "canDropHeldItem": self.can_drop_held_item, "heldItemNbt": self.held_item_nbt,
            "moves": self.moves.iter().map(|m| json!({"id": m.id, "pp": m.pp, "maxPp": m.max_pp})).collect::<Vec<_>>(),
        })
    }

    pub(crate) fn from_json(v: &Value) -> Option<Pokemon> {
        let s = |k: &str| v[k].as_str().map(str::to_owned);
        let n = |v: &Value| v.as_u64().map(|x| x as u32);
        let strs = |v: &Value| v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
        let ivs: Vec<u32> = v["ivs"].as_array()?.iter().filter_map(n).collect();
        let mut p = Pokemon {
            uuid: s("uuid")?,
            species: s("species")?,
            level: n(&v["level"])?,
            nature: s("nature")?,
            ability: s("ability")?,
            gender: s("gender")?,
            ivs: ivs.try_into().ok()?,
            moves: v["moves"].as_array()?.iter().filter_map(|m| Some(MoveSlot { id: m["id"].as_str()?.into(), pp: n(&m["pp"])?, max_pp: n(&m["maxPp"])? })).collect(),
            hp: n(&v["hp"])?,
            exp: 0,
            // Fields added after the first saves default when missing.
            held_item: s("heldItem").unwrap_or_default(),
            status: s("status").unwrap_or_default(),
            evs: v["evs"].as_array().and_then(|a| a.iter().filter_map(n).collect::<Vec<_>>().try_into().ok()).unwrap_or([0; 6]),
            friendship: 0,
            minted_nature: s("mintedNature").unwrap_or_default(),
            benched: strs(&v["benched"]),
            pending: strs(&v["pending"]),
            shiny: v["shiny"].as_bool().unwrap_or(false),
            aspects: v["aspects"].as_array().map_or(vec![], |a| a.iter().filter_map(|x| Some(x.as_str()?.into())).collect()),
            ot: s("ot").unwrap_or_default(),
            ot_name: s("otName").unwrap_or_default(),
            ot_friendship: n(&v["otFriendship"]),
            tradeable: v["tradeable"].as_bool().unwrap_or(true),
            tethering: s("tethering").unwrap_or_default(),
            extra: v["extra"].as_object().cloned().unwrap_or_default(),
            hyper_ivs: std::array::from_fn(|i| n(&v["hyperIvs"][i]).filter(|x| *x <= 31)),
            int_features: v["intFeatures"].as_object().map_or_else(Default::default, |o| {
                o.iter().filter_map(|(k, x)| Some((k.clone(), x.as_i64()? as i32))).collect()
            }),
            evolution_progress: v["evolutionProgress"].as_array().into_iter().flatten().filter_map(|e| {
                Some((e["kind"].as_str()?.into(), e["key"].as_str()?.into(), n(&e["amount"])?))
            }).collect(),
            nickname: s("nickname").unwrap_or_default(),
            caught_ball: s("caughtBall").unwrap_or_else(|| DEFAULT_BALL.into()),
            tera_type: s("teraType").unwrap_or_default(),
            dmax_level: n(&v["dmaxLevel"]).unwrap_or(0).min(MAX_DMAX_LEVEL),
            gmax_factor: v["gmaxFactor"].as_bool().unwrap_or(false),
            marks: strs(&v["marks"]),
            active_mark: s("activeMark").unwrap_or_default(),
            potential_marks: strs(&v["potentialMarks"]),
            cosmetic_item: s("cosmeticItem").unwrap_or_default(),
            pp_ups: v["ppUps"].as_object().map_or(vec![], |o| o.iter().filter_map(|(k, x)| Some((k.clone(), n(x)?.min(3)))).collect()),
            hidden_ability: false,
            status_timer: n(&v["statusTimer"]),
            faint_timer: v["faintTimer"].as_i64().map(|x| x as i32),
            heal_timer: v["healTimer"].as_i64().map_or(-1, |x| x as i32),
            is_alpha: false,
            scale_modifier: v["scaleModifier"].as_f64().map_or(1.0, |x| (x as f32).max(0.05)),
            fullness: n(&v["fullness"]).unwrap_or(0).min(100),
            markings: std::array::from_fn(|i| n(&v["markings"][i]).unwrap_or(0).min(2) as u8),
            ride_stamina: v["rideStamina"].as_f64().map_or(1.0, |x| (x as f32).clamp(0.0, 1.0)),
            interaction_cooldowns: v["interactionCooldowns"].as_object().map_or_else(Default::default, |o| {
                o.iter().filter_map(|(k, x)| Some((k.clone(), x.as_i64()? as i32))).filter(|(_, t)| *t > 0).collect()
            }),
            ride_boosts: Default::default(),
            held_item_nbt: s("heldItemNbt").unwrap_or_default(),
            held_item_visible: true,
            can_drop_held_item: false,
        };
        // Saves from before these fields kept alpha, fullness and scale in `extra` (properties) or as an `alpha`
        // aspect (spawning).
        let mut legacy = |k: &str| p.extra.remove(k);
        let old_alpha = legacy("alpha").and_then(|x| x.as_bool());
        let old_fullness = legacy("fullness").and_then(|x| x.as_u64());
        let old_scale = legacy("scaleModifier").and_then(|x| x.as_f64());
        // riding::boost kept them in extra["RideBoosts"] (DataKeys.POKEMON_RIDE_BOOSTS) before the field.
        let old_boosts = legacy("RideBoosts");
        // properties kept held_item_visible in extra, ai::tasks kept HeldItemDroppableByAI there.
        let old_visible = legacy("held_item_visible").and_then(|x| x.as_bool());
        let old_drop = legacy("HeldItemDroppableByAI").and_then(|x| x.as_bool());
        let boosts = if v["rideBoosts"].is_object() { &v["rideBoosts"] } else { old_boosts.as_ref().unwrap_or(&Value::Null) };
        p.ride_boosts = boosts.as_object().map_or_else(Default::default, |o| {
            o.iter().filter_map(|(k, x)| Some((k.to_ascii_uppercase(), x.as_f64()? as f32))).collect()
        });
        p.held_item_visible = v["heldItemVisible"].as_bool().or(old_visible).unwrap_or(true);
        p.can_drop_held_item = v["canDropHeldItem"].as_bool().or(old_drop).unwrap_or(false);
        p.is_alpha = v["isAlpha"].as_bool().or(old_alpha).unwrap_or(false) || p.aspects.iter().any(|a| a == ALPHA_ASPECT);
        p.aspects.retain(|a| a != ALPHA_ASPECT);
        if p.is_alpha {
            p.aspects.push(ALPHA_ASPECT.into());
        }
        if v["fullness"].is_null() {
            p.fullness = old_fullness.unwrap_or(0) as u32;
        }
        if v["scaleModifier"].is_null() {
            p.scale_modifier = old_scale.map_or(1.0, |x| (x as f32).max(0.05));
        }
        p.fullness = p.fullness.min(p.max_fullness());
        // Saves from before these fields: the default tera type, the hidden flag and PP Ups read back from max PP.
        if p.tera_type.is_empty() {
            p.tera_type = p.data().and_then(|s| s.types.first().cloned()).unwrap_or_else(|| "normal".into());
        }
        p.hidden_ability = match v["hiddenAbility"].as_bool() {
            Some(h) => h,
            None => p.data().is_some_and(|s| s.hidden_abilities.contains(&p.ability)),
        };
        if v["ppUps"].is_null() {
            for m in p.moves.clone() {
                let base = move_data(&m.id).map_or(m.max_pp, |d| d.pp).max(1);
                p.set_pp_stages(&m.id, (m.max_pp.saturating_sub(base) * 5 / base).min(3));
            }
        }
        p.friendship = n(&v["friendship"]).unwrap_or_else(|| crate::evolution::base_friendship(&p.species));
        // Parties saved before experience existed start at their level's threshold.
        p.exp = n(&v["exp"]).unwrap_or_else(|| exp_for(p.exp_group(), p.level));
        Some(p)
    }
}

// shortcut: the party uses JSON rather than the original's per-field NBT. Use bytes for large records so
// writing the NBT string's unsigned 16-bit length cannot silently clear a party.
fn pokemon_record(json: String) -> Tag {
    // One UTF-16 code unit can need three bytes in modified UTF-8.
    if json.len() <= u16::MAX as usize / 3 || (json.is_ascii() && json.len() <= u16::MAX as usize) {
        Tag::String(json.as_str().into())
    } else {
        Tag::ByteArray(json.into_bytes())
    }
}

fn record_json(tag: &Tag) -> Option<std::borrow::Cow<'_, str>> {
    match tag {
        Tag::String(s) => Some(std::borrow::Cow::Owned(s.to_string_lossy())),
        Tag::ByteArray(bytes) => std::str::from_utf8(bytes).ok().map(std::borrow::Cow::Borrowed),
        _ => None,
    }
}

#[test]
fn long_party_and_entity_records_keep_their_contents() {
    for n in [64, 65535, 65536, 120000] {
        let text = "a".repeat(n);
        let tag = pokemon_record(text.clone());
        assert_eq!(matches!(tag, Tag::ByteArray(_)), n > 65535);
        assert_eq!(record_json(&tag).as_deref(), Some(text.as_str()));
    }
    let text = "🦊".repeat(12000);
    let tag = pokemon_record(text.clone());
    assert!(matches!(tag, Tag::ByteArray(_)));
    assert_eq!(record_json(&tag).as_deref(), Some(text.as_str()));
}

static PARTY: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "party",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: true,
    sync: false,
};

/// The party in slot order (PartyStore's iterator: the occupied slots only).
pub fn load(host: &mut dyn ServerHost, player: u128) -> Vec<Pokemon> {
    load_slots(host, player).into_iter().flatten().collect()
}

/// PartyStore.slots: six slots (more if a save holds more), None where the slot is empty.
pub fn load_slots(host: &mut dyn ServerHost, player: u128) -> Vec<Option<Pokemon>> {
    let c = PARTY.get_existing(host, Holder::Player(player)).ok().flatten().unwrap_or_default();
    let s = c.get(&"party".into()).and_then(record_json).unwrap_or_else(|| "[]".into());
    parse_slots(&s)
}

/// The saved party: a JSON array with `null` for empty slots. Saves from before the slots (a list with no nulls) read
/// as slots 0.. in order, so nothing moves or goes missing.
fn parse_slots(s: &str) -> Vec<Option<Pokemon>> {
    let v: Value = serde_json::from_str(s).unwrap_or_default();
    let mut slots: Vec<Option<Pokemon>> = v.as_array().map(|a| a.iter().map(Pokemon::from_json).collect()).unwrap_or_default();
    slots.resize_with(slots.len().max(PARTY_SIZE), || None);
    slots
}

/// Lays a party list over the stored slots: members stay in their slot (updated), the ones gone leave an empty slot,
/// new ones take the first empty slot (getFirstAvailablePosition), or one past the end so no Pokémon is ever dropped.
fn place(mut slots: Vec<Option<Pokemon>>, party: &[Pokemon]) -> Vec<Option<Pokemon>> {
    let mut fresh: Vec<&Pokemon> = vec![];
    let mut kept = vec![false; slots.len()];
    for p in party {
        match slots.iter().enumerate().position(|(i, s)| !kept[i] && s.as_ref().is_some_and(|o| o.uuid == p.uuid)) {
            Some(i) => (slots[i], kept[i]) = (Some(p.clone()), true),
            None => fresh.push(p),
        }
    }
    for (s, k) in slots.iter_mut().zip(&kept) {
        if !k {
            *s = None;
        }
    }
    for p in fresh {
        match slots.iter().position(Option::is_none) {
            Some(i) => slots[i] = Some(p.clone()),
            None => slots.push(Some(p.clone())),
        }
    }
    slots
}

pub fn save(host: &mut dyn ServerHost, player: u128, party: &[Pokemon]) {
    store(host, player, party);
    crate::advancements::party_saved(host, player, party);
    sync(host, player, party);
}

/// Pokemon.rideStamina's setter for a party Pokémon (what a ride leaves it with), clamped to 0..=1.
pub fn set_ride_stamina(host: &mut dyn ServerHost, player: u128, uuid: &str, stamina: f32) {
    let mut party = load(host, player);
    let Some(p) = party.iter_mut().find(|p| p.uuid == uuid) else { return };
    let v = stamina.clamp(0.0, 1.0);
    if p.ride_stamina != v {
        p.ride_stamina = v;
        save(host, player, &party);
    }
}

/// Writes the party without syncing it: for changes the client is not sent (interaction cooldowns counting down,
/// which Cobblemon only sends with the whole Pokémon).
pub fn store(host: &mut dyn ServerHost, player: u128, party: &[Pokemon]) {
    let slots = place(load_slots(host, player), party);
    store_slots(host, player, &slots);
}

/// Writes the slots as they are (moves into or out of a given party slot), without syncing.
pub fn store_slots(host: &mut dyn ServerHost, player: u128, slots: &[Option<Pokemon>]) {
    try_store_slots(host, player, slots);
}

pub(crate) fn try_store_slots(host: &mut dyn ServerHost, player: u128, slots: &[Option<Pokemon>]) -> bool {
    let mut c = Compound::new();
    let s = Value::Array(slots.iter().map(|p| p.as_ref().map_or(Value::Null, Pokemon::to_json)).collect()).to_string();
    c.insert("party".into(), pokemon_record(s));
    if let Err(e) = PARTY.set(host, Holder::Player(player), c) {
        eprintln!("[cobblemon] party not saved: {e:?}");
        return false;
    }
    true
}

/// [save] for a slot layout.
pub fn save_slots(host: &mut dyn ServerHost, player: u128, slots: &[Option<Pokemon>]) {
    if try_store_slots(host, player, slots) {
        notify_slots_saved(host, player, slots);
    }
}

pub(crate) fn notify_slots_saved(host: &mut dyn ServerHost, player: u128, slots: &[Option<Pokemon>]) {
    let party: Vec<Pokemon> = slots.iter().flatten().cloned().collect();
    crate::advancements::party_saved(host, player, &party);
    sync(host, player, &party);
}

/// Sends the party to its player's client (PartyOverlay, summary, switch screen).
pub fn sync(host: &mut dyn ServerHost, player: u128, party: &[Pokemon]) {
    crate::pokedex::obtain(host, player, &party.iter().collect::<Vec<_>>());
    let out = sendout::out_uuids(player);
    // In slot order, each with its `slot` (the client draws the empty slots between them).
    let slots = place(load_slots(host, player), party);
    let mons: Vec<Value> = slots.iter().enumerate().filter_map(|(i, p)| Some((i, p.as_ref()?))).map(|(i, p)| {
        let mut v = p.client_view();
        v["out"] = json!(out.contains(&p.uuid));
        v["slot"] = json!(i);
        v
    }).collect();
    if let Some(p) = host.player(player) {
        let _ = p.send_payload(host, &PayloadId(SYNC.into()), PayloadBytes(Value::Array(mons).to_string().into_bytes()));
    }
}

// The Pokémon a wild entity is (PokemonEntity.pokemon), saved with the entity.
static WILD: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "pokemon",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: false,
    sync: false,
};

pub fn entity_load(host: &mut dyn ServerHost, entity: u32) -> Option<Pokemon> {
    let c = WILD.get_existing(host, Holder::Entity(entity)).ok().flatten()?;
    let s = record_json(c.get(&"pokemon".into())?)?;
    Pokemon::from_json(&serde_json::from_str(&s).ok()?)
}

pub fn entity_save(host: &mut dyn ServerHost, entity: u32, p: &Pokemon) {
    let mut c = Compound::new();
    c.insert("pokemon".into(), pokemon_record(p.to_json().to_string()));
    if let Err(e) = WILD.set(host, Holder::Entity(entity), c) {
        eprintln!("[cobblemon] entity pokemon not saved: {e:?}");
    }
    crate::render::publish(host, entity, p, false);
}

/// Pokemon.feedPokemon(count): BERRY_EAT_FULL from its entity (`entity`, when it is out) if full, else BERRY_EAT
/// pitched up with the fullness; then Pokemon::feed.
pub fn feed(host: &mut dyn ServerHost, entity: Option<u32>, p: &mut Pokemon, count: i64) {
    if let Some(e) = entity.and_then(|e| host.entity(e)) {
        let (sound, pitch) = if p.is_full() {
            ("cobblemon:item.berry.eat.full", 1.0)
        } else {
            ("cobblemon:item.berry.eat", 1.0 + p.fullness as f32 / p.max_fullness() as f32 * 0.5)
        };
        e.play_sound(host, sound, 1.0, pitch);
    }
    p.feed(count);
}

/// The entity's Pokémon; a `cobblemon:<species>` entity without one (summoned, spawn egg) becomes a fresh
/// level 1, Cobblemon's default for an entity made without properties.
pub fn entity_pokemon(host: &mut dyn ServerHost, entity: u32) -> Option<Pokemon> {
    if let Some(p) = entity_load(host, entity) {
        return Some(p);
    }
    let e = host.entity(entity)?;
    let kind = e.kind(&*host)?.id(&*host);
    let p = Pokemon::new(kind.strip_prefix("cobblemon:")?, 1)?;
    entity_save(host, entity, &p);
    Some(p)
}

/// Nature.increasedStat / decreasedStat as indexes into [hp, atk, def, spa, spd, spe]; None for neutral natures.
pub fn nature_stats(nature: &str) -> Option<(usize, usize)> {
    let i = NATURES.iter().position(|n| *n == nature.strip_prefix("cobblemon:").unwrap_or(nature))?;
    let slot = |k: usize| [1, 2, 5, 3, 4][k];
    let (up, down) = (slot(i / 5), slot(i % 5));
    (up != down).then_some((up, down))
}

pub fn uuid_string(u: u128) -> String {
    let h = format!("{u:032x}");
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

/// Câ†’S summary actions: `nick <uuid> <name>` (SetNicknamePacket, empty name clears it), `mark <uuid> <id>`
/// (SetActiveMarkPacket, no id clears it) and `markings <uuid> <0-2>,...x6` (SetMarkingsPacket).
pub const ACTION: &str = "cobblemon:party_action";
static ACTIONS: std::sync::Mutex<Vec<(u128, String)>> = std::sync::Mutex::new(vec![]);

pub struct ActionHandler;

impl mod_api::IPayloadHandler for ActionHandler {
    fn handle(&self, payload: PayloadBytes, cx: &mut dyn mod_api::IPayloadContext) -> Result<(), mod_api::PayloadHandleError> {
        let Ok(player) = cx.player() else { return Ok(()) };
        let msg: String = String::from_utf8_lossy(&payload.0).chars().take(128).collect();
        ACTIONS.lock().unwrap().push((player.uuid(), msg));
        Ok(())
    }
}

/// Runs the queued summary actions on the server tick.
pub fn run_actions(host: &mut dyn ServerHost) {
    let actions = std::mem::take(&mut *ACTIONS.lock().unwrap());
    for (player, msg) in actions {
        let mut w = msg.splitn(3, ' ');
        let (Some(verb), Some(uuid)) = (w.next(), w.next()) else { continue };
        let arg = w.next().unwrap_or("");
        if verb == "swap" {
            let mut slots = load_slots(host, player);
            if swap_slots(&mut slots, uuid, arg) {
                save_slots(host, player, &slots);
            }
            continue;
        }
        let mut party = load(host, player);
        let Some(p) = party.iter_mut().find(|p| p.uuid == uuid) else { continue };
        match verb {
            // SetNicknameHandler: too long is refused (the client gets the old name back with the sync).
            "nick" if arg.chars().count() <= MAX_NAME_LENGTH => p.nickname = arg.trim().to_string(),
            "mark" if arg.is_empty() || p.marks.iter().any(|m| m == arg) => marks::set_active(p, arg),
            "markings" => {
                let m: Vec<u8> = arg.split(',').filter_map(|x| x.trim().parse().ok()).filter(|x| *x <= 2).collect();
                let Ok(m) = <[u8; 6]>::try_from(m) else { continue };
                p.markings = m;
            }
            // RequestMoveSwapHandler: both moves must exist and differ.
            "move_swap" => {
                let mut a = arg.split(' ').filter_map(|x| x.parse::<usize>().ok());
                let (Some(i), Some(j)) = (a.next(), a.next()) else { continue };
                if i == j || i >= p.moves.len() || j >= p.moves.len() {
                    continue;
                }
                p.moves.swap(i, j);
            }
            // SetItemHiddenHandler; the sent-out entity's shown item follows (updateShownItem).
            "item_visible" => {
                p.held_item_visible = arg == "true";
                let shown = p.clone();
                if let Some(e) = sendout::entity_of(player, &shown.uuid) {
                    crate::cosmetics::worn::publish(host, e, &shown, true);
                }
            }
            _ => {}
        }
        save(host, player, &party);
    }
}

/// `swap <uuid> <from> <to>` (party slots): SwapPartyPokemonHandler, or MovePartyPokemonHandler when `to` is empty.
/// The Pokémon at `from` must be `uuid`.
pub(crate) fn swap_slots(slots: &mut [Option<Pokemon>], uuid: &str, arg: &str) -> bool {
    let mut a = arg.split(' ').filter_map(|x| x.parse::<usize>().ok());
    let (Some(i), Some(j)) = (a.next(), a.next()) else { return false };
    if i == j || j >= slots.len() || slots.get(i).and_then(Option::as_ref).is_none_or(|p| p.uuid != uuid) {
        return false;
    }
    slots.swap(i, j);
    true
}

pub const GIVE: &str = "givepokemon";
pub const GIVE_ALIAS: &str = "pokegive";
pub const HEAL: &str = "healpokemon";
pub const CLEAR: &str = "clearparty";

/// Runs `/givepokemon` or `/healpokemon` for a player source; the line to answer with.
pub fn run_command(host: &mut dyn ServerHost, source: &CommandSource, literal: &str, properties: Option<&str>) -> Text {
    let CommandSource::Player { player, .. } = source else { return Text::literal("A player must run this.") };
    let (uuid, player_name) = (player.uuid(), Text::literal(player.name(&*host).unwrap_or_default()));
    let mut party = load(host, uuid);
    if literal == HEAL {
        if crate::battle::wild::in_battle(uuid) {
            return Text::translate("cobblemon.battle.error.in_battle", vec![]);
        }
        party.iter_mut().for_each(Pokemon::heal);
        save(host, uuid, &party);
        return Text::translate("cobblemon.command.healpokemon.heal", vec![player_name]);
    }
    let Some(p) = crate::properties::Properties::parse(properties.unwrap_or("")).lookup_ot(&*host).create() else {
        return Text::translate("cobblemon.command.givepokemon.nospecies", vec![]);
    };
    let name = p.name();
    crate::pc::give(host, uuid, p);
    Text::translate("cobblemon.command.givepokemon.give", vec![name, player_name])
}

/// `/clearparty <player>` (ClearPartyCommand).
pub fn run_clear(host: &mut dyn ServerHost, target: PlayerRef) -> Text {
    let (uuid, name) = (target.uuid(), Text::literal(target.name(&*host).unwrap_or_default()));
    if crate::battle::wild::in_battle(uuid) {
        return Text::translate("cobblemon.battle.error.in_battle", vec![]);
    }
    if load(host, uuid).is_empty() {
        return Text::translate("cobblemon.command.clearparty.nonethere", vec![name]);
    }
    sendout::recall_all(host, uuid);
    save(host, uuid, &[]);
    Text::translate("cobblemon.command.clearparty.cleared", vec![name])
}

/// PokemonProperties.parse(s).create(): None without a species.
pub fn parse_properties(s: &str) -> Option<Pokemon> {
    crate::properties::Properties::parse(s).create()
}

#[cfg(test)]
#[test]
fn makes_and_round_trips() {
    let p = parse_properties("bulbasaur level=5").unwrap();
    assert_eq!(p.level, 5);
    let mut ids: Vec<&str> = p.moves.iter().map(|m| m.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["growl", "tackle", "vinewhip"]);
    assert_eq!(p.ability, "overgrow");
    assert!((19..=21).contains(&p.max_hp()), "{}", p.max_hp());
    assert_eq!(Pokemon::from_json(&p.to_json()), Some(p));
    assert!(parse_properties("notapokemon").is_none());
    let v = parse_properties("vulpix alolan shiny gender=female").unwrap();
    assert_eq!(crate::aspects::full(&v.aspects, v.shiny, &v.gender), ["alolan", "shiny", "female"]);
    assert_eq!(Pokemon::from_json(&v.to_json()), Some(v));
    let mut sm = parse_properties("smeargle").unwrap();
    (sm.ivs, sm.nature) = ([0, 31, 0, 0, 0, 0], "adamant".into());
    assert_eq!(sm.rainbow_aspect(), Some("rainbow-red"));
    (sm.ivs, sm.nature) = ([31, 0, 0, 0, 0, 0], "hardy".into());
    assert_eq!(sm.rainbow_aspect(), Some("rainbow-light-blue"));
    let mut p = parse_properties("bulbasaur level=5").unwrap();
    assert_eq!((p.exp_group(), p.exp), ("medium_slow", 135));
    assert_eq!(p.add_exp(315), (5, vec!["growth".into()])); // 450 exp: level 9 (419..560), only room for one move
    assert_eq!((p.level, p.moves.len(), level_for("medium_slow", 560)), (9, 4, 10));
    assert_eq!(p.stats()[0], p.max_hp());
}

#[test]
fn data_fields_save_and_migrate() {
    let mut p = parse_properties("bulbasaur level=5 fullness=3 scale_modifier=1.03").unwrap();
    assert_eq!((p.fullness, p.max_fullness(), p.scale_modifier), (3, 4, 1.03)); // 6.9 kg: Grass Knot 60
    p.set_alpha(true);
    assert!(p.aspects.iter().any(|a| a == ALPHA_ASPECT) && p.active_mark == ALPHA_MARK && p.marks.iter().any(|m| m == ALPHA_MARK));
    p.markings = [1, 0, 2, 0, 0, 1];
    p.ride_stamina = 0.25;
    p.interaction_cooldowns.insert("cobblemon:shears".into(), 40);
    p.ride_boosts.insert("SPEED".into(), 3.0);
    p.set_held_item("cobblemon:leftovers", true);
    p.held_item_visible = false;
    assert!(p.can_drop_held_item());
    assert_eq!(Pokemon::from_json(&p.to_json()), Some(p.clone()));
    p.set_alpha(false);
    assert!(!p.aspects.iter().any(|a| a == ALPHA_ASPECT) && p.active_mark.is_empty() && p.scale_modifier == 1.0);
    // Saves from before the fields: properties' `extra` values and spawning's alpha aspect.
    let mut old = parse_properties("bulbasaur").unwrap().to_json();
    for k in ["isAlpha", "fullness", "scaleModifier", "markings", "rideStamina", "interactionCooldowns", "rideBoosts", "heldItemVisible", "canDropHeldItem"] {
        old.as_object_mut().unwrap().remove(k);
    }
    old["extra"] = json!({"fullness": 9, "scaleModifier": 0.97, "RideBoosts": {"jump": 2.0}, "held_item_visible": false, "HeldItemDroppableByAI": true});
    old["aspects"] = json!(["alpha"]);
    let q = Pokemon::from_json(&old).unwrap();
    assert!(q.is_alpha && q.extra.is_empty() && q.markings == [0; 6] && q.ride_stamina == 1.0);
    assert_eq!((q.fullness, q.scale_modifier, q.ride_boosts["JUMP"]), (4, 0.97, 2.0));
    assert!(!q.held_item_visible && q.can_drop_held_item);
    assert_eq!(move_data("thunderbolt").unwrap().effect_chances, [10.0]);
    assert!(move_data("tackle").unwrap().effect_chances.is_empty());
}

#[test]
fn regional_forms_use_their_form_data() {
    let r = parse_properties("rattata alolan").unwrap();
    assert_eq!(r.data().unwrap().types, ["dark", "normal"]);
    assert!(["gluttony", "hustle"].contains(&r.ability.as_str()), "{}", r.ability);
    let v = parse_properties("vulpix alolan").unwrap();
    assert_eq!((v.form_key().as_str(), v.data().unwrap().types.as_slice(), v.ability.as_str()), ("vulpix/Alola", &["ice".to_string()][..], "snowcloak"));
    assert_eq!(v.to_battle().species, "vulpixalola");
    let k = parse_properties("vulpix").unwrap();
    assert_eq!((k.form_key().as_str(), k.data().unwrap().types.as_slice(), k.to_battle().species.as_str()), ("vulpix", &["fire".to_string()][..], "vulpix"));
    // A form change keeps the ability slot: Kanto Rattata's Run Away (common 0) becomes Alolan Gluttony.
    let mut k = parse_properties("rattata ability=runaway").unwrap();
    let (old, ratio) = (k.data(), 1.0);
    k.aspects.push("alolan".into());
    k.form_changed(old, ratio);
    assert_eq!((k.ability.as_str(), k.hp), ("gluttony", k.max_hp()));
    assert_eq!(crate::evolution::evolutions(&v.form_key()).next().and_then(|e| e["result"].as_str()), Some("ninetales alolan"));
}

#[test]
fn summary_party_swap() {
    let mut slots: Vec<Option<Pokemon>> = ["bulbasaur", "charmander", "squirtle"].iter().map(|s| Pokemon::new(s, 5)).collect();
    slots.resize_with(PARTY_SIZE, || None);
    let ids: Vec<String> = slots.iter().flatten().map(|p| p.uuid.clone()).collect();
    let at = |s: &[Option<Pokemon>]| s.iter().map(|p| p.as_ref().map(|p| p.uuid.clone())).collect::<Vec<_>>();
    assert!(!swap_slots(&mut slots, &ids[1], "0 2")); // uuid not at `from`
    assert!(swap_slots(&mut slots, &ids[0], "0 2"));
    assert_eq!(slots[2].as_ref().unwrap().uuid, ids[0]);
    assert!(swap_slots(&mut slots, &ids[2], "0 5")); // empty target: moves there, leaving a gap
    assert_eq!(at(&slots), [None, Some(ids[1].clone()), Some(ids[0].clone()), None, None, Some(ids[2].clone())]);
    assert!(!swap_slots(&mut slots, &ids[1], "1 6") && !swap_slots(&mut slots, &ids[1], "0 3"));
}

/// The party save migration: old saves (a list, no gaps), gappy, full and empty parties keep every Pokémon; list
/// saves place members by UUID, never dropping one.
#[test]
fn party_slots_migrate_and_place() {
    let mons: Vec<Pokemon> = ["bulbasaur", "charmander", "squirtle", "pidgey", "rattata", "eevee", "pikachu"].iter().map(|s| Pokemon::new(s, 5).unwrap()).collect();
    let ids = |s: &[Option<Pokemon>]| s.iter().map(|p| p.as_ref().map(|p| p.species.clone())).collect::<Vec<_>>();
    let set = |s: &[Option<Pokemon>]| { let mut v: Vec<String> = s.iter().flatten().map(|p| p.uuid.clone()).collect(); v.sort(); v };
    let json_of = |s: &[Option<Pokemon>]| Value::Array(s.iter().map(|p| p.as_ref().map_or(Value::Null, Pokemon::to_json)).collect()).to_string();
    // Old format: a list with no nulls, as the port saved it before slots.
    for n in [0, 1, 3, 6] {
        let old = Value::Array(mons[..n].iter().map(Pokemon::to_json).collect()).to_string();
        let slots = parse_slots(&old);
        assert_eq!(slots.len(), PARTY_SIZE);
        assert_eq!(slots.iter().flatten().cloned().collect::<Vec<_>>(), mons[..n]);
        assert_eq!(parse_slots(&json_of(&slots)), slots); // round trip in the new format
    }
    assert_eq!(parse_slots(""), vec![None; PARTY_SIZE]);
    // A gappy party round-trips with its gaps; an oversize one keeps all seven.
    let gappy = vec![None, Some(mons[0].clone()), None, Some(mons[1].clone()), None, Some(mons[2].clone())];
    assert_eq!(parse_slots(&json_of(&gappy)), gappy);
    let big: Vec<Option<Pokemon>> = mons.iter().cloned().map(Some).collect();
    assert_eq!(parse_slots(&json_of(&big)), big);
    // place: a member gone leaves its slot empty; a new one takes the first empty slot; order of the list is ignored.
    let list = vec![mons[2].clone(), mons[0].clone()];
    let placed = place(gappy.clone(), &list);
    assert_eq!(ids(&placed), [None, Some("bulbasaur".into()), None, None, None, Some("squirtle".into())]);
    let placed = place(placed, &[mons[0].clone(), mons[2].clone(), mons[3].clone()]);
    assert_eq!(ids(&placed), [Some("pidgey".into()), Some("bulbasaur".into()), None, None, None, Some("squirtle".into())]);
    // A full party plus one: never dropped.
    let full = place(vec![None; PARTY_SIZE], &mons);
    assert_eq!((full.len(), set(&full)), (7, set(&big)));
    // Updated members keep their slot.
    let mut lv = mons[0].clone();
    lv.level = 9;
    assert_eq!(place(gappy.clone(), &[mons[1].clone(), mons[2].clone(), lv.clone()])[1], Some(lv));
}

/// Pokemon.level's setter keeps the HP ratio (clamped 0..1) across the max HP change, rounding up.
fn hp_after_level(hp: u32, old_max: u32, new_max: u32) -> u32 {
    let ratio = (hp as f32 / old_max.max(1) as f32).clamp(0.0, 1.0);
    ((ratio * new_max as f32).ceil() as u32).min(new_max)
}

#[cfg(test)]
mod hp_level_test {
    #[test]
    fn keeps_ratio() {
        assert_eq!(super::hp_after_level(10, 20, 30), 15);
        assert_eq!(super::hp_after_level(7, 20, 21), 8); // 7.35 rounds up
        assert_eq!(super::hp_after_level(0, 20, 30), 0);
        assert_eq!(super::hp_after_level(20, 20, 23), 23);
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("party::ACTIONS", ACTIONS.lock().map_or(0, |g| g.len())));
}
