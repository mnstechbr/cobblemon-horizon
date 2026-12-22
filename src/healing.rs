//! HealingMachineBlock, HealingMachineBlockEntity and HealingMachineRenderer: right-click with a party to heal it
//! 24 ticks later, paid from a charge that refills over 15 minutes. The party's balls sit on the machine meanwhile,
//! the `charge` state shows the level and comparators read the charge.
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use mod_api::{
    AnalogOutputEvent, BlockEntityClientTickEvent, BlockEntityClientTicksEvent, BlockEntityPart, BlockEntitySubmitEvent,
    BlockEntityTickEvent, BlockEntityTickReply, BlockEntityTicksEvent, BlockEntityUpdateTagEvent, BlockPart, BlockState,
    BlockUpdateFlags, ClientHost, Compound, HasAnalogOutputEvent, Host, Identifier, InteractionResult, ItemDisplayContext,
    ItemPart, ItemStack, LevelHost, LevelRef, OnBlockPlacedByEvent, ParticleKey, ParticleOptions, Registrar,
    ServerHost, SoundSource, StateForPlacementEvent, Tag, Text, UseWithoutItemEvent,
};

use crate::party::{self, Pokemon};

const ID: &str = "cobblemon:healing_machine";
/// max(config.maxHealerCharge, 6) with the default config.
#[allow(non_snake_case)]
fn MAX_CHARGE() -> f32 {
    let c = crate::config::get();
    c.maxHealerCharge as f32
}
/// config.secondsToChargeHealingMachine.
#[allow(non_snake_case)]
fn SECONDS_TO_CHARGE() -> f32 {
    let c = crate::config::get();
    c.secondsToChargeHealingMachine as f32
}
const MAX_CHARGE_LEVEL: i32 = 5;
const MAX_SIGNAL: i32 = 10;
/// setUser's healTimeLeft.
const HEAL_TICKS: i32 = 24;
// DataKeys.
const USER: &str = "MachineUser";
const BALLS: &str = "MachinePokeBalls";
const TIME: &str = "MachineTimeLeft";
const CHARGE: &str = "MachineCharge";
const INFINITE: &str = "MachineInfinite";
/// HealingMachineRenderer.offsets: (x, z) of each party slot's ball.
const OFFSETS: [[f32; 2]; 6] = [[0.2, 0.385], [-0.2, 0.385], [0.2, 0.0], [-0.2, 0.0], [0.2, -0.385], [-0.2, -0.385]];

#[derive(Default)]
struct State {
    /// alreadyHealing: user -> the tick their entry lapses.
    healing: HashMap<u128, u64>,
    /// currentSignal per machine, written by its tick.
    signal: HashMap<[i32; 3], i32>,
    /// Charge levels the ticks want shown; tick() writes them (a block entity's tick can't touch its level).
    levels: Vec<([i32; 3], i32)>,
    now: u64,
}

static S: Mutex<Option<State>> = Mutex::new(None);
static PARTICLE: OnceLock<ParticleKey> = OnceLock::new();

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(S.lock().unwrap().get_or_insert_default())
}

pub(crate) fn register(r: &mut dyn Registrar) {
    let _ = PARTICLE.set(r.particle_key("minecraft:happy_villager"));
    let item = r.item_key(ID);
    // block_entity_part attaches Machine's BlockPart too.
    r.item_part(item, MachineItem);
    let kind = r.block_entity_type(ID).blocks(&[ID]).build();
    if let Err(e) = r.block_entity_part(&kind, Machine) {
        eprintln!("[cobblemon] healing machine block entity not attached: {e:?}");
    }
}

// ---- the numbers ----------------------------------------------------------------------------------------------

/// PartyStore.getHealingRemainderPercent.
fn remainder(party: &[Pokemon]) -> f32 {
    party.iter().map(|p| 1.0 - p.hp as f32 / p.max_hp().max(1) as f32).sum()
}

/// The cobblemon:healers_heal_pc game rule (CobblemonGameRules.HEALERS_HEAL_PC).
fn heal_pc(host: &dyn ServerHost, level: LevelRef) -> bool {
    matches!(level.game_rule(host, "cobblemon:healers_heal_pc"), Ok(Some(mod_api::GameRuleValue::Bool(true))))
}

/// HealingMachineBlockEntity.canHeal.
fn can_heal(nbt: &Compound, party: &[Pokemon]) -> bool {
    matches!(nbt.get(&INFINITE.into()), Some(Tag::Byte(1))) || float(nbt, CHARGE) >= remainder(party)
}

/// The healing machine at `pos`: its data, or None when there is none.
fn machine(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> Option<Compound> {
    level.block_state(host, pos).filter(|s| s.block().id(host) == ID)?;
    host.block_entity(level, pos)?.data(host)
}

/// The healer molang functions' canHeal: None without a machine at `pos`.
pub fn can_heal_at(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3], party: &[Pokemon]) -> Option<bool> {
    Some(can_heal(&machine(host, level, pos)?, party))
}

/// put_pokemon_in_healer: activate when the machine can heal `party` for `user` (a player or an NPC's uuid).
pub fn put_in_healer(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], who: u128, party: &[Pokemon]) -> bool {
    let ok = machine(host, level, pos).is_some_and(|nbt| can_heal(&nbt, party));
    if ok {
        activate(host, level, pos, who, party);
    }
    ok
}

/// HealingMachineBlockEntity.activate + setUser.
fn activate(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], uuid: u128, party: &[Pokemon]) {
    let Some(be) = host.block_entity(level, pos) else { return };
    let nbt = be.data(&*host).unwrap_or_default();
    let (charge, need) = (float(&nbt, CHARGE), remainder(party));
    let mut c = Compound::new();
    if charge != MAX_CHARGE() && !matches!(nbt.get(&INFINITE.into()), Some(Tag::Byte(1))) {
        c.insert(CHARGE.into(), Tag::Float((charge - need).clamp(0.0, MAX_CHARGE()).to_bits()));
    }
    c.insert(USER.into(), Tag::IntArray((0..4).map(|i| (uuid >> (96 - 32 * i)) as u32 as i32).collect()));
    // setUser: toGappyList, so each ball sits at its party slot's offset ("" marks an empty slot).
    let mut slots = party::load_slots(host, uuid);
    while slots.last().is_some_and(Option::is_none) {
        slots.pop(); // an empty list still means idle
    }
    let balls = slots.iter().map(|p| p.as_ref().map_or(String::new(), |p| format!("cobblemon:{}", p.ball_name())));
    c.insert(BALLS.into(), Tag::List(balls.map(|b| Tag::String(b.as_str().into())).collect()));
    c.insert(TIME.into(), Tag::Int(HEAL_TICKS));
    let _ = be.merge_data(host, c);
    // The entry outlives a machine broken mid-heal by a second (Cobblemon clears it in setRemoved).
    with(|s| s.healing.insert(uuid, s.now + HEAL_TICKS as u64 + 20));
    set_level(host, level, pos, MAX_CHARGE_LEVEL + 1);
    let [x, y, z] = pos;
    level.play_sound(host, "cobblemon:block.healing_machine.active", [x as f64 + 0.5, y as f64, z as f64 + 0.5], SoundSource::Blocks, 1.0, 1.0);
}

/// Pokemon.canBeHealed.
fn can_be_healed(p: &Pokemon) -> bool {
    p.hp != p.max_hp() || !p.status.is_empty() || p.moves.iter().any(|m| m.pp != m.max_pp)
}

/// updateRedstoneSignal (its infinite branch is overwritten by the formula in Cobblemon too).
fn signal(charge: f32) -> i32 {
    (((charge / MAX_CHARGE()) * 100.0) as i32 / 10).min(MAX_SIGNAL)
}

/// updateBlockChargeLevel without an explicit level.
fn charge_level(charge: f32, infinite: bool) -> i32 {
    if infinite { MAX_CHARGE_LEVEL } else { ((charge / MAX_CHARGE()) * MAX_CHARGE_LEVEL as f32).floor() as i32 }.clamp(0, MAX_CHARGE_LEVEL + 1)
}

/// The tick's recharge step.
fn recharged(charge: f32) -> f32 {
    (charge + MAX_CHARGE() / (SECONDS_TO_CHARGE() * 20.0)).clamp(0.0, MAX_CHARGE())
}

fn float(c: &Compound, k: &str) -> f32 {
    match c.get(&k.into()) {
        Some(Tag::Float(v)) => f32::from_bits(*v),
        _ => 0.0,
    }
}

fn int(c: &Compound, k: &str) -> i32 {
    match c.get(&k.into()) {
        Some(Tag::Int(v)) => *v,
        _ => 0,
    }
}

fn user(c: &Compound) -> Option<u128> {
    let Some(Tag::IntArray(a)) = c.get(&USER.into()) else { return None };
    (a.len() == 4).then(|| a.iter().fold(0u128, |u, &i| (u << 32) | i as u32 as u128))
}

fn say(host: &mut dyn ServerHost, player: u128, key: &str, args: Vec<Text>, color: &str) {
    let Some(player) = host.player(player) else { return };
    let t = Text::translate(format!("cobblemon.healingmachine.{key}"), args).with_style(crate::battle::ui::style(false, false, Some(color)));
    let _ = player.action_bar(host, t);
}

/// Every level holding a healing machine at `pos`.
fn machine_levels(host: &dyn ServerHost, pos: [i32; 3]) -> Vec<LevelRef> {
    host.levels().list_levels().into_iter().filter(|l| l.block_state(host, pos).and_then(|s| host.block_state_string(s)).is_some_and(|s| s.starts_with(ID))).collect()
}

/// updateBlockChargeLevel's write: the `charge` state, when it differs.
fn set_level(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], charge: i32) {
    let Some(s) = level.block_state(&*host, pos).and_then(|s| host.block_state_string(s)) else { return };
    let Some(old) = s.split(['[', ',', ']']).find_map(|kv| kv.strip_prefix("charge=")) else { return };
    if old == charge.to_string() {
        return;
    }
    let new = s.replace(&format!("charge={old}"), &format!("charge={charge}"));
    if let Some(state) = host.block_state_id(&new) {
        let _ = level.set_block(host, pos, state, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
    }
}

/// Server tick: applies the charge levels the machines' ticks asked for.
pub fn tick(host: &mut dyn ServerHost) {
    let levels = with(|s| {
        s.now += 1;
        let now = s.now;
        s.healing.retain(|_, until| *until > now);
        std::mem::take(&mut s.levels)
    });
    for (pos, charge) in levels {
        for level in machine_levels(&*host, pos) {
            set_level(host, level, pos, charge);
        }
    }
}

// ---- the block --------------------------------------------------------------------------------------------------

struct Machine;

#[mod_api::horizon_part]
impl BlockPart for Machine {
    /// getStateForPlacement: facing the way the placer looks.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let facing = ["south", "west", "north", "east"][(((crate::blocks::placement_yaw(ev.context.source) / 90.0 + 0.5).floor() as i32) & 3) as usize];
        Some(level.block_state_id(&format!("{ID}[charge=0,facing={facing},natural=false]")))
    }

    /// useWithoutItem.
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let level = host.level(click.dimension.key().id())?;
        let be = host.block_entity(level, click.pos)?;
        let nbt = be.data(&*host).unwrap_or_default();
        let (player, uuid) = (click.player, click.player);
        if user(&nbt).is_some() {
            say(host, player, "alreadyinuse", vec![], "red");
            return Some(InteractionResult::Success);
        }
        if crate::battle::wild::in_battle(uuid) {
            say(host, player, "inbattle", vec![], "red");
            return Some(InteractionResult::Success);
        }
        let party = party::load(host, uuid);
        let heal_pc = heal_pc(&*host, level);
        let pc_any = |host: &dyn ServerHost, f: fn(&Pokemon) -> bool| {
            heal_pc && crate::pc::with(host, uuid, |pc| (pc.boxes.iter().flat_map(|b| b.slots.iter().flatten()).any(f), false))
        };
        if party.is_empty() && !pc_any(&*host, |_| true) {
            say(host, player, "nopokemon", vec![], "red");
            return Some(InteractionResult::Success);
        }
        if !party.iter().any(can_be_healed) && !pc_any(&*host, can_be_healed) {
            say(host, player, "alreadyhealed", vec![], "red");
            return Some(InteractionResult::Success);
        }
        if with(|s| s.healing.contains_key(&uuid)) {
            say(host, player, "alreadyhealing", vec![], "red");
            return Some(InteractionResult::Success);
        }
        if can_heal(&nbt, &party) {
            activate(host, level, click.pos, uuid, &party);
            say(host, player, "healing", vec![], "green");
        } else {
            let (charge, need) = (float(&nbt, CHARGE), remainder(&party));
            let pct = ((need - charge) / party.len() as f32 * 100.0) as i32;
            say(host, player, "notenoughcharge", vec![Text::literal(format!("{pct}%"))], "red");
        }
        party::sendout::recall_all(host, uuid);
        Some(InteractionResult::Consume)
    }

    fn has_analog_output(&self, _: &dyn LevelHost, ev: &mut HasAnalogOutputEvent) {
        ev.output = true;
    }

    /// getAnalogOutputSignal: currentSignal.
    fn analog_output(&self, _: &dyn LevelHost, ev: &mut AnalogOutputEvent) {
        let p = ev.pos;
        ev.output = with(|s| s.signal.get(&[p.x, p.y, p.z]).copied().unwrap_or(0));
    }
}

#[mod_api::horizon_part]
impl BlockEntityPart for Machine {
    fn block_entity_ticks(&self, _: &dyn Host, ev: &mut BlockEntityTicksEvent<'_>) {
        ev.ticks = true;
    }

    /// TICKER: count the heal down and complete it, else recharge.
    fn block_entity_tick(&self, host: &mut dyn ServerHost, ev: &mut BlockEntityTickEvent<'_>) {
        let pos = ev.pos;
        let nbt = &mut ev.entity.nbt;
        let infinite = matches!(nbt.get(&INFINITE.into()), Some(Tag::Byte(1)));
        let mut charge = float(nbt, CHARGE);
        if let Some(uuid) = user(nbt) {
            let left = int(nbt, TIME);
            if left > 0 {
                nbt.insert(TIME.into(), Tag::Int(left - 1));
            } else {
                // completeHealing: a player's party, else an NPC's.
                if host.player(uuid).is_some() {
                    let mut p = party::load(host, uuid);
                    p.iter_mut().for_each(Pokemon::heal);
                    party::save(host, uuid, &p);
                    if host.player(uuid).and_then(|pr| pr.entity().level(&*host)).is_some_and(|l| heal_pc(&*host, l)) {
                        crate::pc::with(&*host, uuid, |pc| (pc.boxes.iter_mut().flat_map(|b| b.slots.iter_mut().flatten()).for_each(Pokemon::heal), true));
                    }
                    say(host, uuid, "healed", vec![], "green");
                } else {
                    crate::npc::heal_party(host, uuid);
                }
                nbt.remove(&USER.into());
                // An empty list, not a removal: the client's copy only merges the fields it is sent.
                nbt.insert(BALLS.into(), Tag::List(vec![]));
                nbt.insert(TIME.into(), Tag::Int(0));
                with(|s| {
                    s.healing.remove(&uuid);
                    s.levels.push((pos, charge_level(charge, infinite)));
                });
            }
        } else if charge < MAX_CHARGE() {
            charge = recharged(charge);
            nbt.insert(CHARGE.into(), Tag::Float(charge.to_bits()));
            with(|s| s.levels.push((pos, charge_level(charge, infinite))));
        } else {
            *ev.reply = BlockEntityTickReply::Unchanged;
        }
        with(|s| s.signal.insert(pos, signal(charge)));
    }

    fn block_entity_update_tag(&self, ev: &mut BlockEntityUpdateTagEvent<'_>) -> Option<Compound> {
        let mut c = Compound::new();
        c.insert(BALLS.into(), ev.entity.nbt.get(&BALLS.into()).cloned().unwrap_or(Tag::List(vec![])));
        Some(c)
    }

    fn block_entity_client_ticks(&self, _: &dyn ClientHost, ev: &mut BlockEntityClientTicksEvent<'_>) {
        ev.ticks = true;
    }

    /// HealingMachineBlock.animateTick: happy villager sparkles over a machine that is healing.
    fn block_entity_client_tick(&self, host: &mut dyn ClientHost, ev: &mut BlockEntityClientTickEvent<'_>) {
        let healing = matches!(ev.entity.nbt.get(&BALLS.into()), Some(Tag::List(l)) if !l.is_empty());
        let Some(&key) = PARTICLE.get() else { return };
        let r = || party::rand(1000) as f32 / 1000.0;
        if healing && r() < 0.5 {
            let side = |v: f32| (v * 0.3 * if r() < 0.5 { 1.0 } else { -1.0 }) as f64;
            let [x, y, z] = ev.pos;
            let at = [x as f64 + 0.5 + side(r()), y as f64 + 0.9, z as f64 + 0.5 + side(r())];
            host.add_particle(&ParticleOptions::simple(key), at, [0.0; 3]);
        }
    }

    /// HealingMachineRenderer: the party's balls on the machine's top while it heals.
    fn block_entity_submit(&self, host: &dyn ClientHost, ev: &mut BlockEntitySubmitEvent<'_>) {
        let Some(Tag::List(balls)) = ev.entity.nbt.get(&BALLS.into()) else { return };
        if balls.is_empty() {
            return;
        }
        let facing = host.block_state_string(ev.state).unwrap_or_default();
        // Direction.toYRot.
        let yrot = ["south", "west", "north", "east"].iter().position(|f| facing.contains(&format!("facing={f}"))).unwrap_or(2) as f32 * 90.0;
        let d = &mut *ev.draw;
        d.push();
        d.translate([0.5, 0.5, 0.5]);
        d.rotate_about([0.0, 1.0, 0.0], -yrot, [0.0; 3]);
        d.scale([0.65, 0.65, 0.65]);
        for (ball, [ox, oz]) in balls.iter().zip(OFFSETS) {
            let Tag::String(id) = ball else { continue };
            let Some(key) = Identifier::parse(&id.to_string_lossy()).ok().and_then(|i| host.item_key(&i)) else { continue };
            d.push();
            d.translate([ox, 0.4, oz]);
            d.item(&ItemStack::of(key), ItemDisplayContext::Ground, None, 0);
            d.pop();
        }
        d.pop();
    }
}

struct MachineItem;

#[mod_api::horizon_part]
impl ItemPart for MachineItem {
    /// setPlacedBy: a creative player's machine never runs out.
    fn on_block_placed_by(&self, host: &mut dyn ServerHost, ev: &mut OnBlockPlacedByEvent<'_>) {
        let Some(player) = ev.placer.filter(|p| p.is_creative(&*host) == Some(true)) else { return };
        let Some(be) = player.level(&*host).and_then(|l| host.block_entity(l, ev.pos)) else { return };
        let mut c = Compound::new();
        c.insert(INFINITE.into(), Tag::Byte(1));
        let _ = be.merge_data(host, c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(signal(0.0), 0);
        assert_eq!(signal(3.0), 5);
        assert_eq!(signal(MAX_CHARGE()), 10);
        assert_eq!(charge_level(MAX_CHARGE(), false), 5);
        assert_eq!(charge_level(2.9, false), 2);
        assert_eq!(charge_level(0.0, true), 5);
        // 900 s of ticks fill an empty machine.
        let mut c = 0.0;
        for _ in 0..(SECONDS_TO_CHARGE() as usize * 20 + 10) {
            c = recharged(c);
        }
        assert_eq!(c, MAX_CHARGE());
    }
}
