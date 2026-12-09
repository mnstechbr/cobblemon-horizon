//! Cobblemon's Pokémon-facing items. Held items: the interaction wheel's "held item" button swaps the hand's item
//! with the Pokémon's (PokemonEntity.offerHeldItem), and battles get HeldItemProvider's Showdown id. Medicine and the
//! other PokemonSelectingItems used outside battle: right-click one's sent-out Pokémon, or use the item in the air
//! and pick a party member in PartySelectGUI. The ability capsule and patch work on the sent-out Pokémon only.
//! PokemonAndMoveSelectingItems (ether, max ether, PP up, PP max, leppa and hopo berries) then ask for the move in
//! MoveSelectGUI, in and out of battle (PartyMoveSelectCallbacks / MoveSelectCallbacks).
pub mod brewing;
mod brewing_data;
pub mod client;
pub mod display;
pub mod effects;
pub mod eject_button;
pub(crate) mod hopper;
pub mod stackable;
mod stackable_data;
pub mod tm;
pub mod tm_machine;
pub mod tooltips;
pub mod compost;
mod tms;

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use mod_api::{
    EntityInteractEvent, Flow, Hand, HostSide, IPayloadContext, IPayloadHandler, Identifier, InteractionResult, ItemStack,
    PayloadBytes, PayloadHandleError, PayloadId, PlayerRef, RightClickItemEvent, ServerHost, Text,
};
use serde_json::json;

use crate::battle::team::MoveSlot;
use crate::party::{self, move_data, sendout, Pokemon};

/// S→C `{"entity", "enabled"}`: open the interaction wheel for one's sent-out Pokémon (shift + right-click).
pub const WHEEL: &str = "cobblemon:interact_wheel";
/// S→C `{"mons": [client_view + "enabled"]}`: open PartySelectGUI for the item in hand.
pub const SELECT: &str = "cobblemon:party_select";
/// S→C `{"moves": [client_view move + "enabled"]}`: open MoveSelectGUI for the item in hand (a sent-out Pokémon
/// clicked with a move-selecting item).
pub const MOVES: &str = "cobblemon:move_select";
/// C→S `held <entity>` (the wheel's held item button), `select <slot>` (a PartySelectGUI pick) or
/// `move <slot|-> <move index>` (a MoveSelectGUI pick; `-` for the Pokémon the MOVES payload was about).
pub const ACTION: &str = "cobblemon:item_action";

const SPRAY: &str = "cobblemon:item.medicine.spray.use";
const LIQUID: &str = "cobblemon:item.medicine.liquid.use";
const PILLS: &str = "cobblemon:item.medicine.pills.use";
const HERB: &str = "cobblemon:item.medicine.herb.use";
const FEATHER: &str = "cobblemon:item.medicine.feather.use";
const EAT: &str = "cobblemon:item.berry.eat";
const BOTTLE: &str = "minecraft:glass_bottle";
/// Statuses.getPersistentStatuses as Showdown names them.
const PERSISTENT: &[&str] = &["par", "slp", "frz", "brn", "psn", "tox"];
/// EVs.MAX_STAT_VALUE and MAX_TOTAL_VALUE; Cobblemon config maxPokemonFriendship.
const MAX_EV: u32 = 252;
const MAX_EVS: u32 = 510;
/// Cobblemon config maxPokemonFriendship.
#[allow(non_snake_case)]
fn MAX_FRIENDSHIP() -> u32 {
    crate::config::get().maxPokemonFriendship as u32
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Effect {
    /// HP back: at least 1 is a flat amount, below 1 a share of max HP. `cure` also clears the status (full restore);
    /// `drop` lowers friendship (remedies).
    Heal { hp: f32, cure: bool, drop: u32 },
    /// A fainted Pokémon back at this share of max HP, rounded up.
    Revive { share: f32, drop: u32 },
    /// Clears one of these statuses; empty means any (heal powder).
    Cure { statuses: &'static [&'static str], drop: u32 },
    /// PP back, 0 meaning full: on every move, or on one (picked in MoveSelectGUI).
    Pp { amount: u32, all: bool },
    /// PPUpItem: the picked move's raised PP stages up by this much, at most 3.
    PpUp(u32),
    /// EVs added to stat slot (vitamins, feathers).
    Ev { stat: usize, amount: u32 },
    /// FriendshipRaisingBerryItem: that stat's EVs down 10, friendship up.
    Friendship(usize),
    Mint(&'static str),
    Capsule,
    Patch,
    /// HyperTrainingItem: the stat slot's effective IV moves by this much, staying in 0..=31.
    HyperTrain { stat: usize, amount: i32 },
    /// FreshStartMochiItem: every EV back to 0.
    FreshStart,
    /// RegionalFoodItem: clears the status of a Pokémon that isn't fainted.
    RegionalFood,
}

struct ItemUse {
    effect: Effect,
    sound: Option<&'static str>,
    /// Given back after use (glass bottle, bowl).
    ret: Option<&'static str>,
}

fn u(effect: Effect, sound: Option<&'static str>, ret: Option<&'static str>) -> Option<ItemUse> {
    Some(ItemUse { effect, sound, ret })
}

/// CobblemonItems' PokemonSelectingItems (and ReviveItem, AbilityChangeItem), by item path. Candies belong to the
/// evolution/experience port.
fn item(path: &str) -> Option<ItemUse> {
    use Effect::*;
    let heal = |hp: f32| Heal { hp, cure: false, drop: 0 };
    let cure = |statuses| Cure { statuses, drop: 0 };
    let stat = |s: &str| ["hp", "attack", "defence", "special_attack", "special_defence", "speed"].iter().position(|x| *x == s);
    match path {
        "potion" => u(heal(60.0), Some(SPRAY), Some(BOTTLE)),
        "super_potion" => u(heal(100.0), Some(SPRAY), Some(BOTTLE)),
        "hyper_potion" => u(heal(150.0), Some(SPRAY), Some(BOTTLE)),
        "max_potion" => u(heal(999_999.0), Some(SPRAY), Some(BOTTLE)),
        "full_restore" => u(Heal { hp: 999_999.0, cure: true, drop: 0 }, Some(SPRAY), Some(BOTTLE)),
        "revive" => u(Revive { share: 0.5, drop: 0 }, None, None),
        "max_revive" => u(Revive { share: 1.0, drop: 0 }, None, None),
        "revival_herb" => u(Revive { share: 0.25, drop: 15 }, Some(HERB), None),
        "full_heal" => u(cure(PERSISTENT), Some(SPRAY), Some(BOTTLE)),
        "antidote" => u(cure(&["psn", "tox"]), Some(SPRAY), Some(BOTTLE)),
        "awakening" => u(cure(&["slp"]), Some(SPRAY), Some(BOTTLE)),
        "burn_heal" => u(cure(&["brn"]), Some(SPRAY), Some(BOTTLE)),
        "ice_heal" => u(cure(&["frz"]), Some(SPRAY), Some(BOTTLE)),
        "paralyze_heal" => u(cure(&["par"]), Some(SPRAY), Some(BOTTLE)),
        "heal_powder" => u(Cure { statuses: &[], drop: 5 }, Some(HERB), None),
        "remedy" => u(Heal { hp: 20.0, cure: false, drop: 5 }, Some(HERB), None),
        "fine_remedy" => u(Heal { hp: 60.0, cure: false, drop: 5 }, Some(HERB), None),
        "superb_remedy" => u(Heal { hp: 120.0, cure: false, drop: 5 }, Some(HERB), None),
        "energy_root" => u(Heal { hp: 80.0, cure: false, drop: 10 }, Some(HERB), None),
        "berry_juice" => u(heal(20.0), Some(EAT), Some("minecraft:bowl")),
        "ether" => u(Pp { amount: 10, all: false }, Some(LIQUID), Some(BOTTLE)),
        "max_ether" => u(Pp { amount: 0, all: false }, Some(LIQUID), Some(BOTTLE)),
        "elixir" => u(Pp { amount: 10, all: true }, Some(LIQUID), Some(BOTTLE)),
        "max_elixir" => u(Pp { amount: 0, all: true }, Some(LIQUID), Some(BOTTLE)),
        "pp_up" => u(PpUp(1), Some(PILLS), Some(BOTTLE)),
        "pp_max" => u(PpUp(3), Some(PILLS), Some(BOTTLE)),
        "hp_up" | "protein" | "iron" | "calcium" | "zinc" | "carbos" => {
            let s = ["hp_up", "protein", "iron", "calcium", "zinc", "carbos"].iter().position(|x| *x == path)?;
            u(Ev { stat: s, amount: 10 }, Some(PILLS), Some(BOTTLE))
        }
        "health_feather" | "muscle_feather" | "resist_feather" | "genius_feather" | "clever_feather" | "swift_feather" => {
            let s = ["health", "muscle", "resist", "genius", "clever", "swift"].iter().position(|x| path.starts_with(x))?;
            u(Ev { stat: s, amount: 1 }, Some(FEATHER), None)
        }
        // CobblemonItems.hyperTrainingItem: +1 or -1 to one stat over the whole IV range.
        "health_candy" | "mighty_candy" | "tough_candy" | "smart_candy" | "courage_candy" | "quick_candy" => {
            let s = ["health", "mighty", "tough", "smart", "courage", "quick"].iter().position(|x| path.starts_with(x))?;
            u(HyperTrain { stat: s, amount: 1 }, Some(PILLS), None)
        }
        "sickly_candy" | "weak_candy" | "brittle_candy" | "numb_candy" | "coward_candy" | "slow_candy" => {
            let s = ["sickly", "weak", "brittle", "numb", "coward", "slow"].iter().position(|x| path.starts_with(x))?;
            u(HyperTrain { stat: s, amount: -1 }, Some(PILLS), None)
        }
        // MochiItem: +4 EVs, MOCHI_USE (the feather sound).
        "health_mochi" | "muscle_mochi" | "resist_mochi" | "genius_mochi" | "clever_mochi" | "swift_mochi" => {
            let s = ["health", "muscle", "resist", "genius", "clever", "swift"].iter().position(|x| path.starts_with(x))?;
            u(Ev { stat: s, amount: 4 }, Some(FEATHER), None)
        }
        // Only feedPokemon's eat sound (its own MOCHI_USE is a todo in Cobblemon).
        "fresh_start_mochi" => u(FreshStart, None, None),
        "pewter_crunchies" | "rage_candy_bar" | "lava_cookie" | "old_gateau" | "casteliacone" | "lumiose_galette"
        | "big_malasada" | "smoked_tail_curry" | "jubilife_muffin" | "open_faced_sandwich" => {
            u(RegionalFood, Some("minecraft:entity.generic.eat"), None)
        }
        "ability_capsule" => u(Capsule, None, Some(BOTTLE)),
        "ability_patch" => u(Patch, None, None),
        "cheri_berry" => u(cure(&["par"]), None, None),
        "chesto_berry" => u(cure(&["slp"]), None, None),
        "pecha_berry" => u(cure(&["psn", "tox"]), None, None),
        "rawst_berry" => u(cure(&["brn"]), None, None),
        "aspear_berry" => u(cure(&["frz"]), None, None),
        // Confusion is a volatile, so outside battle the persim berry never applies.
        "persim_berry" => u(cure(&["confusion"]), None, None),
        "eggant_berry" => u(cure(&["attract"]), None, None),
        "lum_berry" => u(cure(PERSISTENT), None, None),
        "oran_berry" => u(heal(10.0), None, None),
        "sitrus_berry" | "figy_berry" | "wiki_berry" | "mago_berry" | "aguav_berry" | "iapapa_berry" => u(heal(0.33), None, None),
        "leppa_berry" | "hopo_berry" => u(Pp { amount: 10, all: false }, None, None),
        "pomeg_berry" => u(Friendship(0), None, None),
        "kelpsy_berry" => u(Friendship(1), None, None),
        "qualot_berry" => u(Friendship(2), None, None),
        "hondew_berry" => u(Friendship(3), None, None),
        "grepa_berry" => u(Friendship(4), None, None),
        "tamato_berry" => u(Friendship(5), None, None),
        _ => {
            let nature = path.strip_suffix("_mint")?;
            // Hardy, docile, bashful and quirky have no mint.
            const MINTS: &[&str] = &[
                "lonely", "brave", "adamant", "naughty", "bold", "relaxed", "impish", "lax", "timid", "hasty", "serious",
                "jolly", "naive", "modest", "mild", "quiet", "rash", "calm", "gentle", "sassy", "careful",
            ];
            let n = MINTS.iter().find(|m| **m == nature)?;
            let _ = stat;
            u(Mint(n), Some(HERB), None)
        }
    }
}

/// feedPokemon's count on use: PortionHealingBerryItem 5; the other berries, mochis and berry juice 1.
fn feed_count(path: &str) -> Option<u32> {
    match path {
        "figy_berry" | "wiki_berry" | "mago_berry" | "aguav_berry" | "iapapa_berry" => Some(5),
        "berry_juice" => Some(1),
        _ if path.ends_with("_berry") || path.ends_with("_mochi") => Some(1),
        _ => None,
    }
}

/// CobblemonItemTags.POKE_FOOD among these items (berries/filling, mochis): PokemonSelectingItem.canUseOnPokemon
/// wants the Pokémon not full.
fn poke_food(path: &str) -> bool {
    path.ends_with("_mochi")
        || ["pomeg_berry", "kelpsy_berry", "qualot_berry", "hondew_berry", "grepa_berry", "tamato_berry", "hopo_berry"].contains(&path)
}

/// canUseOnPokemon with PokemonSelectingItem's POKE_FOOD check.
fn usable(id: &str, e: Effect, p: &Pokemon) -> bool {
    can_use(e, p) && !(path(id).is_some_and(poke_food) && p.is_full())
}

fn path(id: &str) -> Option<&str> {
    id.strip_prefix("cobblemon:")
}

/// EVs.add: the change after clamping to 0..=252 for the stat and 510 in all.
pub(crate) fn add_ev(evs: &mut [u32; 6], stat: usize, amount: i32) -> i32 {
    let total: u32 = evs.iter().sum();
    let room = (MAX_EV.saturating_sub(evs[stat])).min(MAX_EVS.saturating_sub(total)) as i32;
    let change = amount.clamp(-(evs[stat] as i32), room);
    evs[stat] = (evs[stat] as i32 + change) as u32;
    change
}

/// canUseOnPokemon.
fn can_use(e: Effect, p: &Pokemon) -> bool {
    let hurt = p.hp > 0 && p.hp < p.max_hp();
    match e {
        Effect::Heal { .. } => hurt,
        Effect::Revive { .. } => p.hp == 0,
        Effect::Cure { statuses, .. } => p.hp > 0 && !p.status.is_empty() && (statuses.is_empty() || statuses.contains(&p.status.as_str())),
        Effect::Pp { .. } | Effect::PpUp(_) => p.moves.iter().any(|m| can_use_on_move(e, m, p.pp_stages(&m.id))),
        Effect::Ev { stat, .. } => p.evs[stat] < MAX_EV,
        Effect::Friendship(stat) => p.evs[stat] > 0 || p.friendship < MAX_FRIENDSHIP(),
        Effect::Mint(n) => p.effective_nature() != n,
        Effect::Capsule | Effect::Patch => party::ability_change(p, e == Effect::Patch).is_some(),
        Effect::HyperTrain { stat, amount } => hyper_trainable(p, stat, amount),
        Effect::FreshStart => p.evs.iter().any(|e| *e > 0),
        Effect::RegionalFood => !p.status.is_empty() && p.hp > 0,
    }
}

/// HyperTrainingItem.canChangeIV: the effective IV and its change both within 0..=31.
fn hyper_trainable(p: &Pokemon, stat: usize, amount: i32) -> bool {
    let iv = p.iv(stat) as i32;
    (0..=31).contains(&iv) && (0..=31).contains(&(iv + amount))
}

/// PokemonAndMoveSelectingItem.canUseOnMove (elixirs too, for the all-moves check); `stages` is Move.raisedPpStages.
fn can_use_on_move(e: Effect, m: &MoveSlot, stages: u32) -> bool {
    match e {
        Effect::PpUp(_) => stages < 3,
        _ => m.pp < m.max_pp,
    }
}

/// Whether the item asks for a move (PokemonAndMoveSelectingItem).
fn picks_move(e: Effect) -> bool {
    matches!(e, Effect::Pp { all: false, .. } | Effect::PpUp(_))
}

/// AbilityChanger: the capsule moves to another common ability, the patch between hidden and common
/// (party::ability_change, with the species' hidden abilities).

/// applyToPokemon, once `can_use` holds; `mv` is the picked move for move-selecting items. False when nothing changed.
fn apply(e: Effect, p: &mut Pokemon, mv: Option<usize>) -> bool {
    let max = p.max_hp();
    let drop = |p: &mut Pokemon, d: u32| p.friendship = p.friendship.saturating_sub(d);
    match e {
        Effect::Heal { hp, cure, drop: d } => {
            let amount = if hp < 1.0 { (hp * max as f32) as u32 } else { hp as u32 };
            p.hp = (p.hp + amount).min(max);
            if cure {
                p.status.clear();
            }
            drop(p, d);
        }
        Effect::Revive { share, drop: d } => {
            p.hp = ((max as f32 * share).ceil() as u32).clamp(1, max);
            drop(p, d);
        }
        Effect::Cure { drop: d, .. } => {
            p.status.clear();
            drop(p, d);
        }
        Effect::Pp { amount, all } => {
            let picked: Vec<usize> = if all { (0..p.moves.len()).collect() } else { mv.into_iter().collect() };
            let mut changed = false;
            for (_, m) in p.moves.iter_mut().enumerate().filter(|(i, m)| picked.contains(i) && m.pp < m.max_pp) {
                m.pp = if amount == 0 { m.max_pp } else { (m.pp + amount).min(m.max_pp) };
                changed = true;
            }
            return changed;
        }
        Effect::PpUp(amount) => {
            // Move.raiseMaxPP: the current PP keeps its ratio, rounded up.
            let Some(stages) = mv.and_then(|i| p.moves.get(i)).map(|m| p.pp_stages(&m.id)) else { return false };
            let Some(m) = mv.and_then(|i| p.moves.get_mut(i)) else { return false };
            let base = move_data(&m.id).map_or(m.max_pp, |d| d.pp);
            let old = m.max_pp;
            let ratio = m.pp as f32 / old.max(1) as f32;
            let stages = (stages + amount).min(3);
            m.max_pp = base + stages * base / 5;
            m.pp = (ratio * m.max_pp as f32).ceil() as u32;
            let (id, changed) = (m.id.clone(), m.max_pp != old);
            p.set_pp_stages(&id, stages);
            return changed;
        }
        Effect::Ev { stat, amount } => return add_ev(&mut p.evs, stat, amount as i32) != 0,
        Effect::Friendship(stat) => {
            // BerriesMechanic friendshipRaiseAmount: 10 below 100, 5 below 200, else 1; evLowerAmount 10.
            let raise = match p.friendship { 0..100 => 10, 100..200 => 5, _ => 1 };
            let before = p.friendship;
            p.friendship = (p.friendship + raise).min(MAX_FRIENDSHIP());
            crate::ball::earned_friendship(p, before);
            let lowered = add_ev(&mut p.evs, stat, -10) != 0;
            return lowered || p.friendship != before;
        }
        Effect::Mint(n) => p.minted_nature = n.into(),
        Effect::Capsule | Effect::Patch => match party::ability_change(p, e == Effect::Patch) {
            Some(a) => p.set_ability(&a),
            None => return false,
        },
        Effect::HyperTrain { stat, amount } => {
            if !hyper_trainable(p, stat, amount) {
                return false;
            }
            let iv = (p.iv(stat) as i32 + amount) as u32;
            p.hyper_train_iv(stat, iv);
        }
        Effect::FreshStart => {
            // setEV(stat, 0) for each: HP keeps its ratio.
            let ratio = (p.hp as f32 / max.max(1) as f32).clamp(0.0, 1.0);
            p.evs = [0; 6];
            if p.hp > 0 {
                p.hp = ((ratio * p.max_hp() as f32).round() as u32).clamp(1, p.max_hp());
            }
        }
        Effect::RegionalFood => p.status.clear(),
    }
    true
}

/// HeldItemProvider.provideShowdownId: the cobblemon item's path without underscores when Showdown knows it, and
/// the three vanilla stand-ins.
pub fn showdown_id(item: &str) -> String {
    static KNOWN: OnceLock<HashSet<&'static str>> = OnceLock::new();
    let known = KNOWN.get_or_init(|| {
        let js = crate::battle::file("data/items.js").unwrap_or("");
        js.lines()
            .filter_map(|l| l.strip_prefix("  ")?.split_once(": {").map(|(k, _)| k))
            .filter(|k| !k.is_empty() && k.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
            .collect()
    });
    match item {
        "minecraft:bone" => "thickclub".into(),
        "minecraft:snowball" => "snowball".into(),
        "minecraft:gold_block" => "bignugget".into(),
        // CobblemonItems' heldItem(..., remappedName).
        "cobblemon:charcoal_stick" => "charcoal".into(),
        "cobblemon:medicinal_leek" => "leek".into(),
        _ => path(item).map(|p| p.replace('_', "")).filter(|id| known.contains(id.as_str())).unwrap_or_default(),
    }
}

/// BattleRegistry's held items eaten in a wild battle (berries, herbs, gems, snowball) and gone afterwards.
pub fn consumed_in_wild_battle(item: &str) -> bool {
    let p = path(item).unwrap_or("");
    item == "minecraft:snowball"
        || p.ends_with("_berry")
        || p.ends_with("_gem")
        || ["revival_herb", "mirror_herb", "white_herb", "mental_herb", "power_herb"].contains(&p)
}

/// CobblemonHeldItemManager.shouldConsumeItem: the held item is in `#cobblemon:held/consumed_in_<kind>_battle`
/// (`kind` wild, npc or pvp).
pub fn consumed_in_battle(host: &dyn mod_api::Host, item: &str, kind: &str) -> bool {
    crate::cooking::host_fits(host)(item, &format!("#cobblemon:held/consumed_in_{kind}_battle"))
}

/// The Showdown bag-item input Cobblemon sends for this item on `p`, for the battle port's bag (BagItem.getShowdownInput).
/// None for items with no bag use. Ethers and PP berries take the move id as `data`.
pub fn battle_input(item: &str, p: &Pokemon, data: Option<&str>) -> Option<String> {
    let path = path(item)?;
    Some(match item_effect(path)? {
        Effect::Heal { cure: true, .. } => "full_restore".into(),
        // HealingBerryItem (sitrus): a fixed amount, Math.floor(v.pokemon.max_hp * 0.33).
        Effect::Heal { .. } if path == "sitrus_berry" => format!("potion {}", (p.max_hp() as f64 * 0.33).floor() as u32),
        // PortionHealingBerryItem: confuses when the nature dislikes the berry's flavour.
        Effect::Heal { hp, .. } if hp < 1.0 => {
            let confuse = crate::plants::berry::disliked_by(path, crate::plants::berry::nature_disliked(p.effective_nature()));
            format!("potion_by_portion {hp} {confuse}")
        }
        Effect::Heal { hp, .. } => format!("potion {}", (hp as u32).min(999_999)),
        Effect::Revive { share, .. } => format!("revive {share}"),
        Effect::Cure { statuses, .. } if statuses.is_empty() => "cure_status".into(),
        Effect::Cure { statuses, .. } => format!("cure_status {}", statuses.join(" ")),
        Effect::Pp { amount, all } => {
            let n = if amount == 0 { String::new() } else { format!(" {amount}") };
            // EtherItem / PPRestoringBerryItem: `ether <move> [amount]`, the move as Showdown names it.
            if all { format!("elixir{n}") } else { format!("ether {}{n}", data?.replace('_', "")) }
        }
        _ => return None,
    })
    .filter(|_| p.level > 0)
}

/// SimpleBagItemLike items (XStatItem, DireHitItem, GuardSpecItem, MoomooMilk): used in battle by right-clicking
/// one's battling Pokémon. (Showdown input, whether getShowdownInput raises friendship by 1, item given back.)
/// Moomoo Milk is Cobblemon 1.8.4's `clear_boost`, not a heal.
fn simple_bag(path: &str) -> Option<(&'static str, bool, Option<&'static str>)> {
    Some(match path {
        "x_attack" => ("x_stat atk 2", true, None),
        "x_defence" => ("x_stat def 2", true, None),
        "x_special_attack" => ("x_stat spa 2", true, None),
        "x_special_defence" => ("x_stat spd 2", true, None),
        "x_speed" => ("x_stat spe 2", true, None),
        "x_accuracy" => ("x_stat accuracy 2", true, None),
        "dire_hit" => ("dire_hit", true, None),
        "guard_spec" => ("guard_spec", true, None),
        "moomoo_milk" => ("clear_boost", false, Some(BOTTLE)),
        _ => return None,
    })
}

/// The bag item raises the battling Pokémon's friendship by 1 when chosen (the X items, Dire Hit, Guard Spec).
pub fn bag_raises_friendship(item_id: &str) -> bool {
    path(item_id).and_then(simple_bag).is_some_and(|b| b.1)
}

/// PokemonEntity.attemptItemInteraction → BagItemLike.handleInteraction: a SimpleBagItemLike in hand used on one's
/// battling Pokémon `uuid` becomes this turn's choice. None when the stack is not such an item.
fn bag_on_entity(host: &mut dyn ServerHost, player: PlayerRef, uuid: &str, stack: Option<&ItemStack>) -> Option<InteractionResult> {
    let id = item_id(host, stack);
    let (input, _, ret) = path(&id).and_then(simple_bag)?;
    let team = crate::battle::wild::team(player.uuid())?;
    let p = team.iter().find(|p| p.uuid == uuid)?;
    // canUse: target.health > 0.
    let input = (p.hp > 0).then(|| input.to_owned());
    if crate::battle::wild::use_item(host, player.uuid(), uuid, &id, input) {
        crate::advancements::on_interact(host, player.uuid(), &p.species, &id);
        let creative = player.has_infinite_materials(&*host) == Some(true);
        if let Some(stack) = hand_stack(host, player, Hand::Main) {
            consume(host, player, Hand::Main, stack);
        }
        if let Some(r) = ret.filter(|_| !creative) {
            give(host, player, r);
        }
    }
    Some(InteractionResult::Success)
}

fn item_effect(path: &str) -> Option<Effect> {
    item(path).map(|i| i.effect)
}

/// The items this module uses on a Pokémon (for the client's click checks too).
pub fn is_usable(item_id: &str) -> bool {
    path(item_id).and_then(item).is_some()
}

fn entity_only(item_id: &str) -> bool {
    matches!(path(item_id).and_then(item_effect), Some(Effect::Capsule | Effect::Patch))
}

// ---- server flow ----------------------------------------------------------------------------------------------

enum Job {
    /// The wheel's held item (false) or cosmetic item (true) button.
    Held(u128, u32, bool),
    Select(u128, usize),
    /// Player, party slot (None: the pending one), move index.
    Move(u128, Option<usize>, usize),
}

static JOBS: Mutex<Vec<Job>> = Mutex::new(vec![]);
/// Open PartySelectGUIs and MoveSelectGUIs: player → (hand, item id, party slot when the Pokémon is already known).
static PENDING: Mutex<Option<HashMap<u128, (Hand, String, Option<usize>)>>> = Mutex::new(None);

pub struct ActionHandler;

impl IPayloadHandler for ActionHandler {
    fn handle(&self, payload: PayloadBytes, ctx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(player) = ctx.player() else { return Ok(()) };
        let text = String::from_utf8_lossy(&payload.0);
        let job = match text.split_once(' ') {
            Some(("held", e)) => e.parse().ok().map(|e| Job::Held(player.uuid(), e, false)),
            Some(("cosmetic", e)) => e.parse().ok().map(|e| Job::Held(player.uuid(), e, true)),
            Some(("shoulder", e)) => { e.parse().into_iter().for_each(|e| crate::shoulder::request_mount(player.uuid(), e)); None }
            Some(("select", i)) => i.parse().ok().map(|i| Job::Select(player.uuid(), i)),
            Some(("move", rest)) => rest.split_once(' ').and_then(|(slot, mv)| {
                let slot = if slot == "-" { None } else { Some(slot.parse().ok()?) };
                Some(Job::Move(player.uuid(), slot, mv.parse().ok()?))
            }),
            Some(("ride", e)) => { e.parse().into_iter().for_each(|e| crate::riding::request_mount(player.uuid(), e)); None }
            _ => None,
        };
        JOBS.lock().unwrap().extend(job);
        Ok(())
    }
}

fn item_id(host: &dyn ServerHost, stack: Option<&ItemStack>) -> String {
    stack.map(|s| s.item().id(host)).unwrap_or_default()
}

fn hand_stack(host: &dyn ServerHost, player: PlayerRef, hand: Hand) -> Option<ItemStack> {
    host.living(player.entity())?.hand_item(host, hand)
}

/// stack.hoverName for a plain stack of `id`: a BlockItem named after its own block takes the `block.` key
/// (BlockItem.getDescriptionId); items placing a differently named block (seeds) keep `item.`.
pub(crate) fn item_name(host: &dyn ServerHost, id: &str) -> Text {
    let (ns, p) = id.split_once(':').unwrap_or(("minecraft", id));
    let block = Identifier::parse(id).ok().and_then(|i| host.item_key(&i)).and_then(|k| host.item_block(k));
    let kind = if block.is_some_and(|b| b.id(host) == format!("{ns}:{p}")) { "block" } else { "item" };
    Text::translate(format!("{kind}.{ns}.{p}"), vec![])
}

fn tell(host: &mut dyn ServerHost, player: PlayerRef, key: &str, args: Vec<Text>) {
    let _ = player.tell(host, Text::translate(format!("cobblemon.{key}"), args));
}

fn give(host: &mut dyn ServerHost, player: PlayerRef, id: &str) {
    let key = Identifier::parse(id).ok().and_then(|i| host.item_key(&i));
    if let Some(k) = key {
        let _ = player.give_stack(host, ItemStack::of(k));
    }
}

/// stack.consume(1, player): no change for players with infinite materials.
fn consume(host: &mut dyn ServerHost, player: PlayerRef, hand: Hand, stack: ItemStack) {
    if player.has_infinite_materials(&*host) == Some(true) {
        return;
    }
    if let Some(l) = host.living(player.entity()) {
        let _ = l.set_hand_item(host, hand, stack.shrink(1));
    }
}

/// Uses the stack in `hand` on party slot `slot`; `entity` is the Pokémon's entity when it is out and clicked.
/// True when the item was used.
fn use_on(host: &mut dyn ServerHost, player: PlayerRef, hand: Hand, slot: usize, entity: Option<u32>, mv: Option<usize>) -> bool {
    let Some(stack) = hand_stack(host, player, hand) else { return false };
    let id = item_id(host, Some(&stack));
    let Some(it) = path(&id).and_then(item) else { return false };
    let mut team = party::load(host, player.uuid());
    let Some(p) = team.get_mut(slot) else { return false };
    if let Effect::Mint(_) = it.effect {
        if !can_use(it.effect, p) {
            let name = p.name();
            let item = item_name(&*host, &id);
            tell(host, player, "mint.same_nature", vec![name, item]);
            return false;
        }
    }
    if picks_move(it.effect) && !mv.and_then(|i| p.moves.get(i)).is_some_and(|m| can_use_on_move(it.effect, m, p.pp_stages(&m.id))) {
        return false;
    }
    if !usable(&id, it.effect, p) {
        return false;
    }
    // feedPokemon comes first (its pitch reads the fullness before), then the item's own change.
    let mut fed = p.clone();
    if let Some(n) = path(&id).and_then(feed_count) {
        let e = entity.or_else(|| sendout::entity_of(player.uuid(), &fed.uuid));
        party::feed(host, e, &mut fed, n.into());
    }
    if !apply(it.effect, &mut fed, mv) {
        return false;
    }
    *p = fed;
    let (name, ability) = (p.name(), p.ability.clone());
    party::save(host, player.uuid(), &team);
    crate::advancements::on_interact(host, player.uuid(), &team[slot].species, &id);
    consume(host, player, hand, stack);
    if let Some(r) = it.ret {
        // Potions keep their bottle in creative (hasInfiniteMaterials); the capsule's always comes back.
        if it.effect == Effect::Capsule || player.has_infinite_materials(&*host) != Some(true) {
            give(host, player, r);
        }
    }
    if let Some(s) = it.sound {
        match entity.and_then(|e| host.entity(e)) {
            Some(e) => {
                e.play_sound(host, s, 1.0, 1.0);
            }
            // shortcut: Cobblemon plays at the Pokémon's entity only, silent when it is in its ball; picked from
            // PartySelectGUI we don't know the entity, so the player hears it. Upgrade with a uuid→entity lookup.
            None => {
                player.entity().play_sound(host, s, 1.0, 1.0);
            }
        }
    }
    match it.effect {
        Effect::Mint(_) => {
            let item = item_name(&*host, &id);
            let _ = player.action_bar(host, Text::translate("cobblemon.mint.interact", vec![name, item]));
        }
        Effect::Capsule | Effect::Patch => {
            tell(host, player, "ability_changer.changed", vec![name, Text::translate(format!("cobblemon.ability.{ability}"), vec![])]);
        }
        _ => {}
    }
    true
}

/// PokemonEntity.offerItem (offerHeldItem / offerCosmeticItem): swaps the main hand's item with the held or the worn
/// one.
fn offer(host: &mut dyn ServerHost, player: PlayerRef, entity: u32, cosmetic: bool) {
    let Some(uuid) = sendout::owner_of(player.uuid(), entity) else { return };
    let mut team = party::load(host, player.uuid());
    let Some(p) = team.iter_mut().find(|p| p.uuid == uuid) else { return };
    let stack = hand_stack(host, player, Hand::Main);
    let giving = item_id(host, stack.as_ref());
    // (host_fits stays a temporary: an opaque closure kept alive would hold `host` across the tells)
    if cosmetic && !giving.is_empty() && crate::cosmetics::find(&crate::cooking::host_fits(&*host), p, &giving).is_none() {
        return; // the wheel's button was disabled (canGiveCosmetic)
    }
    // Cobblemon's held_item blacklist tag: shulker boxes (and backpack mods).
    if !cosmetic && giving.ends_with("shulker_box") {
        let name = p.name();
        let item = item_name(&*host, &giving);
        return tell(host, player, "held_item.forbidden", vec![item, name]);
    }
    let current = if cosmetic { &p.cosmetic_item } else { &p.held_item };
    if !giving.is_empty() && giving == *current {
        let name = p.name();
        let key = if cosmetic { "cosmetic_item.already_wearing" } else { "held_item.already_holding" };
        let item = item_name(&*host, &giving);
        return tell(host, player, key, vec![name, item]);
    }
    // shortcut: the cosmetic item is kept as its id, so a named stack comes back plain; the held item keeps its
    // components (Pokemon::hold_stack).
    let (returned, returned_stack) = if cosmetic {
        let old = p.cosmetic_item.clone();
        crate::cosmetics::wear(&crate::cooking::host_fits(&*host), p, giving.clone());
        (old, None)
    } else {
        let old = (p.held_item.clone(), p.held_stack(&*host));
        p.hold_stack(&*host, stack.as_ref(), false);
        // HELD_ITEM_POST: StashHandler.giveHeldItem keeps a stashed item instead of holding it.
        if crate::gilded::stash(p, &giving) { p.set_held_item("", false); if let Some(e) = host.entity(entity) { e.play_sound(host, crate::gilded::GIVE_SOUND, 1.0, 1.0); } }
        old
    };
    let name = p.name();
    let republish = p.clone();
    party::save(host, player.uuid(), &team);
    // The entity's look (cosmetic aspects) and shown item follow (PokemonServerDelegate.updateShownItem).
    crate::render::publish(host, entity, &republish, true);
    if let Some(s) = stack {
        if player.is_creative(&*host) != Some(true) {
            if let Some(l) = host.living(player.entity()) {
                let _ = l.set_hand_item(host, Hand::Main, s.shrink(1));
            }
        }
    }
    match returned_stack {
        Some(st) => { let _ = player.give_stack(host, st); }
        None if !returned.is_empty() => give(host, player, &returned),
        None => {}
    }
    let kind = if cosmetic { "cosmetic_item" } else { "held_item" };
    let (old, new) = (item_name(&*host, &returned), item_name(&*host, &giving));
    match (giving.is_empty(), returned.is_empty()) {
        (true, _) => tell(host, player, &format!("{kind}.take"), vec![old, name]),
        (_, true) => tell(host, player, &format!("{kind}.give"), vec![name, new]),
        _ => tell(host, player, &format!("{kind}.replace"), vec![old, name, new]),
    }
    if let Some(e) = host.entity(entity) {
        e.play_sound(host, "minecraft:entity.item.pickup", 0.6, 1.4);
    }
}

pub fn tick(host: &mut dyn ServerHost) {
    effects::tick(host);
    eject_button::tick(host);
    display::tick(host);
    let jobs = std::mem::take(&mut *JOBS.lock().unwrap());
    for job in jobs {
        match job {
            Job::Held(player, entity, cosmetic) => {
                if let Some(p) = host.player(player) {
                    offer(host, p, entity, cosmetic);
                }
            }
            Job::Select(player, slot) => run_pick(host, player, Some(slot), None),
            Job::Move(player, slot, mv) => run_pick(host, player, slot, Some(mv)),
        }
    }
}

/// A PartySelectGUI or MoveSelectGUI pick: the pending item on party (or battle) slot `slot`, and move `mv` once
/// picked. A move-selecting item picked without its move does nothing here (the client went on to MoveSelectGUI).
fn run_pick(host: &mut dyn ServerHost, player: u128, slot: Option<usize>, mv: Option<usize>) {
    if mv.is_none() && crate::riding::boost::pick(host, player, slot) { return; }
    let pending = PENDING.lock().unwrap().get_or_insert_default().remove(&player);
    let (Some((hand, id, known)), Some(p)) = (pending, host.player(player)) else { return };
    let Some(slot) = slot.or(known) else { return };
    // stack.isHeld: the same item is still in that hand.
    if item_id(host, hand_stack(host, p, hand).as_ref()) != id {
        return;
    }
    if path(&id).and_then(item_effect).is_some_and(picks_move) && mv.is_none() {
        return;
    }
    if crate::evolution::is_candy(&id) {
        crate::evolution::use_candy(host, player, hand, slot);
        return;
    }
    match crate::battle::wild::team(player) {
        Some(team) => use_in_battle(host, p, hand, &id, team.get(slot), mv),
        None => {
            use_on(host, p, hand, slot, None, mv);
        }
    }
}

/// The bag item's Showdown input on this battle Pokémon, when it would work (BagItem.canUse); `mv` is the picked
/// move for ethers and PP berries (None asks only whether some move could take it).
fn bag_input(id: &str, p: &Pokemon, mv: Option<usize>) -> Option<String> {
    let e = path(id).and_then(item_effect)?;
    if matches!(e, Effect::PpUp(_)) {
        return None; // PPUpItem has no bag item
    }
    let data = match (picks_move(e), mv) {
        (true, Some(i)) => Some(p.moves.get(i).filter(|m| can_use_on_move(e, m, p.pp_stages(&m.id)))?.id.as_str()),
        (true, None) => Some("-"),
        _ => None,
    };
    // EtherItem / PPRestoringBerryItem.canUse: target.health > 0 too.
    battle_input(id, p, data).filter(|_| (p.hp > 0 || !picks_move(e)) && usable(id, e, p))
}

/// PokemonSelectingItem.applyToBattlePokemon: the stack goes when the battle takes it; the bottle comes back.
fn use_in_battle(host: &mut dyn ServerHost, player: PlayerRef, hand: Hand, id: &str, p: Option<&Pokemon>, mv: Option<usize>) {
    let (Some(p), Some(stack)) = (p, hand_stack(host, player, hand)) else { return };
    if !crate::battle::wild::use_item(host, player.uuid(), &p.uuid, id, bag_input(id, p, mv)) {
        return;
    }
    crate::advancements::on_interact(host, player.uuid(), &p.species, id);
    // applyToBattlePokemon's battlePokemon.originalPokemon.feedPokemon (finish keeps the party's fullness).
    if let Some(n) = path(id).and_then(feed_count) {
        let mut team = party::load(host, player.uuid());
        if let Some(o) = team.iter_mut().find(|o| o.uuid == p.uuid) {
            let e = sendout::entity_of(player.uuid(), &o.uuid);
            party::feed(host, e, o, n.into());
            party::save(host, player.uuid(), &team);
        }
    }
    let creative = player.has_infinite_materials(&*host) == Some(true);
    consume(host, player, hand, stack);
    // shortcut: the bottle comes back at once, not at Showdown's `|bagitem|` line (BagItemInstruction); same result.
    if let Some(r) = path(id).and_then(item).and_then(|i| i.ret).filter(|_| !creative) {
        give(host, player, r);
    }
}

fn send(host: &mut dyn ServerHost, player: PlayerRef, channel: &str, v: serde_json::Value) {
    let _ = player.send_payload(host, &PayloadId(channel.into()), PayloadBytes(v.to_string().into_bytes()));
}

/// MoveSelectDTOs: the client view's moves (battle PP in a battle), each enabled when the item works on it.
fn move_views(p: &Pokemon, e: Effect) -> Vec<serde_json::Value> {
    let view = p.client_view();
    let empty = vec![];
    let views = view["moves"].as_array().unwrap_or(&empty);
    views
        .iter()
        .zip(&p.moves)
        .map(|(v, m)| {
            let mut v = v.clone();
            v["enabled"] = json!(can_use_on_move(e, m, p.pp_stages(&m.id)));
            v
        })
        .collect()
}

/// Hooks::entity_interact: shift + right-click on one's sent-out Pokémon opens the wheel; a medicine item in hand is
/// used on it.
pub fn entity_interact(side: HostSide, ev: &mut EntityInteractEvent<'_>) -> Option<InteractionResult> {
    // Cobblemon's RIGHT_CLICK_ENTITY: a name tag does nothing on CANNOT_HAVE_NAME_TAG entities (either hand).
    let host: &dyn mod_api::Host = match &side { HostSide::Server(h) => &**h, HostSide::Client(h) => &**h };
    if ev.stack.is_some_and(|s| s.item().id(host) == "minecraft:name_tag") && host.entity_type_in_tag(ev.kind, "cobblemon:cannot_have_name_tag") {
        return Some(InteractionResult::Consume);
    }
    if ev.hand != Hand::Main || !ev.kind.starts_with("cobblemon:") {
        return None;
    }
    match side {
        HostSide::Client(host) => {
            let player = host.local_player()?;
            let sneaking = player.is_secondary_use_active(&*host) == Some(true);
            let usable = ev.stack.is_some_and(|s| {
                let id = s.item().id(&*host);
                is_usable(&id) || id == tm::ITEM || (crate::battle::ui::battle_active() && path(&id).and_then(simple_bag).is_some())
            });
            (sneaking || usable).then_some(InteractionResult::Success)
        }
        HostSide::Server(host) => {
            let player = host.players().acting_player()?;
            let entity = u32::try_from(ev.entity).ok()?;
            let uuid = sendout::owner_of(player.uuid(), entity)?;
            if crate::battle::wild::team(player.uuid()).is_some() {
                return bag_on_entity(host, player, &uuid, ev.stack);
            }
            if player.is_secondary_use_active(&*host) == Some(true) {
                // showInteractionWheel: canMountShoulder, canGiveHeld, canGiveCosmetic, canRide.
                let Some(mon) = party::load(host, player.uuid()).into_iter().find(|p| p.uuid == uuid) else { return None };
                let hand = item_id(host, ev.stack);
                let enabled = !(mon.held_item.is_empty() && hand.is_empty());
                let cosmetic = crate::cosmetics::can_give(&crate::cooking::host_fits(&*host), &mon, &hand);
                let shoulder = crate::cosmetics::shoulder_mountable(&mon);
                let ride = crate::riding::can_ride(host, player.uuid(), entity);
                send(host, player, WHEEL, json!({"entity": entity, "enabled": enabled, "ride": ride, "cosmetic": cosmetic, "shoulder": shoulder}));
                return Some(InteractionResult::Success);
            }
            if let Some(r) = ev.stack.and_then(|s| tm::use_on_entity(host, player, entity, s, Hand::Main)) {
                return Some(r);
            }
            let id = item_id(host, ev.stack);
            if !is_usable(&id) {
                return None;
            }
            let team = party::load(host, player.uuid());
            let slot = team.iter().position(|p| p.uuid == uuid)?;
            let effect = path(&id).and_then(item_effect)?;
            if picks_move(effect) {
                // interactWithSpecific: MoveSelectCallbacks.create over the Pokémon's moves.
                let moves = move_views(&team[slot], effect);
                PENDING.lock().unwrap().get_or_insert_default().insert(player.uuid(), (Hand::Main, id, Some(slot)));
                send(host, player, MOVES, json!({ "moves": moves }));
                return Some(InteractionResult::Success);
            }
            use_on(host, player, Hand::Main, slot, Some(entity), None);
            Some(InteractionResult::Success)
        }
    }
}

/// RegionalFoodItem.use: a hungry (or creative) player not crouching eats the food instead.
fn eats_first(host: &dyn mod_api::Host, player: PlayerRef, id: &str) -> bool {
    path(id).and_then(item_effect) == Some(Effect::RegionalFood)
        && (player.needs_food(host) == Some(true) || player.is_creative(host) == Some(true))
        && player.is_secondary_use_active(host) != Some(true)
}

/// Hooks::modify_default_components: components the content files can't give. medicinal_leek is a block item
/// (the crop) that is also food in Cobblemon: nutrition 1, saturationModifier 0.2 (saturation 1 * 0.2 * 2), fast
/// (eaten in 16 ticks).
pub fn modify_default_components(ev: &mut mod_api::ModifyDefaultComponentsEvent<'_>) {
    if ev.item == "cobblemon:medicinal_leek" {
        ev.components.insert("minecraft:food".into(), mod_api::serde_json::json!({ "nutrition": 1, "saturation": 0.4 }));
        ev.components.insert("minecraft:consumable".into(), mod_api::serde_json::json!({ "consume_seconds": 0.8 }));
    }
    if let Some(c) = compost::chance(ev.item) {
        ev.components.insert("minecraft:compostable".into(), compost::component(c));
    }
}

/// Hooks::right_click_item: a medicine item used in the air opens PartySelectGUI with the Pokémon it works on.
pub fn right_click_item(side: HostSide, ev: &mut RightClickItemEvent<'_>) -> Flow {
    let HostSide::Server(host) = side else {
        let HostSide::Client(host) = side else { return Flow::Continue };
        let id = ev.click.stack.item().id(&*host);
        if !(is_usable(&id) || crate::evolution::is_candy(&id)) || entity_only(&id) {
            return Flow::Continue;
        }
        if let Some(p) = host.local_player() {
            if eats_first(&*host, p, &id) {
                return Flow::Continue;
            }
        }
        *ev.cancellation_result = InteractionResult::Success;
        return Flow::Cancel;
    };
    let id = item_id(host, Some(ev.click.stack));
    let candy = crate::evolution::is_candy(&id);
    if !(is_usable(&id) || candy) || entity_only(&id) {
        return Flow::Continue;
    }
    let Some(player) = host.player(ev.click.player) else { return Flow::Continue };
    if eats_first(&*host, player, &id) {
        return Flow::Continue;
    }
    let effect = path(&id).and_then(item_effect);
    // In a battle (createBattleSelect) the picks are the battle's Pokémon, at battle HP.
    let battle = crate::battle::wild::team(player.uuid());
    let bag = matches!(effect, Some(Effect::Heal { .. } | Effect::Revive { .. } | Effect::Cure { .. } | Effect::Pp { .. }));
    // CandyItem has no bag item: in a battle it fails (InteractionResultHolder.fail).
    if battle.is_some() && (!bag || candy) {
        return Flow::Continue;
    }
    let mons: Vec<_> = battle
        .clone()
        .unwrap_or_else(|| party::load(host, player.uuid()))
        .iter()
        .map(|p| {
            let mut v = p.client_view();
            // CandyItem.canUseOnPokemon: isPlayerOwned, so every party member.
            let ok = if battle.is_some() { bag_input(&id, p, None).is_some() } else { candy || effect.is_some_and(|e| usable(&id, e, p)) };
            v["enabled"] = json!(ok);
            if let Some(e) = effect.filter(|e| picks_move(*e)) {
                v["moves"] = json!(move_views(p, e));
            }
            v
        })
        .collect();
    if mons.is_empty() {
        return Flow::Continue;
    }
    let pick_move = effect.is_some_and(picks_move);
    PENDING.lock().unwrap().get_or_insert_default().insert(player.uuid(), (ev.click.hand, id, None));
    send(host, player, SELECT, json!({ "mons": mons, "pickMove": pick_move }));
    *ev.cancellation_result = InteractionResult::Success;
    Flow::Cancel
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_bag_items() {
        assert_eq!(simple_bag("x_special_attack").map(|b| b.0), Some("x_stat spa 2"));
        assert_eq!(simple_bag("moomoo_milk"), Some(("clear_boost", false, Some(BOTTLE))));
        assert!(bag_raises_friendship("cobblemon:dire_hit") && !bag_raises_friendship("cobblemon:potion"));
    }

    fn mon() -> Pokemon {
        Pokemon::new("bulbasaur", 20).unwrap()
    }

    #[test]
    fn showdown_ids_like_held_item_provider() {
        assert_eq!(showdown_id("cobblemon:leftovers"), "leftovers");
        assert_eq!(showdown_id("cobblemon:choice_band"), "choiceband");
        assert_eq!(showdown_id("cobblemon:sitrus_berry"), "sitrusberry");
        assert_eq!(showdown_id("minecraft:bone"), "thickclub");
        assert_eq!((showdown_id("cobblemon:charcoal_stick").as_str(), showdown_id("cobblemon:medicinal_leek").as_str()), ("charcoal", "leek"));
        assert_eq!(showdown_id("cobblemon:potion"), "");
        assert_eq!(showdown_id("minecraft:dirt"), "");
        assert!(consumed_in_wild_battle("cobblemon:oran_berry") && !consumed_in_wild_battle("cobblemon:leftovers"));
    }

    #[test]
    fn evs_clamp() {
        let mut evs = [250, 0, 0, 0, 0, 0];
        assert_eq!(add_ev(&mut evs, 0, 10), 2);
        evs = [252, 252, 0, 0, 0, 0];
        assert_eq!(add_ev(&mut evs, 2, 10), 6);
        assert_eq!(add_ev(&mut evs, 3, -10), 0);
        assert_eq!(add_ev(&mut evs, 2, -10), -6);
    }

    #[test]
    fn medicine() {
        let mut p = mon();
        let potion = item("potion").unwrap().effect;
        assert!(!can_use(potion, &p), "full HP");
        p.hp = 1;
        assert!(can_use(potion, &p) && apply(potion, &mut p, None));
        assert_eq!(p.hp, p.max_hp().min(61));
        let revive = item("revive").unwrap().effect;
        assert!(!can_use(revive, &p));
        p.hp = 0;
        assert!(!can_use(potion, &p) && can_use(revive, &p) && apply(revive, &mut p, None));
        assert_eq!(p.hp, p.max_hp().div_ceil(2));
        p.status = "slp".into();
        assert!(!can_use(item("antidote").unwrap().effect, &p));
        let awakening = item("chesto_berry").unwrap().effect;
        assert!(can_use(awakening, &p) && apply(awakening, &mut p, None) && p.status.is_empty());
        let mint = item("modest_mint").unwrap().effect;
        p.nature = "hardy".into();
        let atk = p.stats()[1];
        assert!(can_use(mint, &p) && apply(mint, &mut p, None) && !can_use(mint, &p));
        assert_eq!((p.effective_nature(), p.stats()[1] < atk), ("modest", true));
        assert!(item("hardy_mint").is_none() && item("serious_mint").is_some());
        let berry = item("pomeg_berry").unwrap().effect;
        p.evs[0] = 4;
        assert!(apply(berry, &mut p, None));
        // friendship starts at Bulbasaur's baseFriendship 50; below 100 a berry adds 10
        assert_eq!((p.evs[0], p.friendship), (0, 60));
        p.moves[0].pp = 0;
        let ether = item("ether").unwrap().effect;
        assert!(can_use(ether, &p) && !apply(ether, &mut p, None) && !apply(ether, &mut p, Some(1)));
        assert!(apply(ether, &mut p, Some(0)));
        assert_eq!(p.moves[0].pp, 10.min(p.moves[0].max_pp));
        assert_eq!(battle_input("cobblemon:max_ether", &p, Some("swords_dance")).as_deref(), Some("ether swordsdance"));
        assert_eq!(battle_input("cobblemon:ether", &p, Some("tackle")).as_deref(), Some("ether tackle 10"));
        assert_eq!(battle_input("cobblemon:ether", &p, None), None);
        // PP Up: +20% of base per stage, three at most, PP keeping its ratio (rounded up).
        let up = item("pp_up").unwrap().effect;
        let base = move_data(&p.moves[0].id).unwrap().pp;
        p.moves[0].pp = p.moves[0].max_pp;
        assert!(can_use(up, &p) && apply(up, &mut p, Some(0)));
        assert_eq!((p.moves[0].max_pp, p.moves[0].pp), (base + base / 5, base + base / 5));
        assert!(apply(item("pp_max").unwrap().effect, &mut p, Some(0)));
        assert_eq!(p.moves[0].max_pp, base + 3 * base / 5);
        assert!(!can_use_on_move(up, &p.moves[0], p.pp_stages(&p.moves[0].id)) && !apply(up, &mut p, Some(0)));
        assert_eq!(battle_input("cobblemon:full_heal", &p, None).as_deref(), Some("cure_status par slp frz brn psn tox"));
        assert_eq!(battle_input("cobblemon:potion", &p, None).as_deref(), Some("potion 60"));
        let sitrus = format!("potion {}", (p.max_hp() as f64 * 0.33).floor() as u32);
        assert_eq!(battle_input("cobblemon:sitrus_berry", &p, None), Some(sitrus));
        assert_eq!(feed_count("sitrus_berry"), Some(1));
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("items::JOBS", JOBS.lock().map_or(0, |g| g.len())));
    out.push(("items::PENDING", PENDING.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
}
