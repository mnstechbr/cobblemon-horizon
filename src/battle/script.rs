//! The battle MoLang structs (BattleMoLangFunctions, BattleActorMoLangFunctions, BattlePokemon.struct) over the three
//! battle engines (wild.rs, pvp.rs, npc/battle.rs), which each answer `views` with what scripts may read.
use std::sync::Mutex;

use mod_api::ServerHost;

use super::BattleId;
use crate::npc::molang::{new_struct, Obj, Struct, Val, ZERO};
use crate::party::Pokemon;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Pvw,
    Pvp,
    Pvn,
}

pub enum Who {
    Player(u128),
    /// The NPC entity.
    Npc(u32),
    /// The wild Pokémon entity.
    Wild(u32),
}

pub struct ActorView {
    pub who: Who,
    /// BattleActor.pokemonList: the battle copies, HP and PP current.
    pub team: Vec<Pokemon>,
    /// This actor's Pokémon (uuids) that faced an opponent (BattlePokemon.facedOpponents not empty).
    pub faced: Vec<String>,
}

pub struct View {
    pub id: BattleId,
    pub kind: Kind,
    /// BattleFormat.toString.
    pub format: String,
    pub actors: Vec<ActorView>,
}

/// BattleRules' default set (BattleFormat.GEN_9_*).
pub const DEFAULT_RULES: [&str; 3] = ["Obtainable", "+Past", "+Unobtainable"];

/// BattleFormat.toString (a data class). The battle type is an anonymous object, printed with its identity hash.
pub fn format_string(kind: super::pvp::Kind, rules: &[&str], adjust_level: i32) -> String {
    let hash = 0x1b6d_3586u32.wrapping_add(kind as u32 * 0x2a1c_9f3);
    format!(
        "BattleFormat(mod=cobblemon, battleType=com.cobblemon.mod.common.battles.BattleTypes$makeBattleType$1@{hash:x}, ruleSet=[{}], gen=9, adjustLevel={adjust_level})",
        rules.join(", ")
    )
}

/// PokemonBattle.battleId (a random UUID) and runtime.environment's variables, per battle.
static EXTRA: Mutex<Vec<(BattleId, String, Struct)>> = Mutex::new(vec![]);

fn extra(id: BattleId) -> (String, Struct) {
    let mut all = EXTRA.lock().unwrap();
    if let Some(e) = all.iter().find(|e| e.0 == id) {
        return (e.1.clone(), e.2.clone());
    }
    let rand = |n: u32| (0..n).fold(0u128, |acc, _| (acc << 16) | crate::party::rand(1 << 16) as u128);
    // UUID.randomUUID: version 4, IETF variant.
    let u = (rand(8) & !(0xf << 76) & !(0x3 << 62)) | (0x4 << 76) | (0x2 << 62);
    let e = (crate::party::uuid_string(u), new_struct());
    all.push((id, e.0.clone(), e.1.clone()));
    e
}

/// The battle ended: its id and variables go.
pub fn forget(id: BattleId) {
    EXTRA.lock().unwrap().retain(|e| e.0 != id);
}

pub fn views() -> Vec<View> {
    let mut v = super::wild::views();
    v.extend(super::pvp::views());
    v.extend(crate::npc::battle::views());
    v
}

fn view(id: BattleId) -> Option<View> {
    views().into_iter().find(|v| v.id == id)
}

/// BattleRegistry.getBattleByParticipatingPlayer.
pub fn battle_of(player: u128) -> Option<BattleId> {
    views().into_iter().find(|v| v.actors.iter().any(|a| matches!(a.who, Who::Player(p) if p == player))).map(|v| v.id)
}

/// The battle a script started for `player`, as its struct (0 when none started).
pub fn started(player: u128) -> Val {
    battle_of(player).map_or(ZERO, |id| Val::Obj(Obj::Battle(id)))
}

/// Writes a battle copy back after a script changed it.
pub fn set_mon(id: BattleId, m: &Pokemon) {
    let _ = super::wild::set_mon(id, m) || super::pvp::set_mon(id, m) || crate::npc::battle::set_mon(id, m);
}

pub fn mon(id: BattleId, uuid: &str) -> Option<Pokemon> {
    view(id)?.actors.into_iter().flat_map(|a| a.team).find(|m| m.uuid == uuid)
}

fn actor_uuid(host: &mut dyn ServerHost, a: &ActorView) -> String {
    match a.who {
        Who::Player(p) => crate::party::uuid_string(p),
        Who::Npc(e) => host.entity(e).and_then(|en| en.uuid(host)).map(crate::party::uuid_string).unwrap_or_default(),
        Who::Wild(_) => a.team.first().map(|m| m.uuid.clone()).unwrap_or_default(),
    }
}

/// BattleMoLangFunctions.
pub fn battle_call(host: &mut dyn ServerHost, id: BattleId, name: &str, args: &[Val]) -> Val {
    let Some(v) = view(id) else { return ZERO };
    match name {
        "environment" => {
            let (_, vars) = extra(id);
            environment(Val::Obj(Obj::Battle(id)), vars)
        }
        "battle_id" => Val::Str(extra(id).0),
        "battle_type" => Val::Str(v.format),
        "is_pvn" => Val::bool(v.kind == Kind::Pvn),
        "is_pvp" => Val::bool(v.kind == Kind::Pvp),
        "is_pvw" => Val::bool(v.kind == Kind::Pvw),
        "stop" => {
            let _ = super::wild::stop_id(id) || super::pvp::stop_id(id) || crate::npc::battle::stop_id(id);
            ZERO
        }
        "actors" => Val::Arr((0..v.actors.len()).map(|i| Val::Obj(Obj::BattleActor(id, i))).collect()),
        "get_actor" => {
            let want = args.first().map(Val::string).unwrap_or_default().to_lowercase();
            (0..v.actors.len()).find(|&i| actor_uuid(host, &v.actors[i]) == want).map_or(ZERO, |i| Val::Obj(Obj::BattleActor(id, i)))
        }
        _ => ZERO,
    }
}

/// A MoLangEnvironment as a struct: its query, variable and context structs.
pub fn environment(query: Val, variables: Struct) -> Val {
    let s = new_struct();
    s.lock().unwrap().extend([
        ("query".to_string(), query),
        ("variable".into(), Val::Struct(variables)),
        ("context".into(), Val::Struct(new_struct())),
    ]);
    Val::Struct(s)
}

/// BattleActorMoLangFunctions.
pub fn actor_call(host: &mut dyn ServerHost, id: BattleId, i: usize, name: &str) -> Val {
    let Some(a) = view(id).and_then(|v| v.actors.into_iter().nth(i)) else { return ZERO };
    match (name, &a.who) {
        ("is_npc", w) => Val::bool(matches!(w, Who::Npc(_))),
        ("is_player", w) => Val::bool(matches!(w, Who::Player(_))),
        ("is_wild", w) => Val::bool(matches!(w, Who::Wild(_))),
        ("battle_pokemon", _) => Val::Arr(a.team.iter().map(|m| Val::Obj(Obj::BattleMon(id, m.uuid.clone()))).collect()),
        ("npc", Who::Npc(e)) => Val::Obj(Obj::Npc(*e)),
        ("player", Who::Player(p)) => if host.player(*p).is_some() { Val::Obj(Obj::Player(*p)) } else { ZERO },
        ("pokemon", Who::Wild(e)) => if host.entity(*e).is_some() { Val::Obj(Obj::Pokemon(*e)) } else { ZERO },
        _ => ZERO,
    }
}

/// BattlePokemon.struct.
pub fn mon_call(host: &mut dyn ServerHost, id: BattleId, uuid: &str, name: &str, args: &[Val]) -> Val {
    let Some(v) = view(id) else { return ZERO };
    let Some((i, a)) = v.actors.iter().enumerate().find(|(_, a)| a.team.iter().any(|m| m.uuid == uuid)) else { return ZERO };
    let m = a.team.iter().find(|m| m.uuid == uuid).unwrap();
    match name {
        "pokemon" => Val::Obj(Obj::BattleCopy(id, uuid.into())),
        // The party Pokémon the copy stands for (the same one unless the parties were cloned).
        "original_pokemon" => match a.who {
            Who::Player(p) => Val::Obj(Obj::Stored(p, uuid.into())),
            Who::Wild(e) => Val::Obj(Obj::Pokemon(e)),
            Who::Npc(_) => Val::Obj(Obj::BattleCopy(id, uuid.into())),
        },
        "actor" => Val::Obj(Obj::BattleActor(id, i)),
        "battle" => Val::Obj(Obj::Battle(id)),
        "uuid" => Val::Str(uuid.into()),
        "health" => Val::Num(m.hp as f64),
        "max_health" => Val::Num(m.max_hp() as f64),
        "has_faced_opponents" => Val::bool(a.faced.iter().any(|f| f == uuid)),
        "ivs" | "nature" | "moveset" => crate::npc::pokemon_fns::call_obj(host, &Obj::BattleCopy(id, uuid.into()), name, args),
        _ => ZERO,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_and_ids() {
        let f = format_string(super::super::pvp::Kind::Singles, &DEFAULT_RULES, -1);
        assert!(f.starts_with("BattleFormat(mod=cobblemon, battleType=com.cobblemon.mod.common.battles.BattleTypes$makeBattleType$1@"));
        assert!(f.ends_with(", ruleSet=[Obtainable, +Past, +Unobtainable], gen=9, adjustLevel=-1)"));
        let (a, _) = extra(7);
        assert_eq!(a, extra(7).0);
        assert_eq!((a.len(), &a[14..15]), (36, "4"));
        assert!("89ab".contains(&a[19..20]));
        forget(7);
        assert_ne!(a, extra(7).0);
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("battle::script::EXTRA", EXTRA.lock().map_or(0, |g| g.len())));
}
