//! The rest of PlayerMoLangFunctions (ServerPlayer.asMoLangValue): the player's stores (PartyMoLangFunctions,
//! PCMoLangFunctions and PokemonStoreMoLangFunctions), the Pokédex (PokedexMoLangFunctions, SpeciesDexRecord and
//! FormDexRecord structs) and the player getters and actions npc/mod.rs does not answer itself.
use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::{GameMode, Hand, Identifier, ItemStack, PermissionLevel, ServerHost, SoundSource, StatType};
use serde_json::{json, Map, Value};

use super::molang::{new_struct, Obj, Struct, Val, ZERO};
use super::pokemon_fns::indexed;
use crate::party::{self, sendout, Pokemon};
use crate::properties::Properties;

const ONE: Val = Val::Num(1.0);

/// The PokemonStoreMoLangFunctions that only read the store; `mon` is a member's struct.
pub fn read(mons: &[&Pokemon], name: &str, args: &[Val], mon: &dyn Fn(&Pokemon) -> Val) -> Option<Val> {
    let s0 = args.first().map(Val::string).unwrap_or_default();
    let levels = || mons.iter().map(|p| p.level as f64);
    let props = || Properties::parse(&s0);
    Some(match name {
        "find_by_properties" => mons.iter().find(|p| props().matches(p)).map_or(ZERO, |p| mon(p)),
        "find_all_by_properties" => indexed(mons.iter().filter(|p| props().matches(p)).map(|p| mon(p))),
        "find_by_id" => mons.iter().find(|p| p.uuid == s0).map_or(ZERO, |p| mon(p)),
        "pokemon" => Val::Arr(mons.iter().map(|p| mon(p)).collect()),
        "count" => Val::Num(mons.len() as f64),
        "count_by_properties" => Val::Num(mons.iter().filter(|p| props().matches(p)).count() as f64),
        "average_level" => Val::Num(if mons.is_empty() { 0.0 } else { levels().sum::<f64>() / mons.len() as f64 }),
        "highest_level" => Val::Num(levels().fold(0.0, f64::max)),
        "lowest_level" => Val::Num(if mons.is_empty() { 0.0 } else { levels().fold(f64::MAX, f64::min) }),
        "healing_remainder_percent" => Val::Num(mons.iter().map(|p| 1.0 - p.hp as f32 / p.max_hp().max(1) as f32).sum::<f32>() as f64),
        "has_usable_pokemon" => Val::bool(mons.iter().any(|p| p.hp > 0)),
        _ => return None,
    })
}

fn stored(player: u128) -> impl Fn(&Pokemon) -> Val {
    move |p| Val::Obj(Obj::Stored(player, p.uuid.clone()))
}

fn pc_mons(host: &dyn ServerHost, player: u128) -> Vec<Pokemon> {
    crate::pc::with(host, player, |pc| (pc.boxes.iter().flat_map(|b| b.slots.iter().flatten().cloned()).collect(), false))
}

/// A Pokémon argument as it is now: a party or PC member, an entity's or one of the party a script builds.
fn peek(host: &mut dyn ServerHost, v: Option<&Val>) -> Option<Pokemon> {
    match v? {
        Val::Obj(Obj::Stored(player, uuid)) => {
            let find = |m: &Pokemon| m.uuid == *uuid;
            party::load(host, *player).into_iter().find(find).or_else(|| pc_mons(&*host, *player).into_iter().find(find))
        }
        Val::Obj(Obj::Pokemon(e)) => party::entity_pokemon(host, *e),
        Val::Obj(Obj::PartyMon(uuid)) => super::BUILDING.lock().unwrap().iter().find(|m| m.uuid == *uuid).cloned(),
        _ => None,
    }
}

/// A Pokémon argument to put in a store: a player's Pokémon leaves its party or PC first (a Pokémon is in one store),
/// others are copied.
fn take(host: &mut dyn ServerHost, v: Option<&Val>) -> Option<Pokemon> {
    let owned = match v? {
        Val::Obj(Obj::Stored(player, uuid)) => Some((*player, uuid.clone())),
        Val::Obj(Obj::Pokemon(e)) => sendout::owner_by_entity(*e),
        _ => None,
    };
    match owned {
        Some((player, uuid)) => remove(host, player, &uuid, true),
        None => peek(host, v),
    }
}

/// PokemonStore.remove on the player's party (recalled first), or on the PC too when `pc`.
fn remove(host: &mut dyn ServerHost, player: u128, uuid: &str, pc: bool) -> Option<Pokemon> {
    let mut team = party::load(host, player);
    if let Some(i) = team.iter().position(|m| m.uuid == uuid) {
        sendout::recall(host, player, uuid);
        let p = team.remove(i);
        party::save(host, player, &team);
        return Some(p);
    }
    if !pc {
        return None;
    }
    pc_remove(host, player, uuid)
}

fn pc_remove(host: &mut dyn ServerHost, player: u128, uuid: &str) -> Option<Pokemon> {
    let p = crate::pc::with(&*host, player, |pc| {
        let p = pc.boxes.iter_mut().flat_map(|b| b.slots.iter_mut()).find(|s| s.as_ref().is_some_and(|m| m.uuid == uuid)).and_then(Option::take);
        let changed = p.is_some();
        (p, changed)
    })?;
    crate::pc::sync(host, player, None);
    Some(p)
}

fn create(s: &str) -> Option<Pokemon> {
    Properties::parse(s).create()
}

/// q.player.party: PartyMoLangFunctions and PokemonStoreMoLangFunctions on the PlayerPartyStore.
pub fn party_call(host: &mut dyn ServerHost, player: u128, name: &str, args: &[Val]) -> Val {
    let s0 = args.first().map(Val::string).unwrap_or_default();
    let i = args.first().map_or(0.0, Val::num) as usize;
    match name {
        "uuid" => Val::Str(super::fmt_uuid(player)),
        // PlayerPartyStore.add: the original trainer set, overflowing to the PC.
        "add" => take(host, args.first()).map_or(ZERO, |p| Val::bool(crate::pc::give(host, player, p))),
        "add_by_properties" => create(&s0).map_or(ZERO, |p| Val::bool(crate::pc::give(host, player, p))),
        "remove_by_id" => remove(host, player, &s0, false).map_or(ZERO, |_| ONE),
        // PartyStore.get/set index the gappy slots: an empty slot reads as 0.
        "get_pokemon" => party::load_slots(host, player).get(i).and_then(Option::as_ref).map_or(ZERO, stored(player)),
        "set_pokemon" => {
            let Some(p) = take(host, args.get(1)) else { return ZERO };
            let mut slots = party::load_slots(host, player);
            let Some(slot) = slots.get_mut(i) else { return ZERO };
            // PokemonStore.set: the one there is removed.
            if let Some(old) = slot.replace(p) {
                sendout::recall(host, player, &old.uuid);
            }
            party::save_slots(host, player, &slots);
            ONE
        }
        "heal" => {
            let mut team = party::load(host, player);
            team.iter_mut().for_each(Pokemon::heal);
            party::save(host, player, &team);
            ONE
        }
        _ => {
            let team = party::load(host, player);
            read(&team.iter().collect::<Vec<_>>(), name, args, &stored(player)).unwrap_or(ZERO)
        }
    }
}

/// q.player.pc: PCMoLangFunctions and PokemonStoreMoLangFunctions on the PCStore.
pub fn pc_call(host: &mut dyn ServerHost, player: u128, name: &str, args: &[Val]) -> Val {
    let s0 = args.first().map(Val::string).unwrap_or_default();
    let n = |i: usize| args.get(i).map_or(0.0, Val::num) as usize;
    let edit = |host: &mut dyn ServerHost, f: &mut dyn FnMut(&mut crate::pc::Pc) -> bool| {
        let ok = crate::pc::with(&*host, player, |pc| {
            let ok = f(pc);
            (ok, ok)
        });
        if ok {
            crate::pc::sync(host, player, None);
        }
        ok
    };
    match name {
        "uuid" => Val::Str(super::fmt_uuid(player)),
        "add" | "add_by_properties" => {
            let p = if name == "add" { take(host, args.first()) } else { create(&s0) };
            let Some(mut p) = p else { return ZERO };
            if name == "add_by_properties" {
                p.claim(&*host, player);
            }
            Val::bool(edit(host, &mut |pc| pc.add(p.clone())))
        }
        "remove_by_id" => pc_remove(host, player, &s0).map_or(ZERO, |_| ONE),
        "get_pokemon" => {
            let p = crate::pc::with(&*host, player, |pc| (pc.boxes.get(n(0)).and_then(|b| b.slots.get(n(1)).cloned().flatten()), false));
            p.as_ref().map_or(ZERO, stored(player))
        }
        "set_pokemon" => {
            let Some(p) = take(host, args.get(2)) else { return ZERO };
            let (b, s) = (n(0), n(1));
            edit(host, &mut |pc| match pc.boxes.get_mut(b).and_then(|bx| bx.slots.get_mut(s)) {
                Some(slot) => {
                    *slot = Some(p.clone());
                    true
                }
                None => false,
            });
            ONE
        }
        "resize" => {
            let lock = args.get(1).is_some_and(Val::truthy);
            edit(host, &mut |pc| {
                pc.resize(n(0), lock);
                true
            });
            ONE
        }
        "get_box_count" => Val::Num(crate::pc::with(&*host, player, |pc| (pc.boxes.len(), false)) as f64),
        "has_unlocked_wallpaper" => Val::bool(crate::pc::has_unlocked_wallpaper(&*host, player, &s0)),
        "get_unlocked_wallpapers" => indexed(crate::pc::with(&*host, player, |pc| (pc.unlocked_wallpapers.clone(), false)).into_iter().map(Val::Str)),
        // ZERO for an id that is not an unlockable wallpaper; unlocking plays the sound unless told not to.
        "unlock_wallpaper" => {
            Val::bool(crate::pc::unlock_wallpaper(host, player, &super::res(&s0), args.get(1).is_none_or(Val::truthy)))
        }
        "heal" => {
            edit(host, &mut |pc| {
                pc.boxes.iter_mut().flat_map(|b| b.slots.iter_mut().flatten()).for_each(Pokemon::heal);
                true
            });
            ONE
        }
        _ => {
            let mons = pc_mons(&*host, player);
            read(&mons.iter().collect::<Vec<_>>(), name, args, &stored(player)).unwrap_or(ZERO)
        }
    }
}

// ---- the Pokédex ----

const KNOWLEDGE: [&str; 3] = ["UNREGISTERED", "SEEN", "OWNED"];

/// FormDexRecord.data: a VariableStruct each record keeps while the server runs (never saved).
static FORM_DATA: Mutex<Option<HashMap<(u128, String, String), Struct>>> = Mutex::new(None);

fn species_key(s: &str) -> String {
    super::res(s)
}

fn form_rec<'a>(records: &'a Map<String, Value>, species: &str, form: &str) -> Option<&'a Value> {
    records.get(species)?.get("formRecords")?.get(form.to_lowercase())
}

/// q.player.pokedex: PokedexMoLangFunctions on the player's PokedexManager.
pub fn pokedex_call(host: &mut dyn ServerHost, player: u128, name: &str, args: &[Val]) -> Val {
    let s = |i: usize| args.get(i).map(Val::string);
    let s0 = s(0).unwrap_or_default();
    let records = crate::pokedex::records_of(host, player);
    let value = |dex: Option<&str>, i: usize| crate::pokedex::values(&records, dex).map_or(ZERO, |v| Val::Num(v[i]));
    match name {
        "get_species_record" => {
            let key = species_key(&s0);
            if records.contains_key(&key) { Val::Obj(Obj::DexSpecies(player, key)) } else { Val::Struct(new_struct()) }
        }
        "has_seen" | "has_caught" => {
            let key = species_key(&s0);
            let k = match s(1) {
                Some(form) => form_rec(&records, &key, &form).map_or(0, |r| crate::pokedex::rank(&r["knowledge"])),
                None => crate::pokedex::species_knowledge(&records, key.strip_prefix("cobblemon:").unwrap_or(&key)),
            };
            Val::bool(if name == "has_seen" { k >= 1 } else { k == 2 })
        }
        "seen_count" => value(None, 0),
        "caught_count" => value(None, 1),
        "seen_percent" => value(None, 2),
        "caught_percent" => value(None, 3),
        "dex_seen_count" => value(Some(&species_key(&s0)), 0),
        "dex_caught_count" => value(Some(&species_key(&s0)), 1),
        "dex_seen_percent" => value(Some(&species_key(&s0)), 2),
        "dex_caught_percent" => value(Some(&species_key(&s0)), 3),
        "player_id" => Val::Str(super::fmt_uuid(player)),
        "see" | "catch" => {
            let Some(p) = peek(host, args.first()) else { return ZERO };
            if name == "see" { crate::pokedex::encounter(host, player, &p) } else { crate::pokedex::obtain(host, player, &[&p]) }
            ONE
        }
        _ => ZERO,
    }
}

/// SpeciesDexRecord.struct of the player's record of `species` (a full id).
pub fn species_record_call(host: &mut dyn ServerHost, player: u128, species: &str, name: &str, args: &[Val]) -> Val {
    let s0 = args.first().map(Val::string).unwrap_or_default();
    let records = crate::pokedex::records_of(host, player);
    let Some(rec) = records.get(species) else { return ZERO };
    let forms = || rec["formRecords"].as_object().into_iter().flat_map(|f| f.values());
    let form = |f: &str| Val::Obj(Obj::DexForm(player, species.to_string(), f.to_lowercase()));
    match name {
        "get_form_record" => if form_rec(&records, species, &s0).is_some() { form(&s0) } else { Val::Struct(new_struct()) },
        "get_or_create_form_record" => {
            crate::pokedex::edit(host, player, |r| {
                let Some(f) = r.get_mut(species).and_then(|s| s["formRecords"].as_object_mut()) else { return false };
                let new = !f.contains_key(&s0.to_lowercase());
                f.entry(s0.to_lowercase()).or_insert_with(|| json!({ "highest_level": -1, "knowledge": "UNREGISTERED" }));
                new
            });
            form(&s0)
        }
        "add_aspect" => {
            let mut added = false;
            crate::pokedex::edit(host, player, |r| {
                let Some(s) = r.get_mut(species) else { return false };
                if !s["aspects"].is_array() {
                    s["aspects"] = json!([]);
                }
                let list = s["aspects"].as_array_mut().unwrap();
                added = !list.iter().any(|a| a == s0.as_str());
                if added {
                    list.push(json!(s0));
                }
                added
            });
            Val::bool(added)
        }
        "has_knowledge" => Val::bool(forms().any(|f| KNOWLEDGE[crate::pokedex::rank(&f["knowledge"]) as usize].eq_ignore_ascii_case(&s0))),
        // Cobblemon compares with "CAUGHT", a name PokedexEntryProgress no longer has: never true.
        "is_caught" => Val::bool(forms().any(|f| KNOWLEDGE[crate::pokedex::rank(&f["knowledge"]) as usize] == "CAUGHT")),
        "highest_level" => Val::Num(rec["highestLevel"].as_i64().unwrap_or(-1) as f64),
        "set_highest_level" => {
            let level = args.first().map_or(0.0, Val::num) as i64;
            crate::pokedex::edit(host, player, |r| r.get_mut(species).map(|s| s["highestLevel"] = json!(level)).is_some());
            ONE
        }
        _ => ZERO,
    }
}

/// FormDexRecord.struct of one form record.
pub fn form_record_call(host: &mut dyn ServerHost, player: u128, species: &str, form: &str, name: &str, args: &[Val]) -> Val {
    let records = crate::pokedex::records_of(host, player);
    let Some(rec) = form_rec(&records, species, form) else { return ZERO };
    match name {
        "data" => {
            let mut g = FORM_DATA.lock().unwrap();
            Val::Struct(g.get_or_insert_default().entry((player, species.into(), form.into())).or_insert_with(new_struct).clone())
        }
        "knowledge" => Val::Str(KNOWLEDGE[crate::pokedex::rank(&rec["knowledge"]) as usize].into()),
        "has_seen_gender" => {
            let g = args.first().map(Val::string).unwrap_or_default().to_uppercase();
            Val::bool(rec["genders"].as_array().is_some_and(|a| a.iter().any(|x| *x == g.as_str())))
        }
        "highest_level" => Val::Num(rec["highest_level"].as_i64().unwrap_or(-1) as f64),
        "set_highest_level" => {
            let level = args.first().map_or(0.0, Val::num) as i64;
            crate::pokedex::edit(host, player, |r| {
                let Some(f) = r.get_mut(species).and_then(|s| s["formRecords"].get_mut(form)) else { return false };
                let old = f["highest_level"].as_i64().unwrap_or(-1);
                f["highest_level"] = json!(old.max(level));
                level > old
            });
            ONE
        }
        _ => ZERO,
    }
}

// ---- the player ----

/// An item argument: the stack an item struct holds (count and components kept), or a one-item stack of an id.
fn stack_of(host: &mut dyn ServerHost, v: Option<&Val>) -> Option<ItemStack> {
    match v? {
        Val::Obj(Obj::Item(r)) => super::item_fns::stack(host, r),
        Val::Str(s) => Identifier::parse(s).ok().and_then(|id| host.item_key(&id)).map(ItemStack::of),
        _ => None,
    }
}

/// Inventory.containerSize: 36 main slots, 4 armor, the off hand.
const INVENTORY: u32 = 41;

/// The PlayerMoLangFunctions npc/mod.rs does not answer, then the entity and living entity functions.
pub fn player_call(host: &mut dyn ServerHost, player: u128, name: &str, args: &[Val]) -> Val {
    let Some(pr) = host.player(player) else { return ZERO };
    let living = host.living(pr.entity());
    let s = |i: usize| args.get(i).map(Val::string).unwrap_or_default();
    let x = |i: usize| args.get(i).map(Val::num);
    let flag = |i: usize, d: bool| args.get(i).map_or(d, Val::truthy);
    let slots = || pr.inventory_slots(&*host).unwrap_or_default();
    let free_slot = |slots: &[(u32, ItemStack)]| (0..36).find(|i| !slots.iter().any(|(s, _)| s == i));
    let mode = pr.game_mode(&*host);
    match name {
        "off_held_item" => super::item_fns::slot(player, 40),
        "inventory" => {
            indexed((0..INVENTORY).map(|i| super::item_fns::slot(player, i)))
        }
        "has_inventory_space" => Val::bool(free_slot(&slots()).is_some()),
        "set_inventory_slot" => {
            let slot = x(0).unwrap_or(-1.0) as i64;
            if !(0..INVENTORY as i64).contains(&slot) {
                return ZERO;
            }
            let Some(stack) = stack_of(host, args.get(1)) else { return ZERO };
            Val::bool(pr.set_inventory_slot(host, slot as u32, Some(stack)).is_ok())
        }
        "give_item" => {
            let free = free_slot(&slots());
            let Some(stack) = stack_of(host, args.first()) else { return ZERO };
            match free {
                Some(i) => Val::bool(pr.set_inventory_slot(host, i, Some(stack)).is_ok()),
                None if flag(1, false) => {
                    let _ = pr.drop_stack(host, stack, false);
                    ONE
                }
                None => ZERO,
            }
        }
        "swing_hand" => {
            if let Some(l) = living {
                let hand = l.used_item_hand(&*host).unwrap_or(Hand::Main);
                l.swing(host, hand, false);
            }
            ZERO
        }
        "food_level" => Val::Num(pr.food(&*host).map_or(0.0, |f| f.level as f64)),
        "saturation_level" => Val::Num(pr.food(&*host).map_or(0.0, |f| f.saturation as f64)),
        "teleport" => {
            // shortcut: engine-blocked: LivingRef::random_teleport always broadcasts the teleport particles; upgrade when it takes broadcastTeleport.
            let at = [x(0).unwrap_or(0.0), x(1).unwrap_or(0.0), x(2).unwrap_or(0.0)];
            Val::bool(living.is_some_and(|l| l.random_teleport(host, at, None)))
        }
        "heal" => {
            if let Some(l) = living {
                let amount = x(0).map(|v| v as f32).or_else(|| l.max_health(&*host)).unwrap_or(20.0);
                l.heal(host, amount);
            }
            ZERO
        }
        "riding_pokemon" => match crate::riding::ridden_by(player) {
            Some(v) if party::entity_pokemon(host, v).is_some() => Val::Obj(Obj::Pokemon(v)),
            _ => ZERO,
        },
        "seen_credits" => {
            let r = host.commands().run_command_with_output(&format!("data get entity {} seenCredits", super::fmt_uuid(player)));
            Val::bool(r.feedback.iter().any(|l| l.trim_end().ends_with("1b")))
        }
        "is_in_dialogue" => Val::bool(super::dialogue::player_in_dialogue(player)),
        "is_spectator" => Val::bool(mode == Some(GameMode::Spectator)),
        "is_creative" => Val::bool(mode == Some(GameMode::Creative)),
        "is_survival" => Val::bool(matches!(mode, Some(GameMode::Survival | GameMode::Adventure))),
        "is_adventure" => Val::bool(mode == Some(GameMode::Adventure)),
        // performPrefixedCommand with the player's own source and permission level.
        "run_command" => {
            let level = match pr.permission_level(&*host).unwrap_or(0) {
                0 => PermissionLevel::All,
                1 => PermissionLevel::Moderators,
                2 => PermissionLevel::Gamemasters,
                3 => PermissionLevel::Admins,
                _ => PermissionLevel::Owners,
            };
            pr.entity().run_command_with_output(host, &s(0), level);
            ZERO
        }
        "play_sound_on_server" => {
            let source = match s(1).to_uppercase().as_str() {
                "MUSIC" => SoundSource::Music,
                "RECORDS" => SoundSource::Records,
                "WEATHER" => SoundSource::Weather,
                "BLOCKS" => SoundSource::Blocks,
                "HOSTILE" => SoundSource::Hostile,
                "NEUTRAL" => SoundSource::Neutral,
                "PLAYERS" => SoundSource::Players,
                "AMBIENT" => SoundSource::Ambient,
                "VOICE" => SoundSource::Voice,
                "UI" => SoundSource::Ui,
                _ => SoundSource::Master,
            };
            let _ = pr.play_sound(host, &s(0), source, x(2).unwrap_or(1.0) as f32, x(3).unwrap_or(1.0) as f32);
            ZERO
        }
        // VanillaPermissionValidator: the player's op level against the required one (4 by default).
        "has_permission" => Val::bool(pr.permission_level(&*host).unwrap_or(0) as f64 >= x(1).unwrap_or(4.0)),
        "get_npc_variable" => {
            let data = super::player_data(host, player);
            let id = npc_id(host, args.first());
            let d = data.lock().unwrap();
            match d.get(&id) {
                Some(Val::Struct(npc)) => npc.lock().unwrap().get(&s(1)).cloned().unwrap_or(ZERO),
                _ => ZERO,
            }
        }
        "set_npc_variable" => {
            let data = super::player_data(host, player);
            let id = npc_id(host, args.first());
            {
                let mut d = data.lock().unwrap();
                let npc = match d.get(&id) {
                    Some(Val::Struct(npc)) => npc.clone(),
                    _ => {
                        let npc = new_struct();
                        d.insert(id, Val::Struct(npc.clone()));
                        npc
                    }
                };
                npc.lock().unwrap().insert(s(1), args.get(2).cloned().unwrap_or(ZERO));
            }
            if flag(3, true) {
                super::save_player_data(host, player);
            }
            ZERO
        }
        "pokedex" => Val::Obj(Obj::Pokedex(player)),
        "party" => Val::Obj(Obj::PlayerParty(player)),
        "pc" => Val::Obj(Obj::Pc(player)),
        "has_advancement" => {
            let cmd = format!("execute as {} if entity @s[advancements={{{}=true}}]", super::fmt_uuid(player), s(0));
            Val::bool(host.commands().run_command_with_output(&cmd).success)
        }
        "has_tm_move_unlocked" | "unlock_tm_move" | "lock_tm_move" => {
            let Some(tm) = crate::items::tm::by_move(&s(0).to_lowercase()) else { return ZERO };
            let id = vec![format!("cobblemon:{}", tm.id)];
            match name {
                "unlock_tm_move" => {
                    crate::items::tm::learn(host, player, &id);
                }
                "lock_tm_move" => {
                    crate::items::tm::set_learned(host, player, &id, false);
                }
                _ => {}
            }
            let learned = crate::items::tm::learned(host, player).contains(&id[0]);
            Val::bool(if name == "lock_tm_move" { !learned } else { learned })
        }
        "start_battle" => start_battle(host, player, args),
        "get_custom_stat" => pr.stat(&*host, StatType::Custom, &s(0)).map_or(ZERO, |v| Val::Num(v as f64)),
        "get_starter_uuid" => crate::starter::chosen(host, player).1.map_or(ZERO, Val::Str),
        "has_chosen_starter" => Val::bool(crate::starter::chosen(host, player).0),
        _ => super::pokemon_fns::entity_call(host, pr.entity().id(), name, args).unwrap_or(ZERO),
    }
}

fn npc_id(host: &mut dyn ServerHost, v: Option<&Val>) -> String {
    match v {
        Some(Val::Obj(Obj::Npc(e))) => host.entity(*e).and_then(|e| e.uuid(host)).map(super::fmt_uuid).unwrap_or_default(),
        v => v.map(Val::string).unwrap_or_default(),
    }
}

/// start_battle(opponent, format, level, clone, heal, rules): BattleBuilder.pvp1v1 between the player and another.
fn start_battle(host: &mut dyn ServerHost, player: u128, args: &[Val]) -> Val {
    use crate::battle::pvp::{self, Format, Kind};
    let Some(opponent) = super::player_arg(&*host, args.first()).filter(|o| host.player(*o).is_some()) else { return ZERO };
    // BattleFormat.fromFormatIdentifier.
    let kind = match args.get(1).map(Val::string).as_deref() {
        Some("double_battle" | "double" | "doubles") => Kind::Doubles,
        Some("triple_battle" | "triple" | "triples") => Kind::Triples,
        _ => Kind::Singles,
    };
    let level = args.get(2).map_or(-1.0, Val::num) as i32;
    let rules = args.get(5).map_or("", |v| intern(v.string()));
    let format = Format {
        kind,
        adjust_level: level,
        clone: level != -1 || args.get(3).is_some_and(Val::truthy),
        heal: args.get(4).is_some_and(Val::truthy),
        rules: Some(rules),
    };
    match pvp::start(host, format, [vec![(player, None)], vec![(opponent, None)]]) {
        Ok(()) => crate::battle::script::started(player),
        Err(errors) => {
            for (p, t) in errors {
                if let Some(pr) = p.and_then(|p| host.player(p)) {
                    let _ = pr.tell(host, t);
                }
            }
            ZERO
        }
    }
}

/// A rule list kept for the battle's lifetime (Format is Copy); each distinct list is stored once.
fn intern(s: String) -> &'static str {
    static SEEN: Mutex<Vec<&'static str>> = Mutex::new(vec![]);
    let mut seen = SEEN.lock().unwrap();
    if let Some(&old) = seen.iter().find(|o| **o == s) {
        return old;
    }
    let new: &'static str = Box::leak(s.into_boxed_str());
    seen.push(new);
    new
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_reads() {
        let mut a = Pokemon::new("bulbasaur", 5).unwrap();
        let b = Pokemon::new("charmander", 15).unwrap();
        a.hp = 0;
        let mons = [&a, &b];
        let id = |p: &Pokemon| Val::Str(p.species.clone());
        let r = |name: &str, arg: &str| read(&mons, name, &[Val::Str(arg.into())], &id).unwrap().string();
        assert_eq!(r("count", ""), "2");
        assert_eq!(r("average_level", ""), "10");
        assert_eq!(r("highest_level", ""), "15");
        assert_eq!(r("lowest_level", ""), "5");
        assert_eq!(r("find_by_properties", "charmander"), "charmander");
        assert_eq!(r("count_by_properties", "bulbasaur"), "1");
        assert_eq!(r("has_usable_pokemon", ""), "1");
        assert_eq!(r("healing_remainder_percent", ""), "1");
        assert_eq!(read(&[], "lowest_level", &[], &id).unwrap().string(), "0");
        assert!(read(&mons, "add", &[], &id).is_none());
        assert_eq!(intern("a,b".into()), intern("a,b".into()));
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("npc::player_fns::FORM_DATA", FORM_DATA.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
}
