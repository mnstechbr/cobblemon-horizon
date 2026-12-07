//! PokemonEntity.struct for MoLang: PokemonMoLangFunctions (getters and setters) on the entity's Pokémon, plus the
//! EntityMoLangFunctions / LivingEntityMoLangFunctions / PokemonEntityMoLangFunctions the port can answer.
//! A sent-out Pokémon's data is its party slot (saved and synced after a change); a wild one's is the entity's.
use std::collections::HashMap;
use std::sync::OnceLock;

use mod_api::{ServerHost, SpawnReason};

use super::molang::{new_struct, Obj, Val, ZERO};
use crate::party::{self, marks, sendout, Pokemon};
use crate::properties::Properties;

const STATS: [&str; 6] = ["hp", "atk", "def", "spa", "spd", "spe"];

/// Stats.getStat over the permanent stats (HP, ATTACK ... SPEED); None for the rest.
fn stat(id: &str) -> Option<usize> {
    Some(match id.to_lowercase().as_str() {
        "hp" => 0,
        "atk" | "attack" => 1,
        "def" | "defense" | "defence" => 2,
        "spa" | "special_attack" => 3,
        "spd" | "special_defence" | "special_defense" => 4,
        "spe" | "speed" => 5,
        _ => return None,
    })
}

/// FormData fields from tools/convert_species_molang.py: egg groups, egg cycles, labels, TM/egg/tutor moves,
/// pre-evolution.
pub struct Extra {
    pub egg_groups: Vec<&'static str>,
    pub egg_cycles: u32,
    pub labels: Vec<&'static str>,
    pub tm: Vec<&'static str>,
    pub egg: Vec<&'static str>,
    pub tutor: Vec<&'static str>,
    pub pre: &'static str,
    pub level: Vec<&'static str>,
    /// form_change and evolution moves (LEGAL), then legacy and special (ANY only).
    pub legal: Vec<&'static str>,
    pub legacy: Vec<&'static str>,
}

pub fn extra(species: &str, form: &str) -> Option<&'static Extra> {
    static T: OnceLock<HashMap<String, Extra>> = OnceLock::new();
    let t = T.get_or_init(|| {
        super::species_molang::DATA
            .lines()
            .filter_map(|l| {
                let f: Vec<&'static str> = l.split('|').collect();
                let list = |i: usize| f.get(i).map_or(vec![], |s| s.split(',').filter(|x| !x.is_empty()).collect());
                let e = Extra { egg_groups: list(2), egg_cycles: f.get(3)?.parse().ok()?, labels: list(4), tm: list(5), egg: list(6), tutor: list(7), pre: f.get(8).copied().unwrap_or(""), level: list(9), legal: list(10), legacy: list(11) };
                Some((format!("{}|{}", f[0], f.get(1)?), e))
            })
            .collect()
    });
    t.get(&format!("{species}|{form}")).or_else(|| t.get(&format!("{species}|Normal")))
}

/// Component.getString on the server: the en_us text of a key (Fabric loads mod lang on the server).
pub(crate) fn en(key: &str) -> Option<String> {
    static LANG: OnceLock<serde_json::Map<String, serde_json::Value>> = OnceLock::new();
    LANG.get_or_init(|| serde_json::from_str(include_str!("../../assets/cobblemon/lang/en_us.json")).unwrap_or_default()).get(key)?.as_str().map(str::to_owned)
}

pub(crate) fn form(p: &Pokemon) -> Option<&'static crate::pokedex::Form> {
    crate::pokedex::data().species.get(p.species.as_str()).map(|s| s.form(&p.all_aspects()))
}

fn arr<T>(v: impl IntoIterator<Item = T>, f: impl Fn(T) -> Val) -> Val {
    Val::Arr(v.into_iter().map(f).collect())
}

/// A QueryStruct whose keys are "0", "1", ... (what PokemonMoLangFunctions builds for lists).
pub fn indexed(v: impl IntoIterator<Item = Val>) -> Val {
    let s = new_struct();
    s.lock().unwrap().extend(v.into_iter().enumerate().map(|(i, v)| (i.to_string(), v)));
    Val::Struct(s)
}

fn stat_struct(f: impl Fn(usize) -> f64) -> Val {
    let s = new_struct();
    s.lock().unwrap().extend(STATS.iter().enumerate().map(|(i, k)| (k.to_string(), Val::Num(f(i)))));
    Val::Struct(s)
}

/// MoveTemplate.struct.
fn move_struct(id: &str) -> Val {
    let s = new_struct();
    if let Some(d) = party::move_data(id) {
        let lang = |k: &str| en(k).unwrap_or_default();
        s.lock().unwrap().extend([
            ("name".to_string(), Val::Str(id.into())),
            ("display_name".into(), Val::Str(lang(&format!("cobblemon.move.{id}")))),
            ("description".into(), Val::Str(lang(&format!("cobblemon.move.{id}.desc")))),
            ("type".into(), Val::Str(d.kind.clone())),
            ("damage_category".into(), Val::Str(d.category.to_uppercase())),
            ("power".into(), Val::Num(d.power as f64)),
            ("accuracy".into(), Val::Num(d.accuracy as f64)),
            ("max_pp".into(), Val::Num(d.pp as f64)),
        ]);
    }
    Val::Struct(s)
}

/// Species.struct (SpeciesMoLangFunctions).
fn species_struct(p: &Pokemon) -> Val {
    let s = new_struct();
    let Some(sd) = party::species(&p.species) else { return Val::Struct(s) };
    let base = crate::pokedex::data().species.get(p.species.as_str()).map(|s| &s.forms[0]);
    let labels = extra(&p.species, "Normal").map_or(vec![], |e| e.labels.clone());
    let hitbox = crate::aspects::form(&p.species, &[]).map_or([1.0, 1.0], |f| f.hitbox);
    s.lock().unwrap().extend([
        ("identifier".to_string(), Val::Str(format!("cobblemon:{}", p.species))),
        ("name".into(), Val::Str(en(&format!("cobblemon.species.{}.name", p.species)).unwrap_or_else(|| p.species.clone()))),
        ("primary_type".into(), Val::Str(sd.types.first().cloned().unwrap_or_default())),
        ("secondary_type".into(), sd.types.get(1).map_or(ZERO, |t| Val::Str(t.clone()))),
        ("experience_group".into(), Val::Str(sd.exp_group.clone())),
        ("height".into(), Val::Num(base.map_or(0.0, |f| f.height as f64))),
        ("weight".into(), Val::Num(sd.weight)),
        ("base_scale".into(), Val::Num(base.map_or(1.0, |f| f.base_scale as f64))),
        ("hitbox_width".into(), Val::Num(hitbox[0] as f64)),
        ("hitbox_height".into(), Val::Num(hitbox[1] as f64)),
        ("hitbox_fixed".into(), ZERO),
        ("catch_rate".into(), Val::Num(sd.catch_rate as f64)),
        ("labels".into(), arr(labels, |l| Val::Str(l.into()))),
    ]);
    Val::Struct(s)
}

/// Where the entity's Pokémon lives.
enum Home {
    Party(u128, usize, Vec<Pokemon>),
    Wild(Pokemon),
    /// The party a ScriptPartyProvider script is filling (no entity yet).
    Building(usize, Vec<Pokemon>),
    /// In a player's PC.
    Pc(u128, Pokemon),
    /// A battle's copy (BattlePokemon.effectedPokemon).
    Battle(u32, Pokemon),
}

/// Where the Pokémon a Pokemon.struct value stands for lives, and its entity.
fn home(host: &mut dyn ServerHost, obj: &Obj) -> Option<(Option<u32>, Home)> {
    Some(match obj {
        Obj::Pokemon(e) => (Some(*e), load(host, *e)?),
        Obj::Stored(player, uuid) => {
            let mons = party::load(host, *player);
            match mons.iter().position(|m| m.uuid == *uuid) {
                Some(i) => (sendout::entity_of(*player, uuid).filter(|&e| host.entity(e).is_some()), Home::Party(*player, i, mons)),
                None => (None, Home::Pc(*player, crate::pc::with(&*host, *player, |pc| (pc.boxes.iter().flat_map(|b| b.slots.iter().flatten()).find(|m| m.uuid == *uuid).cloned(), false))?)),
            }
        }
        Obj::PartyMon(uuid) => {
            let mons = super::BUILDING.lock().unwrap().clone();
            (None, Home::Building(mons.iter().position(|m| m.uuid == *uuid)?, mons))
        }
        Obj::BattleCopy(id, uuid) => (None, Home::Battle(*id, crate::battle::script::mon(*id, uuid)?)),
        _ => return None,
    })
}

/// The value that finds this Pokémon again (for its held item).
fn obj_of(e: Option<u32>, home: &Home) -> Option<Obj> {
    Some(match home {
        Home::Party(player, i, mons) => Obj::Stored(*player, mons[*i].uuid.clone()),
        Home::Pc(player, p) => Obj::Stored(*player, p.uuid.clone()),
        Home::Building(i, mons) => Obj::PartyMon(mons[*i].uuid.clone()),
        Home::Battle(id, p) => Obj::BattleCopy(*id, p.uuid.clone()),
        Home::Wild(_) => Obj::Pokemon(e?),
    })
}

/// Pokemon.heldItem() / cosmeticItem as an item value: live on the Pokémon when it can be found again.
fn item(host: &dyn mod_api::Host, me: &Option<Obj>, cosmetic: bool, p: &Pokemon) -> Val {
    match me {
        Some(o) => super::item_fns::held(o.clone(), cosmetic),
        None => super::item_fns::owned(if cosmetic { super::item_fns::of_id(host, &p.cosmetic_item) } else { p.held_stack(host) }),
    }
}

/// Pokemon.struct functions on any Pokémon value.
pub fn call_obj(host: &mut dyn ServerHost, obj: &Obj, name: &str, args: &[Val]) -> Val {
    match home(host, obj) {
        Some((e, h)) => on_pokemon(host, e, h, name, args),
        None => ZERO,
    }
}

/// Reads and changes (then saves) the Pokémon a Pokemon.struct value stands for.
pub fn with_mon<R>(host: &mut dyn ServerHost, obj: &Obj, f: impl FnOnce(&mut dyn ServerHost, &mut Pokemon) -> R) -> Option<R> {
    let (e, mut h) = home(host, obj)?;
    let r = f(host, match &mut h {
        Home::Party(_, i, mons) | Home::Building(i, mons) => &mut mons[*i],
        Home::Wild(p) | Home::Pc(_, p) | Home::Battle(_, p) => p,
    });
    save(host, e, h);
    Some(r)
}

fn load(host: &mut dyn ServerHost, e: u32) -> Option<Home> {
    if let Some((player, uuid)) = sendout::owner_by_entity(e) {
        let mons = party::load(host, player);
        let i = mons.iter().position(|m| m.uuid == uuid)?;
        return Some(Home::Party(player, i, mons));
    }
    party::entity_pokemon(host, e).map(Home::Wild)
}

fn save(host: &mut dyn ServerHost, e: Option<u32>, home: Home) {
    match home {
        Home::Party(player, i, mons) => {
            party::save(host, player, &mons);
            if let Some(e) = e {
                crate::render::publish(host, e, &mons[i], false);
            }
        }
        Home::Wild(p) => {
            if let Some(e) = e {
                party::entity_save(host, e, &p);
            }
        }
        Home::Building(_, mons) => crate::npc::set_building(mons),
        Home::Pc(player, p) => {
            crate::pc::with(&*host, player, |pc| {
                let slot = pc.boxes.iter_mut().flat_map(|b| b.slots.iter_mut()).find(|s| s.as_ref().is_some_and(|m| m.uuid == p.uuid));
                let found = slot.is_some();
                if let Some(s) = slot {
                    *s = Some(p);
                }
                ((), found)
            });
            crate::pc::sync(host, player, None);
        }
        Home::Battle(id, p) => crate::battle::script::set_mon(id, &p),
    }
}

/// Pokemon.struct of a Pokémon a player stores, in the party (sent out or not) or the PC; 0 when it has none.
pub fn call_stored(host: &mut dyn ServerHost, player: u128, uuid: &str, name: &str, args: &[Val]) -> Val {
    call_obj(host, &Obj::Stored(player, uuid.into()), name, args)
}

/// Pokemon.updateHP after a stat change: the HP ratio from before.
fn keep_hp_ratio(p: &mut Pokemon, f: impl FnOnce(&mut Pokemon)) {
    let q = (p.hp as f32 / p.max_hp().max(1) as f32).clamp(0.0, 1.0);
    f(p);
    p.hp = (p.max_hp() as f32 * q).round() as u32;
}

/// The EntityMoLangFunctions / LivingEntityMoLangFunctions the port answers for any entity (a Pokémon, the player).
pub fn entity_call(host: &mut dyn ServerHost, e: u32, name: &str, args: &[Val]) -> Option<Val> {
    let s = |i: usize| args.get(i).map(Val::string).unwrap_or_default();
    let entity = host.entity(e);
    Some(match name {
        "uuid" => entity.and_then(|en| en.uuid(host)).map_or(ZERO, |u| Val::Str(party::uuid_string(u))),
        "x" | "y" | "z" => {
            let pos = entity.and_then(|en| en.position(&*host)).unwrap_or_default();
            return Some(Val::Num(pos[(name.as_bytes()[0] - b'x') as usize]));
        }
        "yaw" | "pitch" => Val::Num(entity.and_then(|en| en.rotation(&*host)).map_or(0.0, |r| r[(name == "pitch") as usize] as f64)),
        "is_on_ground" => Val::bool(entity.and_then(|en| en.on_ground(&*host)).unwrap_or(false)),
        "is_in_water" | "is_touching_water" => Val::bool(entity.and_then(|en| en.is_in_water(&*host)).unwrap_or(false)),
        "is_in_lava" => Val::bool(entity.and_then(|en| en.is_in_lava(&*host)).unwrap_or(false)),
        "is_sneaking" => Val::bool(entity.and_then(|en| en.is_crouching(&*host)).unwrap_or(false)),
        "is_invisible" => Val::bool(entity.and_then(|en| en.is_invisible(&*host)).unwrap_or(false)),
        "is_passenger" | "is_riding" => Val::bool(entity.and_then(|en| en.is_passenger(&*host)).unwrap_or(false)),
        "type" => Val::Str(entity.and_then(|en| en.kind(&*host)).map(|k| k.id(&*host).to_string()).unwrap_or_default()),
        "health" | "max_health" => {
            let l = entity.and_then(|en| host.living(en));
            return Some(Val::Num(l.and_then(|l| if name == "health" { l.health(&*host) } else { l.max_health(&*host) }).unwrap_or(0.0) as f64));
        }
        "discard" => {
            if let Some(en) = entity {
                en.discard(host);
            }
            return Some(ZERO);
        }
        "damage" => {
            if let Some(en) = entity {
                en.hurt(host, "minecraft:generic", args.first().map_or(0.0, Val::num) as f32, None, None);
            }
            return Some(ZERO);
        }
        "tags" => arr(entity.and_then(|en| en.tags(&*host)).unwrap_or_default(), Val::Str),
        "has_tag" => Val::bool(entity.and_then(|en| en.tags(&*host)).is_some_and(|t| t.contains(&s(0)))),
        "add_tag" => Val::bool(entity.is_some_and(|en| en.add_tag(host, &s(0)))),
        "remove_tag" => Val::bool(entity.is_some_and(|en| en.remove_tag(host, &s(0)))),
        _ => return None,
    })
}

pub fn call(host: &mut dyn ServerHost, e: u32, name: &str, args: &[Val]) -> Val {
    if let Some(v) = entity_call(host, e, name, args) {
        return v;
    }
    // PokemonEntity functions.
    match name {
        "is_pokemon" | "is_living_entity" | "is_mob" => return Val::bool(true),
        "is_player" | "is_npc" => return ZERO,
        "in_battle" => return Val::bool(crate::battle::wild::entity_in_battle(e)),
        "is_in_party" => return Val::bool(sendout::owner_by_entity(e).is_some()),
        "entity" => return Val::Obj(Obj::Pokemon(e)),
        _ => {}
    }
    match load(host, e) {
        Some(home) => on_pokemon(host, Some(e), home, name, args),
        None => ZERO,
    }
}

/// Pokemon.struct of a Pokémon in the party a script is building (PokemonStoreMoLangFunctions results).
pub fn call_building(host: &mut dyn ServerHost, mons: Vec<Pokemon>, i: usize, name: &str, args: &[Val]) -> Val {
    on_pokemon(host, None, Home::Building(i, mons), name, args)
}

/// PokemonMoLangFunctions on the Pokémon in `home`; `e` is its entity when it has one.
fn on_pokemon(host: &mut dyn ServerHost, e: Option<u32>, mut home: Home, name: &str, args: &[Val]) -> Val {
    let s = |i: usize| args.get(i).map(Val::string).unwrap_or_default();
    let int = |i: usize| args.get(i).and_then(|v| matches!(v, Val::Num(_)).then(|| v.num() as i64));
    let flag = |i: usize, d: bool| args.get(i).map_or(d, Val::truthy);
    let all = || args.iter().map(Val::string).collect::<Vec<_>>();
    let entity = e.and_then(|e| host.entity(e));
    let owner = match &home {
        Home::Party(player, i, mons) => Some((*player, mons[*i].uuid.clone())),
        Home::Pc(player, p) => Some((*player, p.uuid.clone())),
        _ => e.and_then(sendout::owner_by_entity),
    };
    let me = obj_of(e, &home);
    let p = match &mut home {
        Home::Party(_, i, mons) | Home::Building(i, mons) => &mut mons[*i],
        Home::Wild(p) | Home::Pc(_, p) | Home::Battle(_, p) => p,
    };
    let sd = p.data();
    let fd = form(p);
    let fx = extra(&p.species, fd.map_or("Normal", |f| f.name));
    let mut changed = true;
    let v = match name {
        // Getters.
        "id" => Val::Str(p.uuid.clone()),
        "nickname" => Val::Str(p.nickname.clone()),
        "level" => Val::Num(p.level as f64),
        "max_hp" => Val::Num(p.max_hp() as f64),
        "current_hp" => Val::Num(p.hp as f64),
        "friendship" => Val::Num(p.friendship as f64),
        "max_fullness" => Val::Num(p.max_fullness() as f64),
        "fullness" => Val::Num(p.fullness as f64),
        "pokeball" => Val::Str(super::res(&p.caught_ball)),
        "ability" => Val::Str(p.ability.clone()),
        "has_learned" => Val::bool(p.moves.iter().map(|m| &m.id).chain(&p.benched).any(|m| *m == s(0))),
        "moveset" => indexed(p.moves.iter().map(|m| move_struct(&m.id))),
        "evs" => stat_struct(|i| p.evs[i] as f64),
        "ivs" => stat_struct(|i| p.ivs[i] as f64),
        "hyper_trained_ivs" => stat_struct(|i| p.hyper_ivs[i].map_or(-1.0, |v| v as f64)),
        "ride_boosts" => {
            let st = new_struct();
            st.lock().unwrap().extend(crate::riding::boost::STATS.iter().map(|k| (k.to_lowercase(), Val::Num(p.ride_boosts.get(*k).copied().unwrap_or(0.0) as f64))));
            Val::Struct(st)
        }
        "natdex_number" => Val::Num(sd.map_or(0, |s| s.dex) as f64),
        "types" => arr(fd.map_or(vec![], |f| f.types.clone()), |t| Val::Str(t.into())),
        "gender_ratio" => Val::Num(sd.map_or(0.0, |s| s.male_ratio) as f64),
        "ev_yield" => {
            let y = crate::battle::rewards::ev_yield(&p.form_key());
            stat_struct(|i| y[i] as f64)
        }
        "base_stats" => stat_struct(|i| fd.map_or(0, |f| f.stats[i]) as f64),
        "catch_rate" => Val::Num(sd.map_or(0, |s| s.catch_rate) as f64),
        "base_experience_yield" => Val::Num(sd.map_or(0, |s| s.base_exp) as f64),
        "drops" => indexed(fd.map_or(vec![], |f| f.drops.iter().map(|d| {
            let st = new_struct();
            st.lock().unwrap().extend([("item".to_string(), Val::Str(d.item.into())), ("quantity".into(), Val::Num(d.quantity as f64)), ("percentage".into(), Val::Num(d.percentage as f64))]);
            Val::Struct(st)
        }).collect())),
        "tm_learnset" => indexed(fx.map_or(vec![], |x| x.tm.iter().map(|m| move_struct(m)).collect())),
        "egg_learnset" => indexed(fx.map_or(vec![], |x| x.egg.iter().map(|m| move_struct(m)).collect())),
        "tutor_learnset" => indexed(fx.map_or(vec![], |x| x.tutor.iter().map(|m| move_struct(m)).collect())),
        "level_learnset" => {
            // levelUpMoves: level -> its moves (the last struct per level wins, as addFunction replaces).
            let st = new_struct();
            for (l, m) in sd.map_or(&[][..], |s| &s.level_moves[..]) {
                st.lock().unwrap().insert(l.to_string(), move_struct(m));
            }
            Val::Struct(st)
        }
        "ability_pool" => indexed(fd.map_or(vec![], |f| f.abilities.iter().map(|a| Val::Str(a.to_string())).collect())),
        "egg_groups" => indexed(fx.map_or(vec![], |x| x.egg_groups.iter().map(|g| Val::Str(g.to_uppercase())).collect())),
        "egg_cycles" => Val::Num(fx.map_or(120, |x| x.egg_cycles) as f64),
        "labels" => indexed(fx.map_or(vec![], |x| x.labels.iter().map(|l| Val::Str(l.to_string())).collect())),
        "aspects" => arr(p.all_aspects(), Val::Str),
        "form_aspects" => arr(fd.map_or(vec![], |f| f.aspects.clone()), |a| Val::Str(a.into())),
        "form_name" | "form" => Val::Str(fd.map_or("Normal", |f| f.name).into()),
        "pre_evolution" => fx.filter(|x| !x.pre.is_empty()).map_or(ZERO, |x| Val::Str(x.pre.into())),
        "nature" => Val::Str(super::res(if p.minted_nature.is_empty() { &p.nature } else { &p.minted_nature })),
        "is_wild" => Val::bool(owner.is_none() && p.ot.is_empty()),
        "is_shiny" => Val::bool(p.shiny),
        "species" => species_struct(p),
        "weight" => Val::Num(party::species(&p.species).map_or(0.0, |s| s.weight)),
        "matches" => Val::bool(Properties::parse(&s(0)).matches(p)),
        "owner" => owner.filter(|(o, _)| host.player(*o).is_some()).map_or(ZERO, |(o, _)| Val::Obj(Obj::Player(o))),
        "held_item" => item(&*host, &me, false, p),
        "cosmetic_item" => item(&*host, &me, true, p),
        "marks" => arr(p.marks.clone(), Val::Str),
        "has_mark" => Val::bool(marks::get(&s(0)).is_some_and(|m| p.marks.iter().any(|x| x == m.id))),
        "can_learn_move" => Val::bool(party::move_data(&s(0)).is_some() && can_learn(p, fx, &s(0), flag(1, true))),
        "can_evolve" => Val::bool(crate::evolution::evolutions(&p.form_key()).next().is_some()),
        "is_alpha" => Val::bool(p.is_alpha),
        "size_category" => Val::Str(crate::spawn::alpha::size_category(p.scale_modifier as f64).into()),
        "has_aspect" => Val::bool(p.all_aspects().contains(&s(0))),
        "is_holding_item" => Val::bool(!p.held_item.is_empty()),
        "name" => Val::Str(if p.nickname.trim().is_empty() { en(&format!("cobblemon.species.{}.name", p.species)).unwrap_or_else(|| p.species.clone()) } else { p.nickname.clone() }),
        // Setters.
        "lose_fullness" => {
            // loseFullness through the clamping currentFullness setter (a negative value adds, up to max).
            p.set_fullness(p.fullness as i64 - args.first().map_or(0.0, Val::num) as i64);
            ZERO
        }
        "feed_pokemon" => {
            let n = args.first().map_or(0.0, Val::num) as i64;
            party::feed(host, e.filter(|_| flag(1, true)), p, n);
            ZERO
        }
        "apply" => {
            Properties::parse(&s(0)).lookup_ot(&*host).apply(p);
            Val::bool(true)
        }
        "remove_held_item" => {
            let old = p.held_stack(&*host);
            p.set_held_item("", true);
            super::item_fns::owned(old)
        }
        "remove_cosmetic_item" => {
            let old = super::item_fns::of_id(&*host, &std::mem::take(&mut p.cosmetic_item));
            super::item_fns::owned(old)
        }
        "add_aspects" => {
            for a in all() {
                if !p.aspects.contains(&a) {
                    p.aspects.push(a);
                }
            }
            ZERO
        }
        "remove_aspects" => {
            let gone = all();
            p.aspects.retain(|a| !gone.contains(a));
            ZERO
        }
        "remove_marks" | "add_marks" => {
            let give = name == "add_marks";
            let mut any = false;
            for id in all() {
                if marks::get(&id).is_some() {
                    marks::exchange(p, &id, give);
                    any = true;
                }
            }
            Val::bool(any)
        }
        "add_marks_with_chance" => {
            let ids = all();
            Val::bool(marks::add_with_chance(p, &ids.iter().map(String::as_str).collect::<Vec<_>>(), &mut || party::rand(1_000_000) as f64 / 1_000_000.0))
        }
        "add_potential_marks" => {
            let ids = all();
            marks::add_potential(p, &ids.iter().map(String::as_str).collect::<Vec<_>>());
            ZERO
        }
        "apply_potential_marks" => Val::bool(marks::apply_potential(p, 1.0, &mut || party::rand(1_000_000) as f64 / 1_000_000.0)),
        "hyper_train_iv" => match stat(&s(0)) {
            Some(i) => {
                let v = int(1).unwrap_or(31) as u32;
                keep_hp_ratio(p, |p| p.hyper_train_iv(i, v));
                Val::bool(true)
            }
            None => {
                eprintln!("[cobblemon] Unknown or non-permanent stat: {}", s(0));
                changed = false;
                ZERO
            }
        },
        "set_iv" | "set_ev" => match stat(&s(0)) {
            Some(i) => {
                let iv = name == "set_iv";
                let v = if iv { int(1).map_or(31, |v| v.clamp(0, 31)) } else { int(1).unwrap_or(0).clamp(0, 255) } as u32;
                keep_hp_ratio(p, |p| if iv { p.ivs[i] = v } else { p.evs[i] = v });
                Val::bool(true)
            }
            None => {
                changed = false;
                ZERO
            }
        },
        "set_ride_boost" | "add_ride_boost" => {
            let stat = s(0).to_uppercase();
            let amount = args.get(1).filter(|v| matches!(v, Val::Num(_))).map(|v| v.num() as f32);
            let props = crate::riding::props_of(p);
            match (crate::riding::boost::STATS.contains(&stat.as_str()), amount, props) {
                (true, Some(a), Some(props)) => {
                    let max = crate::riding::boost::max_boost(&props, &stat);
                    if name == "set_ride_boost" {
                        p.ride_boosts.insert(stat, a.clamp(0.0, max));
                        Val::bool(true)
                    } else if crate::riding::boost::can_apply(&props, &stat, a < 0.0) {
                        let v = p.ride_boosts.get(&stat).copied().unwrap_or(0.0) + a;
                        p.ride_boosts.insert(stat, v.clamp(0.0, max));
                        Val::bool(true)
                    } else {
                        changed = false;
                        ZERO
                    }
                }
                _ => {
                    changed = false;
                    ZERO
                }
            }
        }
        "add_exp" => {
            p.add_exp(args.first().map_or(0.0, Val::num).max(0.0) as u32);
            Val::bool(true)
        }
        "initialize_moveset" => match args.first() {
            // The deprecated initializeMoveset(preferLatest): up to 4 level-up moves up to the level.
            Some(Val::Num(n)) => {
                let mut pool: Vec<String> = sd.map_or(vec![], |s| s.level_moves.iter().filter(|(l, _)| *l <= p.level).map(|(_, m)| m.clone()).collect());
                p.moves.clear();
                if pool.is_empty() {
                    pool.push("tackle".into());
                }
                for _ in 0..4 {
                    let m = if *n == 1.0 { pool.pop() } else if pool.is_empty() { None } else { Some(pool.remove(party::rand(pool.len() as u32) as usize)) };
                    let Some(m) = m else { break };
                    let pp = party::move_data(&m).map_or(0, |d| d.pp);
                    p.moves.push(crate::battle::team::MoveSlot { id: m, pp, max_pp: pp });
                }
                Val::bool(true)
            }
            a => {
                let id = a.map_or(crate::ai::moveset::WILD.to_string(), Val::string);
                if crate::ai::moveset::exists(&id) {
                    p.moves = crate::ai::moveset::build(&id, p);
                    Val::bool(true)
                } else {
                    eprintln!("[cobblemon] Tried initializing moveset from moveset builder {id} but it does not exist.");
                    changed = false;
                    ZERO
                }
            }
        },
        "validate_moveset" => {
            let legacy = flag(0, true);
            let keep: Vec<_> = p.moves.iter().filter(|m| can_learn(p, fx, &m.id, legacy)).cloned().collect();
            p.moves = keep;
            p.benched.retain(|b| can_learn_static(&p.species, fx, b, legacy));
            Val::bool(true)
        }
        "teach_learnable_moves" => {
            for m in crate::evolution::relearnable(p) {
                if p.moves.len() < 4 {
                    if let Some(d) = party::move_data(&m) {
                        p.moves.push(crate::battle::team::MoveSlot { id: m.clone(), pp: d.pp, max_pp: d.pp });
                    }
                } else if !p.benched.contains(&m) {
                    p.benched.push(m);
                }
            }
            Val::bool(true)
        }
        "teach_move" => {
            let m = s(0);
            match party::move_data(&m) {
                Some(d) if (flag(1, false) || can_learn(p, fx, &m, true)) && !p.moves.iter().any(|x| x.id == m) && !p.benched.contains(&m) => {
                    if p.moves.len() < 4 {
                        p.moves.push(crate::battle::team::MoveSlot { id: m, pp: d.pp, max_pp: d.pp });
                    } else {
                        p.benched.push(m);
                    }
                    Val::bool(true)
                }
                _ => {
                    changed = false;
                    ZERO
                }
            }
        }
        "unlearn_move" => {
            let m = s(0);
            if party::move_data(&m).is_some() {
                p.moves.retain(|x| x.id != m);
                p.benched.retain(|x| *x != m);
                Val::bool(true)
            } else {
                changed = false;
                ZERO
            }
        }
        "force_evolve" => {
            let idx = int(0).unwrap_or(-1);
            let Some(ev) = (idx >= 0).then(|| crate::evolution::evolutions(&p.form_key()).nth(idx as usize)).flatten() else { return if idx >= 0 { Val::Str("null".into()) } else { ZERO } };
            let id = ev["id"].as_str().unwrap_or("").to_string();
            match home {
                Home::Party(player, i, mut mons) => {
                    crate::evolution::evolve(host, player, &mut mons, i, ev);
                    party::save(host, player, &mons);
                },
                Home::Building(i, mut mons) => {
                    crate::evolution::apply_result(&mut mons[i], ev);
                    crate::npc::set_building(mons);
                }
                Home::Pc(player, mut p) => {
                    crate::evolution::apply_result(&mut p, ev);
                    save(host, None, Home::Pc(player, p));
                }
                Home::Wild(mut p) => {
                    crate::evolution::apply_result(&mut p, ev);
                    let pos = entity.and_then(|en| en.position(&*host));
                    let level = entity.and_then(|en| en.level(&*host));
                    if let (Some(pos), Some(level), Some(old)) = (pos, level, entity) {
                        if let Some(new) = level.spawn_mob(host, &format!("cobblemon:{}", p.species), pos, SpawnReason::Command) {
                            party::entity_save(host, new.id(), &p);
                            old.discard(host);
                        }
                    }
                }
                Home::Battle(b, mut p) => {
                    crate::evolution::apply_result(&mut p, ev);
                    save(host, None, Home::Battle(b, p));
                }
            }
            return Val::Str(id);
        }
        _ => {
            changed = false;
            ZERO
        }
    };
    if changed && !is_getter(name) {
        save(host, e, home);
    }
    v
}

/// Names that only read (no save after them).
fn is_getter(name: &str) -> bool {
    !matches!(
        name,
        "lose_fullness" | "feed_pokemon" | "apply" | "remove_held_item" | "remove_cosmetic_item" | "add_aspects" | "remove_aspects" | "remove_marks" | "add_marks"
            | "add_marks_with_chance" | "add_potential_marks" | "apply_potential_marks" | "hyper_train_iv" | "set_iv" | "set_ev" | "set_ride_boost"
            | "add_ride_boost" | "add_exp" | "initialize_moveset" | "validate_moveset" | "teach_learnable_moves" | "teach_move" | "unlearn_move"
    )
}

/// LearnsetQuery.ANY on `p.form.moves` (QueryLearnsetCommand, TeachCommand).
pub fn can_learn_any(p: &Pokemon, m: &str) -> bool {
    can_learn(p, extra(&p.species, form(p).map_or("Normal", |f| f.name)), m, true)
}

/// LearnsetQuery.ANY (with legacy) / LEGAL on the form's learnset.
fn can_learn(p: &Pokemon, fx: Option<&Extra>, m: &str, legacy: bool) -> bool {
    can_learn_static(&p.species, fx, m, legacy)
}

fn can_learn_static(species: &str, fx: Option<&Extra>, m: &str, legacy: bool) -> bool {
    match fx {
        Some(x) => [&x.level, &x.tm, &x.egg, &x.tutor, &x.legal].iter().any(|l| l.contains(&m)) || (legacy && x.legacy.contains(&m)),
        None => party::species(species).is_some_and(|s| s.level_moves.iter().any(|(_, x)| x == m)),
    }
}

#[cfg(test)]
#[test]
fn species_extra_and_sizes() {
    let v = extra("vulpix", "Alola").unwrap();
    assert!(v.labels.contains(&"alolan_form") && v.tm.contains(&"blizzard") && v.egg_cycles == 20);
    assert_eq!(extra("vulpix", "Nope").unwrap().labels, extra("vulpix", "Normal").unwrap().labels);
    assert_eq!(extra("alakazam", "Normal").unwrap().pre, "kadabra");
    let v = extra("vulpix", "Normal");
    assert!(can_learn_static("vulpix", v, "ember", false) && !can_learn_static("vulpix", v, "hyperbeam", true));
    assert!(can_learn_static("vulpix", v, "bide", true) && !can_learn_static("vulpix", v, "bide", false));
    assert_eq!(stat("Special_Attack"), Some(3));
    assert_eq!(stat("evasion"), None);
}
