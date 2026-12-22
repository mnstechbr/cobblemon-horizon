//! CobblemonGameRules (26.x rule ids are snake_case) and the mixins that read them in a battle:
//! PlayerMixin.isInvulnerableTo (battleInvulnerability) and TargetingConditionsMixin.test (mobTargetInBattle).
use mod_api::{GameRuleValue, LevelRef, ServerHost};
use std::sync::Mutex;

pub const BATTLE_INVULNERABILITY: &str = "cobblemon:battle_invulnerability";
pub const DO_POKEMON_SPAWNING: &str = "cobblemon:do_pokemon_spawning";
pub const MOB_TARGET_IN_BATTLE: &str = "cobblemon:mob_target_in_battle";
pub const DO_SHINY_STARTERS: &str = "cobblemon:do_shiny_starters";
pub const DO_POKEMON_PREDATION: &str = "cobblemon:do_pokemon_predation";

pub fn register(r: &mut dyn mod_api::Registrar) {
    let _ = r.game_rule_bool(BATTLE_INVULNERABILITY, "minecraft:player", false);
    let _ = r.game_rule_bool(DO_POKEMON_SPAWNING, "minecraft:spawning", true);
    let _ = r.game_rule_bool(MOB_TARGET_IN_BATTLE, "minecraft:mobs", true);
    let _ = r.game_rule_bool(DO_SHINY_STARTERS, "minecraft:misc", false);
    let _ = r.game_rule_bool(DO_POKEMON_PREDATION, "minecraft:mobs", true);
}

/// The boolean rule `id` in `level`; `default` when unreadable.
pub fn get(host: &dyn ServerHost, level: LevelRef, id: &str, default: bool) -> bool {
    match level.game_rule(host, id) {
        Ok(Some(GameRuleValue::Bool(b))) => b,
        _ => default,
    }
}

/// The rule in the player's level.
pub fn of_player(host: &dyn ServerHost, player: u128, id: &str, default: bool) -> bool {
    host.player(player).and_then(|p| p.level(host)).map_or(default, |l| get(host, l, id, default))
}

/// Entity ids of battling players: (invulnerable, untargetable). The hooks run without the
/// rule or battle lookups, so the server tick keeps these.
static BATTLERS: Mutex<(Vec<u32>, Vec<u32>)> = Mutex::new((Vec::new(), Vec::new()));

pub fn tick(host: &mut dyn ServerHost) {
    let (mut inv, mut untarget) = (vec![], vec![]);
    for p in host.players().server_players() {
        if !crate::battle::wild::in_battle(p.uuid()) {
            continue;
        }
        let Some(level) = p.level(&*host) else { continue };
        let id = p.entity().id();
        if get(&*host, level, BATTLE_INVULNERABILITY, false) {
            inv.push(id);
        }
        if !get(&*host, level, MOB_TARGET_IN_BATTLE, true) {
            untarget.push(id);
            // The mixin also fails the target goals' keep-targeting test: drop targets set before the battle.
            let Some([x, y, z]) = p.entity().position(&*host) else { continue };
            for e in level.entities_in(&*host, [x - 48.0, y - 48.0, z - 48.0], [x + 48.0, y + 48.0, z + 48.0]).unwrap_or_default() {
                if let Some(m) = host.mob(e).filter(|m| m.target(&*host).is_some_and(|t| t.id() == id)) {
                    m.set_target(host, None);
                }
            }
        }
    }
    *BATTLERS.lock().unwrap() = (inv, untarget);
}

/// PlayerMixin.isInvulnerableTo: a server player in battle takes no damage while battleInvulnerability is on.
pub fn invulnerability(side: mod_api::LevelSide, ev: &mut mod_api::EntityInvulnerabilityCheckEvent<'_>) {
    if matches!(side, mod_api::LevelSide::Server(_)) && crate::pasture::protect(ev.entity as u32, ev.source.damage_type)
    {
        ev.invulnerable = true;
        return;
    }
    if matches!(side, mod_api::LevelSide::Server(_)) && BATTLERS.lock().unwrap().0.contains(&(ev.entity as u32)) {
        ev.invulnerable = true;
    }
    // PokemonEntity.isInvulnerableTo: an owned Pokémon never suffocates in a wall.
    if matches!(side, mod_api::LevelSide::Server(_)) && ev.source.damage_type == "minecraft:in_wall" && crate::ai::owned(ev.entity as u32) {
        ev.invulnerable = true;
    }
}

/// TargetingConditionsMixin.test: with mobTargetInBattle off, no mob may target a battling player.
pub fn change_target(ev: &mut mod_api::LivingChangeTargetEvent<'_>) -> mod_api::Flow {
    if ev.new_target.is_some_and(|t| BATTLERS.lock().unwrap().1.contains(&t.id())) {
        *ev.new_target = None;
    }
    mod_api::Flow::Continue
}
