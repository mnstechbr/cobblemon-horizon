//! StrongBattleAI (battles/ai/StrongBattleAI.kt with strongBattleAI/AIUtility.kt and ActiveTracker.kt), the NPC
//! trainers' AI, for singles. `observe` keeps the battle contexts the Kotlin AI reads from its ContextManagers
//! (boosts as stage counts, statuses, volatiles, weather, room, terrain, side hazards, screens, tailwind); `choose`
//! answers one Showdown request for the AI's side with the same decision order and numbers as the Kotlin.
//! Kotlin quirks are kept on purpose: weather is compared with "sunny"/"raining" (context ids are "sunnyday" and
//! "raindance"), `firstTurn` only clears through Fake Out (so the AI rarely switches by choice), the burn check looks
//! at the target, and every non-active ally counts as a switch-in for shouldSwitchOut.
use std::collections::HashMap;

use serde_json::Value;

use super::protocol::Msg;
use crate::party::{self, Pokemon, SpeciesData};

const SPEED_TIER_COEFFICIENT: f64 = 4.0;
const TYPE_MATCHUP_WEIGHT: f64 = 2.5;
const MOVE_DAMAGE_WEIGHT: f64 = 0.8;
const ANTI_BOOST_WEIGHT: f64 = 25.0;
const HP_WEIGHT: f64 = 0.25;
const HP_FRACTION_COEFFICIENT: f64 = 0.4;
const BOOST_WEIGHT_COEFFICIENT: i32 = 1;
const SWITCH_OUT_MATCHUP_THRESHOLD: f64 = -2.0;
const SELF_KO_MOVE_MATCHUP_THRESHOLD: f64 = 0.3;
const TRICK_ROOM_THRESHOLD: f64 = 85.0;
const RECOVERY_MOVE_THRESHOLD: f64 = 0.50;
const ACCURACY_SWITCH_THRESHOLD: i32 = -3;
const HP_SWITCH_OUT_THRESHOLD: f64 = 0.3;
const RANDOM_PROTECT_CHANCE: f64 = 0.3;
const STATUS_DAMAGE_CONSIDERATION_THRESHOLD: f64 = 0.8;

// ---- AIUtility ---------------------------------------------------------------------------------------------------

pub const TYPES: [&str; 18] = [
    "normal", "fire", "water", "electric", "grass", "ice", "fighting", "poison", "ground", "flying", "psychic", "bug", "rock",
    "ghost", "dragon", "dark", "steel", "fairy",
];
/// AIUtility.typeEffectiveness, rows attacker, columns defender, in TYPES order.
const CHART: [[f64; 18]; 18] = [
    [1., 1., 1., 1., 1., 1., 1., 1., 1., 1., 1., 1., 0.5, 0., 1., 1., 0.5, 1.],
    [1., 0.5, 0.5, 1., 2., 2., 1., 1., 1., 1., 1., 2., 0.5, 1., 0.5, 1., 2., 1.],
    [1., 2., 0.5, 1., 0.5, 1., 1., 1., 2., 1., 1., 1., 2., 1., 0.5, 1., 1., 1.],
    [1., 1., 2., 0.5, 0.5, 1., 1., 1., 0., 2., 1., 1., 1., 1., 0.5, 1., 1., 1.],
    [1., 0.5, 2., 1., 0.5, 1., 1., 0.5, 2., 0.5, 1., 0.5, 2., 1., 0.5, 1., 0.5, 1.],
    [1., 0.5, 0.5, 1., 2., 0.5, 1., 1., 2., 2., 1., 1., 1., 1., 2., 1., 0.5, 1.],
    [2., 1., 1., 1., 1., 2., 1., 0.5, 1., 0.5, 0.5, 0.5, 2., 0., 1., 2., 2., 0.5],
    [1., 1., 1., 1., 2., 1., 1., 0.5, 0.5, 1., 1., 1., 0.5, 0.5, 1., 1., 0., 2.],
    [1., 2., 1., 2., 0.5, 1., 1., 2., 1., 0., 1., 0.5, 2., 1., 1., 1., 2., 1.],
    [1., 1., 1., 0.5, 2., 1., 2., 1., 1., 1., 1., 2., 0.5, 1., 1., 1., 0.5, 1.],
    [1., 1., 1., 1., 1., 1., 2., 2., 1., 1., 0.5, 1., 1., 1., 1., 0., 0.5, 1.],
    [1., 0.5, 1., 1., 2., 1., 0.5, 0.5, 1., 0.5, 2., 1., 1., 0.5, 1., 2., 0.5, 0.5],
    [1., 2., 1., 1., 1., 2., 0.5, 1., 0.5, 2., 1., 2., 1., 1., 1., 1., 0.5, 1.],
    [0., 1., 1., 1., 1., 1., 1., 1., 1., 1., 2., 1., 1., 2., 1., 0.5, 1., 1.],
    [1., 1., 1., 1., 1., 1., 1., 1., 1., 1., 1., 1., 1., 1., 2., 1., 0.5, 0.],
    [1., 1., 1., 1., 1., 1., 0.5, 1., 1., 1., 2., 1., 1., 2., 1., 0.5, 1., 0.5],
    [1., 0.5, 0.5, 0.5, 1., 2., 1., 1., 1., 1., 1., 1., 2., 1., 1., 1., 0.5, 2.],
    [1., 0.5, 1., 1., 1., 1., 2., 0.5, 1., 1., 1., 1., 1., 1., 2., 2., 0.5, 1.],
];

/// AIUtility.getDamageMultiplier.
pub fn mult(atk: &str, def: &str) -> f64 {
    match (TYPES.iter().position(|t| *t == atk), TYPES.iter().position(|t| *t == def)) {
        (Some(a), Some(d)) => CHART[a][d],
        _ => 1.0,
    }
}

/// AIUtility.multiHitMoves: (min, max) hits.
fn multi_hit(id: &str) -> Option<(u32, u32)> {
    Some(match id {
        "armthrust" | "barrage" | "bonerush" | "bulletseed" | "cometpunch" | "doubleslap" | "furyattack" | "furyswipes"
        | "iciclespear" | "pinmissile" | "rockblast" | "scaleshot" | "spikecannon" | "tailslap" => (2, 5),
        "bonemerang" | "doublehit" | "doubleironbash" | "doublekick" | "dragondarts" | "dualchop" | "dualwingbeat"
        | "geargrind" | "twinbeam" | "twineedle" => (2, 2),
        // Listed twice in the Kotlin map; the later (3, 3) wins.
        "surgingstrikes" | "tripledive" | "watershuriken" => (3, 3),
        "tripleaxel" | "triplekick" => (1, 3),
        "populationbomb" => (1, 10),
        _ => return None,
    })
}

/// AIUtility.statusMoves (Statuses' showdown names; confusion is "confusion").
fn status_move(id: &str) -> Option<&'static str> {
    Some(match id {
        "willowisp" | "scald" | "scorchingsands" => "brn",
        "glare" | "nuzzle" | "stunspore" | "thunderwave" => "par",
        "darkvoid" | "hypnosis" | "lovelykiss" | "relicsong" | "sing" | "sleeppower" | "spore" | "yawn" => "slp",
        "chatter" | "confuseray" | "dynamicpunch" | "flatter" | "supersonic" | "swagger" | "sweetkiss" | "teeterdance" => "confusion",
        "poisongas" | "poisonpowder" | "toxicthread" => "psn",
        "toxic" => "tox",
        "curse" => "cursed",
        "leechseed" => "leech",
        _ => return None,
    })
}

fn persistent(status: &str) -> bool {
    matches!(status, "brn" | "par" | "slp" | "frz" | "psn" | "tox")
}

/// AIUtility.boostFromMoves: the stats a setup move raises (or lowers).
fn boost_from(id: &str) -> &'static [(&'static str, i32)] {
    match id {
        "bellydrum" => &[("atk", 6)],
        "bulkup" => &[("atk", 1), ("def", 1)],
        "clangoroussoul" | "clangoroussoulblaze" | "noretreat" => &[("atk", 1), ("def", 1), ("spa", 1), ("spd", 1), ("spe", 1)],
        "coil" => &[("atk", 1), ("def", 1), ("accuracy", 1)],
        "dragondance" | "tidyup" => &[("atk", 1), ("spe", 1)],
        "extremeevoboost" => &[("atk", 2), ("def", 2), ("spa", 2), ("spd", 2), ("spe", 2)],
        "filletaway" => &[("atk", 2), ("spa", 2), ("spe", 2)],
        "honeclaws" => &[("atk", 1), ("accuracy", 1)],
        "shellsmash" => &[("atk", 2), ("def", -1), ("spa", 2), ("spd", -1), ("spe", 2)],
        "shiftgear" => &[("atk", 1), ("spe", 2)],
        "swordsdance" => &[("atk", 2)],
        "victorydance" => &[("atk", 1), ("def", 1), ("spe", 1)],
        "acidarmor" | "barrier" | "irondefense" | "stuffcheeks" => &[("def", 2)],
        "cottonguard" => &[("def", 3)],
        "defensecurl" => &[("def", 1)],
        "shelter" => &[("def", 2), ("evasion", 1)],
        "stockpile" => &[("def", 1), ("spd", 1)],
        "amnesia" => &[("spd", 2)],
        "calmmind" | "takeheart" => &[("spa", 1), ("spd", 1)],
        "geomancy" => &[("spa", 2), ("spd", 2), ("spe", 2)],
        "nastyplot" => &[("spa", 2)],
        "quiverdance" => &[("spa", 1), ("spd", 1), ("spe", 1)],
        "tailglow" => &[("spa", 3)],
        "agility" | "autotomize" | "rockpolish" => &[("spe", 2)],
        "curse" => &[("atk", 1), ("def", 1), ("spe", -1)],
        "minimize" => &[("evasion", 2)],
        _ => &[],
    }
}

const ENTRY_HAZARDS: &[&str] = &["spikes", "stealthrock", "stickyweb", "toxicspikes"];
const ANTI_HAZARDS_MOVES: &[&str] = &["rapidspin", "defog", "tidyup"];
const ANTI_BOOST_MOVES: &[&str] = &["slearsmog", "haze"];
const PIVOT_MOVES: &[&str] = &["uturn", "flipturn", "partingshot", "batonpass", "shedtail", "voltswitch", "teleport"];
const SETUP_MOVES: &[&str] = &["tailwind", "trickroom", "auroraveil", "lightscreen", "reflect"];
const SELF_RECOVERY_MOVES: &[&str] = &["healorder", "milkdrink", "recover", "rest", "roost", "slackoff", "softboiled"];
const WEATHER_SETUP_MOVES: &[(&str, &str)] =
    &[("chillyreception", "Snow"), ("hail", "Hail"), ("raindance", "RainDance"), ("sandstorm", "Sandstorm"), ("snowscape", "Snow"), ("sunnyday", "SunnyDay")];
const ACCURACY_LOWERING_MOVES: &[&str] = &[
    "flash", "kinesis", "leaftornado", "mirrorshot", "mudbomb", "mudslap", "muddywater", "nightgaze", "octazooka", "sandattack",
    "secretpower", "smokescreen",
];
const PROTECT_MOVES: &[&str] = &["protect", "banefulbunker", "obstruct", "craftyshield", "detect", "quickguard", "spikyshield", "silktrap"];

/// AIUtility.canAffectWithStatus.
fn can_affect_with_status(status: &str, types: &[String], ability: Option<&str>) -> bool {
    let (typing, abilities): (&[&str], &[&str]) = match status {
        "brn" => (&["fire"], &["waterbubble", "waterveil", "flareboost", "guts", "magicguard"]),
        "par" => (&["electric"], &["limber", "guts"]),
        "slp" => (&["grass"], &["insomnia", "sweetveil"]),
        "confusion" => (&["fire"], &["owntempo", "oblivious"]),
        "psn" | "tox" => (&["poison", "steel"], &["immunity", "poisonheal", "guts", "magicguard"]),
        "cursed" => (&["ghost"], &["magicguard"]),
        "leech" => (&["grass"], &["liquidooze", "magicguard"]),
        _ => return true,
    };
    !types.iter().any(|t| typing.contains(&t.as_str())) && !ability.is_some_and(|a| abilities.contains(&a))
}

/// AIUtility.typeImmuneAbilities.
pub fn type_immune_ability(ability: &str) -> Option<&'static str> {
    Some(match ability {
        "lightningrod" | "motordrive" | "voltabsorb" => "electric",
        "flashfire" | "wellbakedbody" => "fire",
        "levitate" | "eartheater" => "ground",
        "sapsipper" => "grass",
        "stormdrain" | "waterabsorb" | "dryskin" => "water",
        _ => return None,
    })
}

// ---- contexts and tracker ----------------------------------------------------------------------------------------

/// A Pokémon's ContextManager buckets the AI reads.
#[derive(Default, Clone)]
struct Contexts {
    /// BOOST / UNBOOST: one entry per stage, counted per stat.
    boost: HashMap<String, i32>,
    unboost: HashMap<String, i32>,
    status: Vec<String>,
    volatile: Vec<String>,
}

/// TrackerPokemon's remembered state (refreshed for active Pokémon at each decision).
#[derive(Clone)]
struct Track {
    hp: f64,
    boosts: HashMap<String, i32>,
    status: Option<String>,
    volatile: Option<String>,
    /// Opponents: species seen and the guessed ability (its first one).
    seen: bool,
    ability: Option<String>,
    first_turn: bool,
    protect_count: i32,
}

impl Default for Track {
    fn default() -> Self {
        Track { hp: 0.0, boosts: HashMap::new(), status: None, volatile: None, seen: false, ability: None, first_turn: true, protect_count: 0 }
    }
}

#[derive(Default, Clone)]
struct SideCtx {
    hazards: Vec<String>,
    screens: Vec<String>,
    tailwind: Option<String>,
}

/// One TrackerPokemon as the decision sees it.
#[derive(Clone)]
struct V {
    id: String,
    ally: bool,
    species: Option<&'static SpeciesData>,
    level: u32,
    /// pokemon?.ability (allies) or the tracked currentAbility.
    ability: Option<String>,
    types: Vec<String>,
    /// Allies' moveset (move ids); opponents' are never filled in.
    moves: Vec<String>,
    hp: f64,
    boosts: HashMap<String, i32>,
    status: Option<String>,
    volatile: Option<String>,
    held: String,
}

impl V {
    fn boost(&self, stat: &str) -> i32 {
        self.boosts.get(stat).copied().unwrap_or(0)
    }

    fn base(&self, i: usize) -> f64 {
        self.species.map_or(0.0, |s| s.base[i] as f64)
    }
}

/// MoveTemplate.getEffectiveElementalType and HiddenPowerUtil, only for this active user's request.
fn effective_move_type<'a>(p: &Pokemon, id: &str, kind: &'a str, category: &str) -> &'a str {
    if id == "hiddenpower" {
        const TYPES: [&str; 16] = [
            "fighting", "flying", "poison", "ground", "rock", "bug", "ghost", "steel",
            "fire", "water", "grass", "electric", "psychic", "ice", "dragon", "dark",
        ];
        // Natural IVs, Speed before the special stats, even after hyper training.
        let parity: usize = [0, 1, 2, 5, 3, 4].into_iter().enumerate()
            .map(|(bit, stat)| ((p.ivs[stat] & 1) as usize) << bit).sum();
        return TYPES[parity * 15 / 63];
    }
    if kind != "normal" {
        return if p.ability == "normalize" { "normal" } else { kind };
    }
    if category == "status" {
        return kind;
    }
    match p.ability.as_str() {
        "pixilate" => "fairy",
        "aerilate" => "flying",
        "refrigerate" => "ice",
        "galvanize" => "electric",
        _ => kind,
    }
}

/// One move of the request (InBattleMove) with its MoveTemplate facts.
#[derive(Clone, Debug)]
struct Mv {
    /// 1-based place in the request's moves.
    index: usize,
    id: String,
    pp: u64,
    maxpp: u64,
    target: String,
    disabled: bool,
    kind: String,
    category: String,
    power: f64,
}

impl Mv {
    fn must_be_used(&self) -> bool {
        self.maxpp == 100 && self.pp == 100 && self.target == "self"
    }

    fn can_be_used(&self) -> bool {
        (self.pp > 0 && !self.disabled) || self.must_be_used()
    }
}

/// A field position (ActiveBattlePokemon as a Targetable): the AI's side or the opposing one, and the 0-based slot.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Tgt {
    ally: bool,
    slot: usize,
}

fn effect_id(raw: &str) -> String {
    let raw = raw.trim_start_matches("[from]").trim();
    let raw = ["move:", "ability:", "item:", "bagitem:"].iter().find_map(|p| raw.strip_prefix(p)).unwrap_or(raw);
    raw.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase()
}

/// The position part of an ident (`p2a: <uuid>` -> `p2a`).
fn pos_of(ident: &str) -> String {
    ident.get(..3).unwrap_or("").to_owned()
}

fn uuid_of(ident: &str) -> &str {
    ident.split_once(": ").map_or(ident, |(_, u)| u.trim())
}

fn rand_f() -> f64 {
    party::rand(1_000_000) as f64 / 1_000_000.0
}

pub struct StrongAi {
    skill: u32,
    /// The AI's Showdown side ("p2").
    side: String,
    ctx: HashMap<String, Contexts>,
    tracks: HashMap<String, Track>,
    initialized: bool,
    /// Uuids the tracker holds as active, per side (ally, opponent).
    ally_active: Vec<String>,
    opp_active: Vec<String>,
    /// Showdown's active Pokémon per position (`p2a`), from switch and swap lines.
    field: HashMap<String, String>,
    weather: Option<String>,
    terrain: Option<String>,
    room: Option<String>,
    sides: [SideCtx; 2],
    // Per-decision views.
    allies: Vec<V>,
    opps: Vec<V>,
    me: Option<V>,
    moves: Vec<Mv>,
    trapped: bool,
    /// The deciding Pokémon's slot, the slots per side, the other allied actives and the opposing actives' slots
    /// (parallel to `opps`).
    slot: usize,
    n: usize,
    ally_act: Vec<(usize, V)>,
    opp_slots: Vec<usize>,
}

impl StrongAi {
    pub fn new(skill: i64, side: &str) -> StrongAi {
        StrongAi {
            skill: skill.clamp(0, 5) as u32,
            side: side.into(),
            ctx: HashMap::new(),
            tracks: HashMap::new(),
            initialized: false,
            ally_active: vec![],
            opp_active: vec![],
            field: HashMap::new(),
            weather: None,
            terrain: None,
            room: None,
            sides: Default::default(),
            allies: vec![],
            opps: vec![],
            me: None,
            moves: vec![],
            trapped: false,
            slot: 0,
            n: 1,
            ally_act: vec![],
            opp_slots: vec![],
        }
    }

    fn c(&mut self, ident: &str) -> &mut Contexts {
        self.ctx.entry(uuid_of(ident).to_owned()).or_default()
    }

    /// The interpreter's context bookkeeping for one protocol message.
    pub fn observe(&mut self, m: &Msg) {
        match m {
            Msg::Switch { ident, .. } => {
                let sid = pos_of(ident);
                let new = uuid_of(ident).to_owned();
                if let Some(old) = self.field.insert(sid, new.clone()).filter(|o| *o != new) {
                    // SwitchInstruction: the old Pokémon's volatiles and boosts go.
                    let c = self.ctx.entry(old).or_default();
                    c.volatile.clear();
                    c.boost.clear();
                    c.unboost.clear();
                }
            }
            Msg::Faint(ident) => {
                let c = self.c(ident);
                c.status.clear();
                c.volatile.clear();
                c.boost.clear();
                c.unboost.clear();
                let sid = pos_of(ident);
                if self.field.get(&sid).is_some_and(|u| u == uuid_of(ident)) {
                    self.field.remove(&sid);
                }
            }
            Msg::Other(l) => self.other(l),
            _ => {}
        }
    }

    fn other(&mut self, l: &str) {
        let f: Vec<&str> = l.split('|').collect();
        let arg = |i: usize| f.get(i).copied().unwrap_or("");
        let has = |o: &str| f.iter().any(|x| x.trim() == format!("[{o}]"));
        match f[0] {
            "-boost" | "-unboost" => {
                let n: i32 = arg(3).parse().unwrap_or(0);
                let stat = arg(2).to_owned();
                let boost = f[0] == "-boost";
                let c = self.c(arg(1));
                *(if boost { &mut c.boost } else { &mut c.unboost }).entry(stat).or_default() += n.max(0);
            }
            // SetBoostInstruction adds a single BOOST context.
            "-setboost" => *self.c(arg(1)).boost.entry(arg(2).to_owned()).or_default() += 1,
            "-clearboost" => {
                let c = self.c(arg(1));
                c.boost.clear();
                c.unboost.clear();
            }
            "-clearnegativeboost" => self.c(arg(1)).unboost.clear(),
            "-clearallboost" => {
                for u in self.field.values().cloned().collect::<Vec<_>>() {
                    let c = self.ctx.entry(u).or_default();
                    c.boost.clear();
                    c.unboost.clear();
                }
            }
            // `|swap|p2a: <uuid>|1`: shift and Ally Switch trade two positions.
            "swap" => {
                let (from, to) = (pos_of(arg(1)), arg(2).parse::<u8>().ok());
                if let (Some(sid), Some(to)) = (from.get(..2), to) {
                    let to = format!("{sid}{}", (b'a' + to) as char);
                    let (a, b) = (self.field.remove(&from), self.field.remove(&to));
                    if let Some(b) = b {
                        self.field.insert(from.clone(), b);
                    }
                    if let Some(a) = a {
                        self.field.insert(to, a);
                    }
                }
            }
            "-invertboost" => {
                let c = self.c(arg(1));
                std::mem::swap(&mut c.boost, &mut c.unboost);
            }
            "-swapboost" => {
                let (a, b) = (uuid_of(arg(1)).to_owned(), uuid_of(arg(2)).to_owned());
                let ca = self.ctx.get(&a).cloned().unwrap_or_default();
                let cb = self.ctx.get(&b).cloned().unwrap_or_default();
                let x = self.ctx.entry(a).or_default();
                (x.boost, x.unboost) = (cb.boost, cb.unboost);
                let y = self.ctx.entry(b).or_default();
                (y.boost, y.unboost) = (ca.boost, ca.unboost);
            }
            "-copyboost" => {
                let from = self.ctx.get(uuid_of(arg(2))).cloned().unwrap_or_default();
                let c = self.c(arg(1));
                (c.boost, c.unboost) = (from.boost, from.unboost);
            }
            "-status" => {
                let s = arg(2).to_owned();
                self.c(arg(1)).status.push(s);
            }
            "-curestatus" => {
                let s = arg(2).to_owned();
                self.c(arg(1)).status.retain(|x| *x != s);
            }
            "-start" => {
                let id = effect_id(arg(2));
                if !id.contains("perish") {
                    self.c(arg(1)).volatile.push(id);
                }
            }
            "-end" => {
                let id = effect_id(arg(2));
                self.c(arg(1)).volatile.retain(|x| *x != id);
            }
            "-weather" => {
                let id = effect_id(arg(1));
                if has("upkeep") {
                } else if id == "none" {
                    self.weather = None;
                } else {
                    self.weather = Some(id);
                }
            }
            "-fieldstart" | "-fieldend" => {
                let start = f[0] == "-fieldstart";
                let slot = match arg(1).rsplit(' ').next().unwrap_or("").to_lowercase().as_str() {
                    "room" => &mut self.room,
                    "terrain" => &mut self.terrain,
                    _ => return,
                };
                *slot = start.then(|| effect_id(arg(1)));
            }
            "-sidestart" | "-sideend" => {
                let start = f[0] == "-sidestart";
                let side = &mut self.sides[if arg(1).as_bytes().get(1) == Some(&b'1') { 0 } else { 1 }];
                let id = effect_id(arg(2));
                let list = match arg(2).rsplit(' ').next().unwrap_or("").to_lowercase().as_str() {
                    "reflect" | "screen" | "veil" => &mut side.screens,
                    "spikes" | "rock" | "web" => &mut side.hazards,
                    "tailwind" => {
                        side.tailwind = start.then_some(id);
                        return;
                    }
                    _ => return,
                };
                if start {
                    list.push(id);
                } else {
                    list.retain(|x| *x != id);
                }
            }
            _ => {}
        }
    }

    fn side_index(&self) -> usize {
        if self.side == "p1" { 0 } else { 1 }
    }

    fn view(&self, p: &Pokemon, ally: bool) -> V {
        let t = self.tracks.get(&p.uuid).cloned().unwrap_or_default();
        let species = party::species(&p.species).filter(|_| ally || t.seen);
        V {
            id: p.uuid.clone(),
            ally,
            species,
            level: p.level,
            ability: if ally { Some(p.ability.replace('_', "")) } else { t.ability.clone() },
            // pokemon.types is the form's; abilities and base speed stay the species' (as StrongBattleAI reads them).
            types: p.data().filter(|_| ally || t.seen).map_or(vec![], |s| s.types.clone()),
            moves: if ally { p.moves.iter().map(|m| m.id.replace('_', "")).collect() } else { vec![] },
            hp: t.hp,
            boosts: t.boosts.clone(),
            status: t.status.clone(),
            volatile: t.volatile.clone(),
            held: p.held_item.clone(),
        }
    }

    /// ActiveTracker.initialize / updateActiveState for this decision.
    fn update(&mut self, allies: &[Pokemon], opps: &[Pokemon], ally_active: &[String]) {
        let hp = |p: &Pokemon| p.hp as f64 / p.max_hp().max(1) as f64;
        if !self.initialized {
            self.initialized = true;
            for p in allies {
                let t = self.tracks.entry(p.uuid.clone()).or_default();
                t.hp = hp(p);
            }
            self.ally_active = ally_active.to_vec();
            self.opp_active = self.opp_field(opps).into_iter().map(|x| x.1).collect();
        }
        let new_allies: Vec<String> = ally_active.to_vec();
        let new_opps: Vec<String> = self.opp_field(opps).into_iter().map(|x| x.1).collect();
        for u in new_allies.iter().filter(|u| !self.ally_active.contains(u)) {
            self.tracks.entry(u.clone()).or_default().first_turn = true;
        }
        for u in new_opps.iter().filter(|u| !self.opp_active.contains(u)) {
            self.tracks.entry(u.clone()).or_default().first_turn = true;
        }
        self.ally_active = new_allies;
        self.opp_active = new_opps;
        let actives: Vec<(Pokemon, bool)> = allies
            .iter()
            .filter(|p| self.ally_active.contains(&p.uuid))
            .map(|p| (p.clone(), true))
            .chain(opps.iter().filter(|p| self.opp_active.contains(&p.uuid)).map(|p| (p.clone(), false)))
            .collect();
        for (p, ally) in actives {
            let c = self.ctx.get(&p.uuid).cloned().unwrap_or_default();
            let t = self.tracks.entry(p.uuid.clone()).or_default();
            for stat in ["atk", "def", "spa", "spd", "spe", "accuracy", "evasion"] {
                t.boosts.insert(stat.into(), c.boost.get(stat).copied().unwrap_or(0) - c.unboost.get(stat).copied().unwrap_or(0));
            }
            t.status = Some(p.status.clone()).filter(|s| !s.is_empty()).or_else(|| c.status.last().cloned());
            t.volatile = c.volatile.last().cloned();
            t.hp = hp(&p);
            if !ally {
                // An opponent's ability is guessed as its species' first one once it has been seen.
                t.seen = true;
                t.ability = party::species(&p.species).and_then(|s| s.abilities.first()).map(|a| a.replace('_', ""));
            }
        }
    }

    /// The opposing side's living actives by slot, from the switch lines.
    fn opp_field(&self, opps: &[Pokemon]) -> Vec<(usize, String)> {
        let opp_sid = if self.side == "p1" { "p2" } else { "p1" };
        (0..self.n.max(1))
            .filter_map(|i| self.field.get(&format!("{opp_sid}{}", (b'a' + i as u8) as char)).map(|u| (i, u.clone())))
            .filter(|(_, u)| opps.iter().any(|o| &o.uuid == u && o.hp > 0))
            .collect()
    }

    // ---- estimations ---------------------------------------------------------------------------------------------

    fn trick_room(&self) -> f64 {
        if self.room.as_deref() == Some("trickroom") { -1.0 } else { 1.0 }
    }

    /// statEstimationActive. `stat` indexes base stats (1 atk .. 5 spe); `key` is the boost key.
    fn est(&self, v: &V, stat: usize) -> f64 {
        let key = ["hp", "atk", "def", "spa", "spd", "spe"][stat];
        let boost = v.boost(key);
        let actual = if boost > 1 { (2 + boost) as f64 / 2.0 } else { 2.0 / (2.0 - boost as f64) };
        ((2.0 * v.base(stat) + 31.0) + 5.0) * actual
    }

    fn move_damage_multiplier(&self, kind: &str, defender: &V) -> f64 {
        defender.types.iter().map(|d| mult(kind, d)).product()
    }

    fn best_damage_multiplier(&self, attacker: &V, defender: &V) -> f64 {
        let mut best = 1.0;
        for m in &attacker.moves {
            let kind = party::move_data(m).map_or("normal", |d| d.kind.as_str());
            let x: f64 = defender.types.iter().map(|d| mult(kind, d)).product();
            if x > best {
                best = x;
            }
        }
        best
    }

    fn type_matchup(&self, a: &V, d: &V) -> f64 {
        let mut x = 1.0;
        for at in &a.types {
            for dt in &d.types {
                x *= mult(at, dt);
            }
        }
        x
    }

    fn expected_hits(id: &str) -> f64 {
        if id == "triplekick" || id == "tripleaxel" {
            return (1.0f64 + 2.0 * 0.9 + 3.0 * 0.81).floor();
        }
        if id == "populationbomb" {
            return 7.0;
        }
        match multi_hit(id) {
            None => 1.0,
            Some((a, b)) if a == b => a as f64,
            Some(_) => ((2 + 3) / 3 + (4 + 5) / 6) as f64,
        }
    }

    /// calculateDamage(move, attacker, opponent).
    fn damage(&self, mv: &Mv, attacker: &V, opp: &V) -> f64 {
        if party::move_data(&mv.id).is_none() {
            return 0.0;
        }
        let oab = opp.ability.as_deref().unwrap_or("unknown");
        if type_immune_ability(oab) == Some(mv.kind.as_str()) || (oab == "suctioncup" && mv.id == "roar") || mv.id == "whirlwind" {
            return 0.0;
        }
        let physical = self.est(attacker, 1) / self.est(opp, 2);
        let special = self.est(attacker, 3) / self.est(opp, 4);
        let ratio = if mv.category == "physical" { physical } else { special };
        let stab = match () {
            _ if attacker.types.contains(&mv.kind) && attacker.ability.as_deref() == Some("adaptability") => 2.0,
            _ if attacker.types.contains(&mv.kind) => 1.5,
            _ => 1.0,
        };
        let w = self.weather.as_deref();
        let weather = match () {
            _ if w == Some("sunny") && (mv.kind == "fire" || mv.id == "hydrosteam") => 1.5,
            _ if w == Some("sunny") && mv.kind == "water" => 0.5,
            _ if w == Some("raining") && mv.kind == "water" => 1.5,
            _ if w == Some("raining") && mv.kind == "fire" => 0.5,
            _ => 1.0,
        };
        let types = self.move_damage_multiplier(&mv.kind, opp);
        let burn = if opp.status.as_deref() == Some("brn") && mv.category == "physical" { 0.5 } else { 1.0 };
        let level = ((2 * attacker.level) / 5 + 2) as f64;
        let mut damage = (level * mv.power * ratio) / 50.0 + 2.0;
        damage *= weather * stab * types * burn * Self::expected_hits(&mv.id);
        damage
    }

    /// MoveTarget.targetList from the deciding Pokémon, empty positions included (getAllActivePokemon).
    fn single_targets_raw(&self, target: &str) -> Option<Vec<Tgt>> {
        let me = Tgt { ally: true, slot: self.slot };
        let n = self.n.max(1);
        let all: Vec<Tgt> = (0..n).map(|slot| Tgt { ally: true, slot }).chain((0..n).map(|slot| Tgt { ally: false, slot })).collect();
        // getAdjacent: an opponent's digit is mirrored (sideSize - digit + 1) before the distance.
        let adjacent = |t: &Tgt| (if t.ally { t.slot } else { n - 1 - t.slot }).abs_diff(self.slot) <= 1 && *t != me;
        let pick = |f: &dyn Fn(&Tgt) -> bool| all.iter().copied().filter(|t| f(t)).collect::<Vec<_>>();
        match target {
            "any" => Some(pick(&|t| *t != me)),
            "normal" => Some(pick(&adjacent)),
            "adjacentAlly" => Some(pick(&|t| t.ally && adjacent(t))),
            "adjacentAllyOrSelf" => Some([pick(&|t| t.ally && adjacent(t)), vec![me]].concat()),
            "adjacentFoe" => Some(pick(&|t| !t.ally && adjacent(t))),
            _ => None,
        }
    }

    /// targetList filtered to occupied positions (`battlePokemon != null`), as the decisions read it.
    fn single_targets(&self, target: &str) -> Option<Vec<Tgt>> {
        self.single_targets_raw(target).map(|v| v.into_iter().filter(|t| self.tgt_view(*t).is_some()).collect())
    }

    /// getMultiTargetList, occupied positions only.
    fn multi_targets(&self, target: &str) -> Option<Vec<Tgt>> {
        let me = Tgt { ally: true, slot: self.slot };
        let n = self.n.max(1);
        let all: Vec<Tgt> = (0..n).map(|slot| Tgt { ally: true, slot }).chain((0..n).map(|slot| Tgt { ally: false, slot })).collect();
        let adjacent = |t: &Tgt| (if t.ally { t.slot } else { n - 1 - t.slot }).abs_diff(self.slot) <= 1 && *t != me;
        let v: Vec<Tgt> = match target {
            "all" => all,
            "allAdjacent" => all.into_iter().filter(adjacent).collect(),
            "allAdjacentFoes" => all.into_iter().filter(|t| !t.ally && adjacent(t)).collect(),
            "self" | "randomNormal" | "scripted" => vec![me],
            "allies" | "allySide" | "allyTeam" => all.into_iter().filter(|t| t.ally).collect(),
            "foeSide" => all.into_iter().filter(|t| !t.ally).collect(),
            _ => return None,
        };
        Some(v.into_iter().filter(|t| self.tgt_view(*t).is_some()).collect())
    }

    fn me(&self) -> &V {
        self.me.as_ref().expect("active")
    }

    fn tgt_view(&self, t: Tgt) -> Option<&V> {
        match t {
            Tgt { ally: true, slot } if slot == self.slot => self.me.as_ref(),
            Tgt { ally: true, slot } => self.ally_act.iter().find(|a| a.0 == slot).map(|a| &a.1),
            Tgt { slot, .. } => self.opp_slots.iter().position(|s| *s == slot).and_then(|i| self.opps.get(i)),
        }
    }

    /// calculateDamage(move, attacker, attackerTracker): the best single target, or the net damage of a spread move.
    fn damage_target(&self, mv: &Mv) -> (Option<Tgt>, f64) {
        if ["self", "adjacentAlly", "adjacentAllyOrSelf", "allyTeam", "allies", "allySide", "scripted", "randomNormal"].contains(&mv.target.as_str()) {
            return (None, 0.0);
        }
        let me = self.me();
        if let Some(single) = self.single_targets(&mv.target).filter(|s| !s.is_empty()) {
            return single
                .into_iter()
                .filter_map(|t| self.tgt_view(t).filter(|v| !v.ally).map(|v| (Some(t), self.damage(mv, me, v))))
                .fold((None, f64::MIN), |a, b| if b.1 > a.1 { b } else { a });
        }
        if let Some(multi) = self.multi_targets(&mv.target).filter(|s| !s.is_empty()) {
            let (allies, opps): (Vec<Tgt>, Vec<Tgt>) = multi.into_iter().partition(|t| t.ally);
            let o: f64 = opps.iter().filter_map(|t| self.tgt_view(*t)).map(|v| self.damage(mv, me, v)).sum();
            let a: f64 = allies.iter().filter_map(|t| self.tgt_view(*t)).map(|v| self.damage(mv, me, v)).sum();
            return (None, o - a);
        }
        (None, 0.0)
    }

    fn most_damaging_move(&self, sel: &Mv, mon: &V, opp: &V) -> bool {
        let d = self.damage(sel, mon, opp);
        if self.moves.iter().filter(|m| !m.disabled && m.id != sel.id).any(|m| self.damage(m, mon, opp) > d) {
            return false;
        }
        d > 0.0
    }

    /// estimateMatchup: the active Pokémon (or `other`, a switch-in) against the opposing active ones.
    fn estimate_matchup(&self, other: Option<&V>) -> f64 {
        let mon = other.unwrap_or_else(|| self.me());
        let speed = self.est(mon, 5);
        let mut score = 1.0;
        for opp in &self.opps {
            score += self.best_damage_multiplier(mon, opp) * MOVE_DAMAGE_WEIGHT + self.type_matchup(mon, opp) * TYPE_MATCHUP_WEIGHT;
            score -= self.best_damage_multiplier(opp, mon) * MOVE_DAMAGE_WEIGHT + self.type_matchup(opp, mon) * TYPE_MATCHUP_WEIGHT;
            let os = self.est(opp, 5);
            if speed > os {
                score += SPEED_TIER_COEFFICIENT * self.trick_room();
            } else if os > speed {
                score -= SPEED_TIER_COEFFICIENT * self.trick_room();
            }
            score += mon.hp * HP_FRACTION_COEFFICIENT * HP_WEIGHT;
            score -= opp.hp * HP_FRACTION_COEFFICIENT * HP_WEIGHT;
        }
        if self.opps.iter().any(|o| o.boost("atk") > 1 || o.boost("spa") > 1)
            && (mon.moves.iter().any(|m| ANTI_BOOST_MOVES.contains(&m.as_str())) || mon.ability.as_deref() == Some("unaware"))
        {
            score += ANTI_BOOST_WEIGHT;
        }
        score
    }

    fn has_major_status_immunity(&self, t: &V) -> bool {
        let Some(a) = t.ability.as_deref() else { return false };
        a == "comatose" || a == "purifyingsalt" || (self.weather.as_deref() == Some("sunny") && a == "leafguard")
    }

    fn first_turn(&self, id: &str) -> bool {
        self.tracks.get(id).is_none_or(|t| t.first_turn)
    }

    fn should_switch_out(&self) -> bool {
        if self.trapped {
            return false;
        }
        let me = self.me();
        if self.first_turn(&me.id) {
            return false;
        }
        // actorTracker.party.filter { currentHp!! > 0 }: currentHp is the max HP, so every benched ally counts.
        let switches = &self.allies;
        let speed = self.est(me, 5);
        let opp_speeds: Vec<f64> = self.opps.iter().map(|o| self.est(o, 5)).collect();
        let current = self.estimate_matchup(None);
        let best = switches.iter().map(|s| self.estimate_matchup(Some(s))).fold(None, |a: Option<f64>, b| Some(a.map_or(b, |a| a.max(b)))).unwrap_or(current);
        if best <= current + current.abs() * 0.5 + 3.0 {
            return false;
        }
        if best < 1.0 {
            return false;
        }
        if me.hp < HP_SWITCH_OUT_THRESHOLD && opp_speeds.iter().any(|s| *s > speed) {
            return false;
        }
        let legal = me.species.map_or(&[][..], |s| &s.abilities[..]);
        for a in ["truant", "slowstart"] {
            if me.ability.as_deref() == Some(a) && !legal.iter().any(|l| l.replace('_', "") == a) {
                return true;
            }
        }
        let (usable, unusable): (Vec<&Mv>, Vec<&Mv>) = self.moves.iter().partition(|m| m.can_be_used());
        if !unusable.is_empty() && usable.iter().all(|m| self.opps.iter().all(|o| self.move_damage_multiplier(&m.kind, o) == 0.0) || m.power < 40.0) {
            return true;
        }
        if switches.is_empty() || !switches.iter().any(|s| self.estimate_matchup(Some(s)) > 0.0) {
            return false;
        }
        if self.opps.iter().any(|o| o.boost("accuracy") <= ACCURACY_SWITCH_THRESHOLD || o.boost("def") <= -3 || o.boost("spd") <= -3) {
            return true;
        }
        let physical = |o: &V| o.base(1) > o.base(3);
        if self.opps.iter().any(|o| if physical(o) { o.boost("atk") <= -3 } else { o.boost("spa") <= -3 }) {
            return true;
        }
        self.estimate_matchup(None) < SWITCH_OUT_MATCHUP_THRESHOLD && me.hp > HP_SWITCH_OUT_THRESHOLD
    }

    // ---- choices ---------------------------------------------------------------------------------------------------

    /// chooseMove: the move, aimed at `target` or a random foe among its targets.
    fn choose_move(&self, mv: &Mv, target: Option<Tgt>) -> String {
        let targets = if mv.must_be_used() { None } else { self.single_targets_raw(&mv.target) };
        match targets.filter(|t| !t.is_empty()) {
            None => format!("move {}", mv.index),
            Some(ts) => {
                let foes: Vec<Tgt> = ts.iter().copied().filter(|t| !t.ally).collect();
                let pool = if foes.is_empty() { &ts } else { &foes };
                let t = target.unwrap_or(pool[party::rand(pool.len() as u32) as usize]);
                // getSignedDigitRelativeTo: "-" for the user's side, "+" for the other, then the 1-based slot.
                format!("move {} {}{}", mv.index, if t.ally { '-' } else { '+' }, t.slot + 1)
            }
        }
    }

    fn check_skill(&self) -> bool {
        self.skill == 5 || party::rand(100) < self.skill * 20
    }

    fn check_switch_out_skill(&self) -> bool {
        let chance = match self.skill {
            3 => 0.20,
            4 => 0.60,
            5 => 1.00,
            _ => 0.0,
        };
        rand_f() <= chance
    }

    /// SwitchActionResponse: Showdown's place of `uuid` in the request's side.
    fn switch_to(req: &Value, uuid: &str) -> Option<String> {
        let ps = req["side"]["pokemon"].as_array()?;
        let i = ps.iter().position(|p| ident_uuid(p) == Some(uuid))?;
        Some(format!("switch {}", i + 1))
    }

    fn best_switch(&self, available: &[V]) -> Option<String> {
        let best = available.iter().map(|s| self.estimate_matchup(Some(s))).fold(None, |a: Option<f64>, b| Some(a.map_or(b, |a| a.max(b))))?;
        available.iter().find(|s| self.estimate_matchup(Some(s)) == best).map(|s| s.id.clone())
    }

    /// StrongBattleAI.choose for one request of the AI's side. `allies` is the AI's team, `opps` the other side's,
    /// both as the battle has them. None when there's nothing to send.
    /// AIBattleActor.onTurn: one choice per active slot (StrongBattleAI.choose), joined as Showdown wants them.
    pub fn choose(&mut self, req: &Value, allies: &[Pokemon], opps: &[Pokemon]) -> Option<String> {
        if req["wait"] == true || req["teamPreview"] == true {
            return None;
        }
        let len = |k: &str| req[k].as_array().map_or(0, Vec::len);
        self.n = len("active").max(len("forceSwitch")).max(1);
        let side: Vec<&Value> = req["side"]["pokemon"].as_array().map(|v| v.iter().collect()).unwrap_or_default();
        let alive = |u: &str| allies.iter().any(|a| a.uuid == u && a.hp > 0);
        // Showdown lists the actives first, in slot order.
        let slot_uuid: Vec<Option<String>> = (0..self.n)
            .map(|i| side.get(i).filter(|p| p["active"] == true).and_then(|p| ident_uuid(p)).filter(|u| alive(u)).map(str::to_owned))
            .collect();
        let alive_active: Vec<String> = slot_uuid.iter().flatten().cloned().collect();
        self.update(allies, opps, &alive_active);
        let field = self.opp_field(opps);
        self.opp_slots = field.iter().map(|x| x.0).collect();
        self.opps = field.iter().filter_map(|(_, u)| opps.iter().find(|p| &p.uuid == u)).map(|p| self.view(p, false)).collect();
        let mut picked: Vec<String> = vec![];
        let mut out = vec![];
        for i in 0..self.n {
            self.slot = i;
            let me = slot_uuid[i].as_deref();
            let ally_views: Vec<V> = allies.iter().filter(|p| Some(p.uuid.as_str()) != me).map(|p| self.view(p, true)).collect();
            let available: Vec<V> = ally_views
                .iter()
                .filter(|v| alive(&v.id) && !picked.contains(&v.id) && side.iter().any(|p| ident_uuid(p) == Some(v.id.as_str()) && p["active"] != true
                    && !p["condition"].as_str().is_some_and(|c| c.ends_with("fnt"))))
                .cloned()
                .collect();
            self.allies = ally_views;
            self.ally_act = slot_uuid
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .filter_map(|(j, u)| u.as_ref().and_then(|u| allies.iter().find(|a| &a.uuid == u)).map(|p| (j, self.view(p, true))))
                .collect();
            let user = me.and_then(|u| allies.iter().find(|a| a.uuid == u));
            self.me = user.map(|p| self.view(p, true));
            let choice = if req["forceSwitch"].is_array() && req["forceSwitch"][i] != true {
                "pass".into()
            } else if req["forceSwitch"][i] == true || self.me.is_none() {
                let pick = if self.opps.is_empty() && self.me.is_none() {
                    // estimateMatchup needs an active Pokémon to compare; with no one on the field, the first that can go.
                    available.first().map(|s| s.id.clone())
                } else {
                    if self.me.is_none() {
                        self.me = available.first().cloned();
                    }
                    self.best_switch(&available)
                };
                match pick.as_deref().and_then(|u| Self::switch_to(req, u).map(|s| (u.to_owned(), s))) {
                    Some((u, s)) => {
                        picked.push(u);
                        s
                    }
                    None => "pass".into(),
                }
            } else if let Some(moves) = req["active"][i]["moves"].as_array() {
                let user = user?;
                self.trapped = req["active"][i]["trapped"] == true;
                self.moves = moves
                    .iter()
                    .enumerate()
                    .map(|(i, m)| {
                        let id = m["id"].as_str().unwrap_or("").to_owned();
                        let d = party::move_data(&id);
                        Mv {
                            index: i + 1,
                            pp: m["pp"].as_u64().unwrap_or(0),
                            maxpp: m["maxpp"].as_u64().unwrap_or(0),
                            target: m["target"].as_str().unwrap_or("normal").to_owned(),
                            disabled: m["disabled"] == true,
                            kind: d.map_or("normal", |d| effective_move_type(user, &id, &d.kind, &d.category)).to_owned(),
                            category: d.map_or("status".into(), |d| d.category.clone()),
                            power: d.map_or(0.0, |d| d.power as f64),
                            id,
                        }
                    })
                    .collect();
                match self.decide(&available) {
                    Some(Choice::Move(s)) => s,
                    Some(Choice::Switch(u)) => match Self::switch_to(req, &u) {
                        Some(s) => {
                            picked.push(u);
                            s
                        }
                        None => "pass".into(),
                    },
                    None => "pass".into(),
                }
            } else {
                "pass".into()
            };
            out.push(choice);
        }
        Some(out.join(", "))
    }

    fn set_track(&mut self, f: impl FnOnce(&mut Track)) {
        let id = self.me().id.clone();
        f(self.tracks.entry(id).or_default());
    }

    fn decide(&mut self, available: &[V]) -> Option<Choice> {
        let mv = |s: String| Some(Choice::Move(s));
        if let Some(m) = self.moves.iter().find(|m| m.must_be_used()) {
            return mv(self.choose_move(m, None));
        }
        let pc = self.tracks.get(&self.me().id).map_or(0, |t| t.protect_count);
        if pc > 0 {
            let dec = if rand_f() < RANDOM_PROTECT_CHANCE { 2 } else { 1 };
            self.set_track(|t| t.protect_count = (t.protect_count - dec).max(0));
        }
        let usable: Vec<Mv> = self.moves.iter().filter(|m| m.can_be_used() && party::move_data(&m.id).is_some()).cloned().collect();
        if usable.is_empty() {
            return match self.moves.iter().find(|m| m.id == "struggle") {
                Some(s) => mv(format!("move {}", s.index)),
                // The Kotlin throws: Showdown always injects Struggle.
                None => mv("move 1".into()),
            };
        }
        let random = usable[party::rand(usable.len() as u32) as usize].clone();
        if !self.check_skill() {
            return mv(self.choose_move(&random, None));
        }
        if self.check_switch_out_skill() && self.should_switch_out() {
            if let Some(c) = self.consider_switching(&usable, available) {
                return Some(c);
            }
        }
        let me = self.me().clone();
        if me.hp < 0.3 && !self.should_switch_out() {
            return mv(self.most_damaging(&usable));
        }
        if !self.should_switch_out() {
            let remaining = self.allies.iter().filter(|a| a.hp > 0.0).count();
            let opp_remaining = 0; // opponents' benched tracker Pokémon: all of them are past actives or unseen (0 HP)
            let opp_remaining = opp_remaining + self.opp_bench_alive();
            if let Some(m) = usable.iter().find(|m| me.status.as_deref() == Some("slp") && m.id == "sleeptalk") {
                return mv(self.choose_move(m, None));
            }
            if let Some(m) = usable.iter().find(|m| m.id == "fakeout" && self.first_turn(&me.id)) {
                self.set_track(|t| t.first_turn = false);
                let not_ghost = |t: &Tgt| self.tgt_view(*t).is_some_and(|v| !v.types.iter().any(|x| x == "ghost"));
                let target = self.single_targets(&m.target).unwrap_or_default().into_iter().find(|t| !t.ally && not_ghost(t));
                return mv(self.choose_move(m, target));
            }
            if let Some(m) = usable.iter().find(|m| {
                (m.id == "explosion" || m.id == "selfdestruct")
                    && me.hp < SELF_KO_MOVE_MATCHUP_THRESHOLD
                    && self.opps.iter().any(|o| !o.types.iter().any(|t| t == "ghost") && o.hp > 0.5)
            }) {
                return mv(self.choose_move(m, None));
            }
            if let Some(m) = usable.iter().find(|m| me.hp < RECOVERY_MOVE_THRESHOLD && SELF_RECOVERY_MOVES.contains(&m.id.as_str())) {
                return mv(self.choose_move(m, None));
            }
            let side = &self.sides[self.side_index()];
            let opp_side = &self.sides[1 - self.side_index()];
            for m in &usable {
                let id = m.id.as_str();
                if id == "tailwind" && side.tailwind.as_deref() != Some(id) && available.len() > 2 {
                    return mv(self.choose_move(m, None));
                }
                if id == "trickroom" && self.room.as_deref() != Some(id) && available.iter().filter(|s| self.est(s, 5) <= TRICK_ROOM_THRESHOLD).count() >= 2 {
                    return mv(self.choose_move(m, None));
                }
                let screen = side.screens.first().map(String::as_str);
                if id == "auroraveil" && screen != Some(id) && matches!(self.weather.as_deref(), Some("hail" | "snow")) {
                    return mv(self.choose_move(m, None));
                }
                if id == "lightscreen" && screen != Some(id) && self.opps.iter().any(|o| o.base(3) > o.base(1)) && available.len() > 1 {
                    return mv(self.choose_move(m, None));
                }
                if id == "reflect" && screen != Some(id) && self.opps.iter().any(|o| o.base(1) > o.base(3)) && available.len() > 1 {
                    return mv(self.choose_move(m, None));
                }
            }
            for m in &usable {
                if opp_remaining >= 3 && ENTRY_HAZARDS.contains(&m.id.as_str()) && !opp_side.hazards.contains(&m.id) {
                    return mv(self.choose_move(m, None));
                }
                if remaining >= 2 && ANTI_HAZARDS_MOVES.contains(&m.id.as_str()) && !side.hazards.is_empty() {
                    return mv(self.choose_move(m, None));
                }
            }
            if let Some(c) = self.consider_anti_boost(&usable) {
                return mv(c);
            }
            let swaps = ["tailwind", "lightscreen", "reflect"];
            for m in &usable {
                if m.id == "courtchange"
                    && (ENTRY_HAZARDS.iter().any(|h| side.hazards.iter().any(|x| x == h)) || swaps.iter().any(|s| opp_side.hazards.iter().any(|x| x == s)))
                    && !swaps.iter().any(|s| opp_side.hazards.iter().any(|x| x == s))
                    && !ENTRY_HAZARDS.iter().any(|h| opp_side.hazards.iter().any(|x| x == h))
                {
                    return mv(self.choose_move(m, None));
                }
            }
            for m in &usable {
                if m.id == "strengthsap" && me.hp < 0.5 && me.base(1) > 80.0 {
                    return mv(self.choose_move(m, None));
                }
            }
            for m in &usable {
                if m.id == "bellydrum" && ((me.hp > 0.6 && me.held == "cobblemon:sitrus_berry") || me.hp > 0.8) && me.boost("atk") < 1 {
                    return mv(self.choose_move(m, None));
                }
            }
            for m in &usable {
                if let Some((_, w)) = WEATHER_SETUP_MOVES.iter().find(|(id, _)| *id == m.id) {
                    let w = w.to_lowercase();
                    let cur = self.weather.as_deref();
                    if cur != Some(w.as_str()) && !(cur == Some("primordialsea") && w == "raindance") && !(cur == Some("desolateland") && w == "sunnyday") {
                        return mv(self.choose_move(m, None));
                    }
                }
            }
            if me.hp == 1.0 && self.estimate_matchup(None) > 0.0 {
                for m in &usable {
                    let min = boost_from(&m.id).iter().map(|(s, _)| me.boost(s)).min().unwrap_or(0);
                    if SETUP_MOVES.contains(&m.id.as_str()) && min < 6 && (m.id != "curse" || !me.types.iter().any(|t| t == "ghost")) {
                        return mv(format!("move {}", m.index));
                    }
                }
            }
            if let Some(c) = self.consider_inflicting_status(&usable) {
                return mv(c);
            }
            for m in &usable {
                if PROTECT_MOVES.contains(&m.id.as_str()) {
                    let pc = self.tracks.get(&me.id).map_or(0, |t| t.protect_count);
                    if ((opp_side.screens.first().is_some() || opp_side.tailwind.is_some()) && (side.screens.first().is_none() || side.tailwind.is_none()))
                        || (self.opps.iter().any(|o| o.status.is_none()) && pc == 0 && !self.opps.iter().any(|o| o.ability.as_deref() == Some("unseenfist")))
                    {
                        self.set_track(|t| t.protect_count = 3);
                        return mv(self.choose_move(m, None));
                    }
                }
            }
            return mv(self.most_damaging(&usable));
        }
        for m in &usable {
            if m.id == "healingwish" && me.hp < SELF_KO_MOVE_MATCHUP_THRESHOLD {
                return mv(self.choose_move(m, None));
            }
        }
        if self.should_switch_out() {
            if let Some(u) = self.best_switch(available) {
                return Some(Choice::Switch(u));
            }
        }
        self.set_track(|t| t.first_turn = false);
        mv(self.choose_move(&random, None))
    }

    /// Opposing benched Pokémon the tracker last saw standing.
    fn opp_bench_alive(&self) -> usize {
        self.tracks.iter().filter(|(id, t)| t.seen && t.hp > 0.0 && !self.opp_active.contains(id) && !self.allies.iter().any(|a| &&a.id == id)).count()
    }

    fn consider_switching(&self, usable: &[Mv], available: &[V]) -> Option<Choice> {
        let me = self.me();
        for m in usable.iter().filter(|m| PIVOT_MOVES.contains(&m.id.as_str())) {
            let single = self.single_targets(&m.target).map(|v| v.into_iter().filter(|t| !t.ally).collect::<Vec<_>>());
            if m.target == "self" {
                return Some(Choice::Move(self.choose_move(m, Some(Tgt { ally: true, slot: self.slot }))));
            } else if let Some(single) = single {
                let best = single.iter().filter_map(|t| self.tgt_view(*t).map(|v| (*t, self.move_damage_multiplier(&m.kind, v)))).fold(None, |a: Option<(Tgt, f64)>, b| match a {
                    Some(a) if a.1 >= b.1 => Some(a),
                    _ => Some(b),
                });
                if let Some((t, x)) = best.filter(|b| b.1 > 0.0) {
                    let _ = x;
                    return Some(Choice::Move(self.choose_move(m, Some(t))));
                }
            } else if let Some(multi) = self.multi_targets(&m.target) {
                let (allies, opps): (Vec<Tgt>, Vec<Tgt>) = multi.into_iter().partition(|t| t.ally);
                let a: f64 = allies.iter().filter_map(|t| self.tgt_view(*t)).map(|v| self.damage(m, me, v)).sum();
                let o: f64 = opps.iter().filter_map(|t| self.tgt_view(*t)).map(|v| self.damage(m, me, v)).sum();
                if a > o {
                    continue;
                }
                return Some(Choice::Move(self.choose_move(m, None)));
            }
        }
        if let Some(m) = usable.iter().find(|m| m.id == "chillyreception" && self.weather.as_deref() != Some("snow")) {
            return Some(Choice::Move(self.choose_move(m, None)));
        }
        self.best_switch(available).map(Choice::Switch)
    }

    fn positive(v: &V) -> i32 {
        v.boosts.values().filter(|x| **x > 0).sum()
    }

    fn consider_anti_boost(&self, usable: &[Mv]) -> Option<String> {
        let me = self.me();
        for m in usable.iter().filter(|m| ANTI_BOOST_MOVES.contains(&m.id.as_str())) {
            let single = self.single_targets(&m.target).map(|v| v.into_iter().filter(|t| !t.ally).collect::<Vec<_>>());
            let negative: i32 = me.boosts.values().filter(|x| **x < 0).sum();
            if m.target == "self" && negative < 3 {
                return Some(self.choose_move(m, None));
            } else if let Some(single) = single.filter(|s| !s.is_empty()) {
                let best = single.iter().filter_map(|t| self.tgt_view(*t).map(|v| (*t, Self::positive(v)))).max_by_key(|x| x.1);
                if let Some((t, _)) = best.filter(|b| b.1 > 0) {
                    return Some(self.choose_move(m, Some(t)));
                }
            } else if let Some(multi) = self.multi_targets(&m.target) {
                // `!multiTargetList.isNotEmpty()` in the Kotlin: only an empty spread list gets here.
                if !multi.is_empty() {
                    continue;
                }
                return Some(self.choose_move(m, None));
            }
        }
        None
    }

    fn consider_inflicting_status(&self, usable: &[Mv]) -> Option<String> {
        let me = self.me();
        if me.hp > 0.5 {
            for m in usable {
                let Some(status) = status_move(&m.id) else { continue };
                let is_persistent = persistent(status);
                if m.target == "self" {
                    continue;
                }
                let affected = |v: &V| {
                    (if is_persistent { v.status.is_none() } else { v.volatile.as_deref() != Some(status) })
                        && v.hp > 0.3
                        && can_affect_with_status(status, &v.types, v.ability.as_deref())
                        && !self.has_major_status_immunity(v)
                };
                let single = self.single_targets(&m.target).map(|v| v.into_iter().filter(|t| !t.ally).collect::<Vec<_>>());
                if let Some(single) = single.filter(|s| !s.is_empty()) {
                    for t in single {
                        let Some(v) = self.tgt_view(t) else { continue };
                        if self.damage(m, me, v) >= v.hp * STATUS_DAMAGE_CONSIDERATION_THRESHOLD || !affected(v) {
                            continue;
                        }
                        match status {
                            "brn" if v.base(1) > 80.0 => return Some(self.choose_move(m, Some(t))),
                            "par" => {
                                let electric_vs_ground = m.kind == "electric" && v.types.iter().any(|x| x == "ground");
                                if !electric_vs_ground && v.base(5) > me.base(5) {
                                    return Some(self.choose_move(m, Some(t)));
                                }
                            }
                            // "sleeppoweder" is misspelled in the Kotlin, so only Spore passes.
                            "slp" if m.id == "spore" => return Some(self.choose_move(m, Some(t))),
                            "psn" | "tox" | "cursed" | "leech" | "confusion" => return Some(self.choose_move(m, Some(t))),
                            _ => {}
                        }
                    }
                } else if let Some(multi) = self.multi_targets(&m.target).filter(|v| !v.is_empty()) {
                    let (allies, opps): (Vec<Tgt>, Vec<Tgt>) = multi.into_iter().partition(|t| t.ally);
                    let a = allies.iter().filter_map(|t| self.tgt_view(*t)).filter(|v| affected(v)).count();
                    let o = opps.iter().filter_map(|t| self.tgt_view(*t)).filter(|v| affected(v)).count();
                    if a > o {
                        continue;
                    }
                    return Some(self.choose_move(m, None));
                }
            }
        }
        for m in usable {
            if ACCURACY_LOWERING_MOVES.contains(&m.id.as_str()) && me.hp == 1.0 && self.estimate_matchup(None) > 0.0 {
                if m.target == "self" {
                    continue;
                }
                let single = self.single_targets(&m.target).map(|v| v.into_iter().filter(|t| !t.ally).collect::<Vec<_>>());
                if let Some(single) = single.filter(|s| !s.is_empty()) {
                    if let Some(t) = single.into_iter().find(|t| self.tgt_view(*t).is_some_and(|v| v.boost("accuracy") > BOOST_WEIGHT_COEFFICIENT)) {
                        return Some(self.choose_move(m, Some(t)));
                    }
                } else if let Some(multi) = self.multi_targets(&m.target).filter(|v| !v.is_empty()) {
                    let (allies, opps): (Vec<Tgt>, Vec<Tgt>) = multi.into_iter().partition(|t| t.ally);
                    let count = |ts: &[Tgt]| ts.iter().filter_map(|t| self.tgt_view(*t)).filter(|v| v.boost("accuracy") > BOOST_WEIGHT_COEFFICIENT).count();
                    if count(&allies) > count(&opps) {
                        continue;
                    }
                    return Some(self.choose_move(m, None));
                }
            }
        }
        None
    }

    /// findAndUseMostDamagingMove.
    fn most_damaging(&self, usable: &[Mv]) -> String {
        let me = self.me();
        let switching = self.should_switch_out();
        let mut best: Option<(&Mv, Option<Tgt>, f64)> = None;
        for m in usable {
            let (mut t, mut value) = self.damage_target(m);
            if m.id == "fakeout" {
                (t, value) = (None, 0.0);
            }
            if m.id == "synchronoise" && !me.types.iter().any(|x| self.opps.iter().any(|o| o.types.contains(x))) {
                (t, value) = (None, 0.0);
            }
            // "posion" is misspelled in the Kotlin, so only Steel-types are left out.
            if m.id == "soak" && t.and_then(|t| self.tgt_view(t)).is_some_and(|v| !v.types.iter().any(|x| x == "steel" || x == "posion")) {
                value = 200.0;
            }
            if PIVOT_MOVES.contains(&m.id.as_str())
                && self.opps.iter().all(|o| self.move_damage_multiplier(&m.kind, o) != 0.0)
                && !switching
                && !self.opps.iter().any(|o| !self.most_damaging_move(m, me, o))
            {
                (t, value) = (None, 0.0);
            }
            if best.is_none_or(|b| value > b.2) {
                best = Some((m, t, value));
            }
        }
        let (m, t, _) = best.expect("usable moves");
        self.choose_move(m, if m.must_be_used() { None } else { t })
    }
}

enum Choice {
    Move(String),
    /// A party uuid.
    Switch(String),
}

/// The uuid in a request side entry's ident (`p2: <uuid>`).
fn ident_uuid(p: &Value) -> Option<&str> {
    // Cobblemon's getSwitchRequestData uses a display name for ident, unlike
    // battle log lines. The second details field carries the full UUID, even
    // when two party members have the same species and display name.
    p["details"].as_str().and_then(|d| d.split(',').nth(1)).map(str::trim)
        .filter(|id| !id.is_empty())
        .or_else(|| p["ident"].as_str().map(uuid_of))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mon(species: &str, level: u32, moves: &[&str]) -> Pokemon {
        let mut p = Pokemon::new(species, level).unwrap();
        p.moves = moves.iter().map(|m| crate::battle::team::MoveSlot { id: (*m).into(), pp: 10, max_pp: 10 }).collect();
        p
    }

    fn req(p: &[&Pokemon], moves: &[(&str, &str)]) -> Value {
        json!({
            "active": [{ "moves": moves.iter().map(|(id, t)| json!({"id": id, "pp": 10, "maxpp": 10, "target": t, "disabled": false})).collect::<Vec<_>>() }],
            "side": { "pokemon": p.iter().enumerate().map(|(i, m)| json!({"ident": format!("p2: {}", m.uuid), "active": i == 0, "condition": "20/20"})).collect::<Vec<_>>() }
        })
    }

    #[test]
    fn chart_and_tables() {
        assert_eq!(mult("water", "fire"), 2.0);
        assert_eq!(mult("normal", "ghost"), 0.0);
        assert_eq!(mult("electric", "ground"), 0.0);
        assert_eq!(StrongAi::expected_hits("bulletseed"), 2.0);
        assert_eq!(StrongAi::expected_hits("triplekick"), 5.0);
        assert_eq!(effect_id("move: Stealth Rock"), "stealthrock");
        assert!(!can_affect_with_status("brn", &["fire".into()], None));
    }

    #[test]
    fn effective_types_follow_the_active_user() {
        let mut p = mon("sylveon", 40, &["tackle"]);
        for (ability, kind) in [("pixilate", "fairy"), ("aerilate", "flying"), ("refrigerate", "ice"), ("galvanize", "electric")] {
            p.ability = ability.into();
            assert_eq!(effective_move_type(&p, "tackle", "normal", "physical"), kind);
            assert_eq!(effective_move_type(&p, "growl", "normal", "status"), "normal");
        }
        p.ability = "normalize".into();
        assert_eq!(effective_move_type(&p, "watergun", "water", "special"), "normal");
        p.ivs = [0, 0, 0, 0, 0, 1];
        p.hyper_ivs = [Some(31); 6];
        assert_eq!(effective_move_type(&p, "hiddenpower", "normal", "special"), "flying");
        p.ivs = [31; 6];
        assert_eq!(effective_move_type(&p, "hiddenpower", "normal", "special"), "dark");
    }

    #[test]
    fn skill5_picks_super_effective_damage() {
        let foe = mon("charmander", 20, &["scratch"]);
        let me = mon("squirtle", 20, &["tackle", "watergun", "tailwhip"]);
        let mut ai = StrongAi::new(5, "p2");
        ai.observe(&Msg::Switch { ident: format!("p1a: {}", foe.uuid), details: String::new(), hp: None });
        ai.observe(&Msg::Switch { ident: format!("p2a: {}", me.uuid), details: String::new(), hp: None });
        let r = req(&[&me], &[("tackle", "normal"), ("watergun", "normal"), ("tailwhip", "allAdjacentFoes")]);
        assert_eq!(ai.choose(&r, std::slice::from_ref(&me), std::slice::from_ref(&foe)).as_deref(), Some("move 2 +1"));
    }

    #[test]
    fn forced_switch_and_contexts() {
        let foe = mon("charmander", 20, &["scratch"]);
        let fainted = { let mut m = mon("bulbasaur", 20, &["tackle"]); m.hp = 0; m };
        let water = mon("squirtle", 20, &["watergun"]);
        let grass = mon("oddish", 20, &["absorb"]);
        let mut ai = StrongAi::new(5, "p2");
        ai.observe(&Msg::Switch { ident: format!("p1a: {}", foe.uuid), details: String::new(), hp: None });
        ai.observe(&Msg::Other(format!("-boost|p1a: {}|atk|2", foe.uuid)));
        ai.observe(&Msg::Other("-weather|RainDance".into()));
        ai.observe(&Msg::Other("-sidestart|p1: x|move: Stealth Rock".into()));
        assert_eq!(ai.ctx[&foe.uuid].boost["atk"], 2);
        assert_eq!(ai.weather.as_deref(), Some("raindance"));
        assert_eq!(ai.sides[0].hazards, vec!["stealthrock".to_owned()]);
        let mut r = req(&[&fainted, &grass, &water], &[]);
        r["forceSwitch"] = json!([true]);
        r["active"] = Value::Null;
        // Squirtle beats Charmander on typing: it goes in (Showdown's place 3).
        let team = [fainted.clone(), grass.clone(), water.clone()];
        assert_eq!(ai.choose(&r, &team, std::slice::from_ref(&foe)).as_deref(), Some("switch 3"));
    }

    #[test]
    fn request_details_distinguish_identically_named_reserves() {
        let mut lead = mon("pidgey", 10, &["tackle"]);
        lead.hp = 0;
        let reserve = mon("pidgey", 10, &["tackle"]);
        let request = json!({"forceSwitch":[true], "side":{"pokemon":[
            {"ident":"p2: Pidgey","details":format!("Pidgey, {}, L10, F", lead.uuid),"active":true,"condition":"0 fnt"},
            {"ident":"p2: Pidgey","details":format!("Pidgey, {}, L10, M", reserve.uuid),"active":false,"condition":"20/20"}
        ]}});
        let mut ai = StrongAi::new(1, "p2");
        assert_eq!(ai.choose(&request, &[lead, reserve], &[]).as_deref(), Some("switch 2"));
    }

    #[test]
    fn iris_forced_switch_and_showdown_default_complete_real_battles() {
        // A private worker keeps the protocol stream separate from other parallel tests.
        use crate::battle::{self, Cmd, protocol, team};
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let (tx, commands) = channel();
        let (out, rx) = channel();
        let worker = std::thread::Builder::new().stack_size(32 << 20)
            .spawn(move || battle::worker(commands, out)).unwrap();
        for (id, default_switch) in [(1u32, false), (2, true)] {
            let player = [mon("charizard", 100, &["swift"])];
            let mut iris = [mon("pidgey", 10, &["tackle"]), mon("oddish", 10, &["absorb"])];
            let mut ai = StrongAi::new(1, "p2");
            let mut messages = vec![format!(">start {{\"format\":{}}}", battle::FORMAT)];
            for (side, name, party) in [("p1", "Player", &player[..]), ("p2", "Iris", &iris[..])] {
                let mons = party.iter().map(Pokemon::to_battle).collect::<Vec<_>>();
                messages.push(format!(">player {side} {}", json!({"name":name,"team":team::pack_team(&mons)})));
            }
            tx.send(Cmd::Start(id, messages)).unwrap();
            let (mut forced, mut switched, mut won) = (false, false, false);
            for _ in 0..48 {
                let (bid, chunk) = rx.recv_timeout(Duration::from_secs(10)).expect("stalled trainer battle");
                if bid != id { continue; }
                for msg in protocol::parse_chunk(&chunk) {
                    ai.observe(&msg);
                    match msg {
                        Msg::Request { side, json } if json["wait"] != true => {
                            let action = if side == "p2" && json["forceSwitch"][0] == true {
                                iris[0].hp = 0;
                                let action = ai.choose(&json, &iris, &player).unwrap();
                                assert_eq!(action, "switch 2", "{json}");
                                forced = true;
                                if default_switch { "default".into() } else { action }
                            } else { "move 1".to_owned() };
                            tx.send(Cmd::Send(id, vec![format!(">{side} {action}")])).unwrap();
                        }
                        Msg::Switch { ident, .. } if uuid_of(&ident) == iris[1].uuid => switched = true,
                        Msg::Win(name) => { assert_eq!(name, "Player"); won = true; }
                        Msg::Error { text, .. } => panic!("Showdown: {text}"),
                        _ => {}
                    }
                }
                if won { break; }
            }
            assert!(forced && switched && won, "forced={forced} switched={switched} won={won}");
            tx.send(Cmd::End(id)).unwrap();
        }
        drop(tx);
        worker.join().unwrap();
    }

    #[test]
    fn doubles_one_choice_per_slot() {
        let (f1, f2) = (mon("charmander", 20, &["scratch"]), mon("vulpix", 20, &["ember"]));
        let (a, b) = (mon("squirtle", 20, &["watergun"]), mon("psyduck", 20, &["watergun"]));
        let mut ai = StrongAi::new(5, "p2");
        for (pos, m) in [("p1a", &f1), ("p1b", &f2), ("p2a", &a), ("p2b", &b)] {
            ai.observe(&Msg::Switch { ident: format!("{pos}: {}", m.uuid), details: String::new(), hp: None });
        }
        let mut r = req(&[&a, &b], &[]);
        let slot = json!({ "moves": [{"id": "watergun", "pp": 10, "maxpp": 10, "target": "normal", "disabled": false}] });
        r["active"] = json!([slot.clone(), slot]);
        r["side"]["pokemon"][1]["active"] = json!(true);
        let out = ai.choose(&r, &[a.clone(), b.clone()], &[f1.clone(), f2.clone()]).unwrap();
        let picks: Vec<&str> = out.split(", ").collect();
        assert_eq!(picks.len(), 2, "{out}");
        assert!(picks.iter().all(|p| p.starts_with("move 1 +")), "{out}");
        // Triples: adjacency mirrors the foe digit, so slot a reaches p1c (facing it) but not p1a (far side).
        ai.n = 3;
        ai.slot = 0;
        let t = ai.single_targets_raw("normal").unwrap();
        assert!(t.contains(&Tgt { ally: false, slot: 2 }) && !t.contains(&Tgt { ally: false, slot: 0 }));
    }
}
