//! FossilMultiblockEntity as a lone monitor: the disk it shows (a TM or a music disc, kept as "MonitorDisk") and the
//! Porygon process an Up-Grade or a Dubious Disc starts (not saved, as upstream).
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Mutex, OnceLock};

use mod_api::{
    BlockEntityPart, BlockFace, BlockPart, ClientHost, Compound, InteractionResult, ItemStack, LevelRef, ParticleKey,
    ParticleOptions, PreRemoveSideEffectsEvent, Registrar, ServerHost, SoundSource, SpawnReason, SupportType, Tag,
    UseItemOnEvent, UseWithoutItemEvent,
};

use super::{add, center, consume, dim_of, machine_at, set_property, MONITOR};
use crate::party;

const DISK: &str = "MonitorDisk";
const DAMAGED: &str = "cobblemon:damaged_monitor";
/// PORYGON_TIME.
const TIME: u32 = 90;
const UPGRADE: &str = "cobblemon:upgrade";
const DUBIOUS: &str = "cobblemon:dubious_disc";
const SND_INSERT: &str = "cobblemon:block.monitor.insert";
const SND_BREAK: &str = "cobblemon:block.monitor.break";
const SND_LOADING: &str = "cobblemon:block.monitor.loading";
const SND_GLITCHING: &str = "cobblemon:block.monitor.glitching";
/// FossilMultiblockEntity.musicDiscs.
const MUSIC: [&str; 19] = [
    "13", "cat", "blocks", "chirp", "far", "mall", "mellohi", "stal", "strad", "ward", "11", "wait", "otherside", "5",
    "relic", "precipice", "creator", "creator_music_box", "pigstep",
];
/// The types MonitorScreen has a TM screen for (normal and any other type show tm_normal).
const TYPES: [&str; 17] = [
    "fire", "water", "grass", "electric", "ice", "fighting", "poison", "ground", "flying", "psychic", "bug", "rock",
    "ghost", "dragon", "dark", "steel", "fairy",
];

type Key = (String, [i32; 3]);
/// The running processes: dubious or not, and porygonTicks.
static PROCESSES: Mutex<Option<HashMap<Key, (bool, u32)>>> = Mutex::new(None);
/// Disks and process items a removed monitor lets go, for the next server tick: (dim, pos, facing, stack nbt, eject).
static DROPS: Mutex<Vec<(String, [i32; 3], String, Compound, bool)>> = Mutex::new(vec![]);
/// LARGE_SMOKE, EXPLOSION, SMOKE.
static PARTICLES: OnceLock<[ParticleKey; 3]> = OnceLock::new();

pub(crate) fn register(r: &mut dyn Registrar) {
    let _ = PARTICLES.set([r.particle_key("minecraft:large_smoke"), r.particle_key("minecraft:explosion"), r.particle_key("minecraft:smoke")]);
    // CobblemonBlockEntities.FOSSIL_MULTIBLOCK on the monitor.
    let t = r.block_entity_type("fossil_multiblock").blocks(&["monitor"]).build();
    if let Err(e) = r.block_entity_part(&t, Monitor) {
        eprintln!("[cobblemon] monitor block entity part refused: {e:?}");
    }
}

fn is_music(id: &str) -> bool {
    id.strip_prefix("minecraft:music_disc_").is_some_and(|d| MUSIC.contains(&d))
}

/// getDiskScreen, from the disk's item id and its TM move's type.
fn screen_of(item: Option<&str>, move_type: Option<&str>) -> String {
    match item {
        None => "off".into(),
        Some(id) if is_music(id) => "music".into(),
        _ => match move_type.filter(|t| TYPES.contains(t)) {
            Some(t) => format!("tm_{t}"),
            None => "tm_normal".into(),
        },
    }
}

fn disk(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> Option<ItemStack> {
    match host.block_entity(level, pos)?.data(host)?.get(&DISK.into()) {
        Some(Tag::Compound(c)) if !c.is_empty() => ItemStack::from_nbt(host, c),
        _ => None,
    }
}

/// Keeps the disk (an empty string for none) with what a removal needs: the level and the facing.
fn set_disk(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], stack: Option<&ItemStack>) {
    let Some(be) = host.block_entity(level, pos) else { return };
    let mut c = Compound::new();
    // merge_data merges compounds key by key, so "no disk" is a string, not an empty compound
    c.insert(DISK.into(), stack.and_then(|s| s.to_nbt(&*host)).map_or(Tag::String("".into()), Tag::Compound));
    c.insert("dim".into(), Tag::String(dim_of(&*host, level).unwrap_or_default().as_str().into()));
    c.insert("facing".into(), Tag::String(level.block_property(&*host, pos, "facing").unwrap_or_default().as_str().into()));
    let _ = be.merge_data(host, c);
}

/// updateMonitorScreen (outside a machine only).
fn update_screen(host: &mut dyn ServerHost, level: LevelRef, dim: &str, pos: [i32; 3]) {
    if machine_at(dim, pos).is_some() {
        return;
    }
    let d = disk(&*host, level, pos);
    let id = d.as_ref().map(|s| s.item().id(&*host));
    let kind = d.as_ref().and_then(|s| crate::items::tm::stack_move(&*host, s)).and_then(|m| party::move_data(&m)).map(|m| m.kind.to_lowercase());
    set_property(host, level, pos, MONITOR, "screen", &screen_of(id.as_deref(), kind.as_deref()));
}

/// unlockTmForPlayer: syncTMFromMove of the TM's move.
fn unlock(host: &mut dyn ServerHost, player: u128, stack: &ItemStack) {
    let Some(tm) = crate::items::tm::stack_move(&*host, stack).and_then(|m| crate::items::tm::by_move(&m)) else { return };
    crate::items::tm::learn(host, player, &[format!("cobblemon:{}", tm.id)]);
}

/// The way out of the monitor's front: facing.opposite.
fn out(facing: &str) -> [i32; 3] {
    match facing {
        "north" => [0, 0, 1],
        "south" => [0, 0, -1],
        "east" => [-1, 0, 0],
        "west" => [1, 0, 0],
        _ => [0, 0, 0],
    }
}

/// ejectDiskStack: out of the front at 0.6, moving 0.15 that way and 0.05 up (dropItemStack without a facing).
fn eject(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], facing: &str, stack: ItemStack) {
    let d = out(facing);
    if d == [0, 0, 0] {
        drop_at(host, level, center(pos), stack);
        return;
    }
    let at = [pos[0] as f64 + 0.5 + d[0] as f64 * 0.6, pos[1] as f64 + 0.5, pos[2] as f64 + 0.5 + d[2] as f64 * 0.6];
    let _ = level.spawn_item_with_motion(host, at[0], at[1], at[2], stack, [d[0] as f64 * 0.15, 0.05, d[2] as f64 * 0.15], 0);
}

/// Containers.dropItemStack.
/// shortcut: engine-blocked: one item entity with spawn_item's own random motion, not dropItemStack's handfuls and spread; upgrade
/// when the engine exposes Containers.dropItemStack.
fn drop_at(host: &mut dyn ServerHost, level: LevelRef, at: [f64; 3], stack: ItemStack) {
    let _ = level.spawn_item(host, at[0], at[1], at[2], stack, 10);
}

/// dropDisk.
pub(crate) fn drop_disk(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3]) {
    let Some(d) = disk(&*host, level, pos) else { return };
    let facing = level.block_property(&*host, pos, "facing").unwrap_or_default();
    eject(host, level, pos, &facing, d);
    set_disk(host, level, pos, None);
}

fn process(dim: &str, pos: [i32; 3]) -> Option<(bool, u32)> {
    PROCESSES.lock().ok()?.as_ref()?.get(&(dim.to_owned(), pos)).copied()
}

/// MonitorBlock.useItemOn → handleUseItem.
pub(crate) fn use_item(host: &mut dyn ServerHost, ev: &UseItemOnEvent<'_>) -> Option<InteractionResult> {
    let click = ev.click;
    let stack = click.stack?.clone();
    let level = host.level(click.dimension.key().id())?;
    let dim = dim_of(&*host, level)?;
    let pos = click.pos;
    if process(&dim, pos).is_some() {
        return Some(InteractionResult::Fail);
    }
    let id = stack.item().id(&*host);
    let porygon = id == UPGRADE || id == DUBIOUS;
    if !(porygon || id == crate::items::tm::ITEM || is_music(&id)) || machine_at(&dim, pos).is_some() {
        return Some(InteractionResult::TryWithEmptyHand);
    }
    let player = host.player(click.player)?;
    let creative = player.has_infinite_materials(&*host) == Some(true);
    let old = disk(&*host, level, pos);
    if porygon {
        if let Some(old) = old {
            unlock(host, click.player, &old);
            let facing = level.block_property(&*host, pos, "facing").unwrap_or_default();
            eject(host, level, pos, &facing, old);
        }
        set_disk(host, level, pos, None);
        let _ = level.play_sound(host, SND_INSERT, center(pos), SoundSource::Blocks, 1.0, 1.0);
        if !creative {
            consume(host, player, stack);
        }
        // startPorygonProcess.
        if let Ok(mut p) = PROCESSES.lock() {
            p.get_or_insert_with(HashMap::new).insert((dim, pos), (id == DUBIOUS, 0));
        }
        return Some(InteractionResult::Success);
    }
    let mut one = stack.clone();
    let _ = one.set_count(1);
    // A creative player putting in the very same disc changes nothing.
    if creative && old.as_ref().is_some_and(|o| o.to_nbt(&*host) == one.to_nbt(&*host)) {
        return Some(InteractionResult::Success);
    }
    if let Some(old) = old {
        unlock(host, click.player, &old);
        let facing = level.block_property(&*host, pos, "facing").unwrap_or_default();
        eject(host, level, pos, &facing, old);
    }
    set_disk(host, level, pos, Some(&one));
    if !creative {
        consume(host, player, stack);
    }
    unlock(host, click.player, &one);
    update_screen(host, level, &dim, pos);
    Some(InteractionResult::Success)
}

/// handleUseWithoutItem: the disk comes out.
pub(crate) fn use_empty(host: &mut dyn ServerHost, ev: &UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
    let level = host.level(ev.click.dimension.key().id())?;
    let dim = dim_of(&*host, level)?;
    let pos = ev.click.pos;
    if machine_at(&dim, pos).is_some() {
        return None;
    }
    let d = disk(&*host, level, pos)?;
    unlock(host, ev.click.player, &d);
    drop_disk(host, level, pos);
    update_screen(host, level, &dim, pos);
    Some(InteractionResult::Success)
}

/// The server tick: removed monitors' disks and items, then tickPorygon of each lone monitor.
pub(crate) fn tick(host: &mut dyn ServerHost) {
    let drops = std::mem::take(&mut *DROPS.lock().unwrap_or_else(|e| e.into_inner()));
    for (dim, pos, facing, nbt, ejected) in drops {
        let (Some(level), Some(stack)) = (host.level(&dim), ItemStack::from_nbt(&*host, &nbt)) else { continue };
        if ejected {
            eject(host, level, pos, &facing, stack);
        } else {
            drop_at(host, level, [pos[0] as f64, pos[1] as f64, pos[2] as f64], stack);
        }
    }
    let keys: Vec<Key> = PROCESSES.lock().ok().and_then(|p| p.as_ref().map(|m| m.keys().cloned().collect())).unwrap_or_default();
    for (dim, pos) in keys {
        let Some(level) = host.level(&dim) else { continue };
        if !level.is_loaded(&*host, pos) || machine_at(&dim, pos).is_some() {
            continue;
        }
        let Some((dubious, ticks)) = PROCESSES.lock().ok().and_then(|mut p| {
            let e = p.as_mut()?.get_mut(&(dim.clone(), pos))?;
            e.1 += 1;
            Some(*e)
        }) else { continue };
        // updatePorygonScreen.
        let screen = if ticks >= TIME { "off" } else if dubious { "porygon_glitching" } else { "porygon_grid" };
        set_property(host, level, pos, MONITOR, "screen", screen);
        if ticks >= TIME {
            if let Ok(mut p) = PROCESSES.lock() {
                p.as_mut().map(|m| m.remove(&(dim.clone(), pos)));
            }
            complete(host, level, pos, dubious);
        }
    }
}

/// completePorygonProcess.
fn complete(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], dubious: bool) {
    let Some(&[large_smoke, explosion, smoke]) = PARTICLES.get() else { return };
    let facing = level.block_property(&*host, pos, "facing").unwrap_or_default();
    let c = center(pos);
    if !dubious {
        let d = out(&facing);
        let at = [c[0] + d[0] as f64 * 0.6, pos[1] as f64 + 0.7, c[2] + d[2] as f64 * 0.6];
        let _ = level.send_particles(host, &ParticleOptions::simple(large_smoke), None, at, [0.2; 3], 0.05, 10);
        let _ = level.play_sound(host, SND_BREAK, c, SoundSource::Blocks, 1.0, 1.0);
        if let Some(s) = host.block_state_id(&format!("{DAMAGED}[facing={facing}]")) {
            let _ = level.set_block(host, pos, s, mod_api::BlockUpdateFlags::NEIGHBORS | mod_api::BlockUpdateFlags::CLIENTS);
        }
    } else {
        let _ = level.remove_block(host, pos, false);
        let _ = level.send_particles(host, &ParticleOptions::simple(explosion), None, c, [0.0; 3], 0.0, 3);
        let _ = level.send_particles(host, &ParticleOptions::simple(smoke), None, c, [0.5; 3], 0.02, 25);
        let _ = level.play_sound(host, "minecraft:entity.generic.explode", c, SoundSource::Blocks, 1.0, 1.0);
        if let Some(mut iron) = super::stack_of(&*host, "minecraft:iron_ingot") {
            let _ = iron.set_count(party::rand(3) + 1);
            drop_at(host, level, c, iron);
        }
        sculk(host, level, pos);
        let r = 3.0;
        let lo = [pos[0] as f64 - r, pos[1] as f64 - r, pos[2] as f64 - r];
        let hi = [pos[0] as f64 + r, pos[1] as f64 + r, pos[2] as f64 + r];
        for e in level.entities_in(&*host, lo, hi).unwrap_or_default() {
            if host.living(e).is_some() {
                let dmg = if party::rand(2) == 0 { 2.0 } else { 4.0 };
                e.hurt(host, "minecraft:generic", dmg, None, None);
            }
        }
    }
    spawn_porygon(host, level, pos, &facing, dubious);
}

/// The sculk spread: from the monitor, up to 3 steps sideways (and one up or down a step), a vein on every sturdy face.
fn sculk(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3]) {
    // Direction.entries order, and the face property each names.
    const DIRS: [([i32; 3], &str, BlockFace); 6] = [
        ([0, -1, 0], "down", BlockFace::Up),
        ([0, 1, 0], "up", BlockFace::Down),
        ([0, 0, -1], "north", BlockFace::South),
        ([0, 0, 1], "south", BlockFace::North),
        ([-1, 0, 0], "west", BlockFace::East),
        ([1, 0, 0], "east", BlockFace::West),
    ];
    let mut visited = HashSet::from([pos]);
    let mut queue = VecDeque::from([(pos, 0)]);
    while let Some((cur, dist)) = queue.pop_front() {
        if dist >= 3 {
            continue;
        }
        // Direction.Plane.HORIZONTAL: north, east, south, west.
        for h in [[0, 0, -1], [1, 0, 0], [0, 0, 1], [-1, 0, 0]] {
            let n = add(cur, h);
            for target in [add(n, [0, 1, 0]), n, add(n, [0, -1, 0])] {
                if visited.contains(&target) {
                    continue;
                }
                let Some(state) = level.block_state(&*host, target) else { continue };
                let text = host.block_state_string(state).unwrap_or_default();
                let vein = text.starts_with("minecraft:sculk_vein");
                let air = matches!(text.as_str(), "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air");
                if !(vein || air || host.block_in_tag(state.block(), "minecraft:replaceable") == Some(true)) {
                    continue;
                }
                let mut faces: Vec<(&str, bool)> = DIRS.iter().map(|(_, n, _)| (*n, vein && text.contains(&format!("{n}=true")))).collect();
                let mut placed = false;
                for (i, (d, _, face)) in DIRS.iter().enumerate() {
                    if level.block_face_sturdy(&*host, add(target, *d), *face, SupportType::Full) == Some(true) {
                        faces[i].1 = true;
                        placed = true;
                    }
                }
                if !placed {
                    continue;
                }
                let water = vein && text.contains("waterlogged=true");
                let props: Vec<String> = faces.iter().map(|(n, b)| format!("{n}={b}")).collect();
                if let Some(s) = host.block_state_id(&format!("minecraft:sculk_vein[{},waterlogged={water}]", props.join(","))) {
                    let _ = level.set_block(host, target, s, mod_api::BlockUpdateFlags::NEIGHBORS | mod_api::BlockUpdateFlags::CLIENTS);
                }
                visited.insert(target);
                queue.push_back((target, dist + 1));
                break;
            }
        }
    }
}

/// spawnPorygon: Up-Grade → porygon2 (20%, level 25) or porygon (20); Dubious Disc → porygon-z (50%, level 35) or none.
fn spawn_porygon(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], facing: &str, dubious: bool) {
    let roll = party::rand(1 << 24) as f32 / (1 << 24) as f32;
    let (species, lvl) = match (dubious, roll) {
        (false, r) if r < 0.2 => ("porygon2", 25),
        (false, _) => ("porygon", 20),
        (true, r) if r < 0.5 => ("porygonz", 35),
        _ => return,
    };
    let c = crate::config::get();
    let alpha = party::rand(c.monitorAlphaRate.max(1) as u32) == 0;
    let shiny = party::rand(c.monitorShinyRate.max(1) as u32) == 0;
    let Some(p) = party::parse_properties(&format!("{species} lvl={lvl} alpha={alpha} shiny={shiny}")) else {
        eprintln!("[cobblemon] monitor: no properties for {species}");
        return;
    };
    let dir = out(facing);
    let front = add(pos, dir);
    let Some(e) = level.spawn_mob(host, &format!("cobblemon:{}", p.species), [front[0] as f64 + 0.5, front[1] as f64, front[2] as f64 + 0.5], SpawnReason::Triggered) else {
        eprintln!("[cobblemon] monitor: {species} not spawned");
        return;
    };
    party::entity_save(host, e.id(), &p);
    // getDimensions(STANDING), from the spawned entity's own box.
    let size = e.bounding_box(&*host).map_or([0.6, 0.6], |[lo, hi]| [hi[0] - lo[0], hi[1] - lo[1]]);
    match safe_spawn(pos, dir, |p| suffocates(&*host, level, p, size)) {
        Some(at) => _ = e.teleport_to(host, [at[0] as f64 + 0.5, at[1] as f64, at[2] as f64 + 0.5], None),
        None => _ = e.discard(host),
    }
}

/// findSafeSpawnPos: the spots 1 and 2 ahead (and as far to either side), nearest first, each at y 0, +1, -1, +2, -2.
fn safe_spawn(origin: [i32; 3], fwd: [i32; 3], blocked: impl Fn([i32; 3]) -> bool) -> Option<[i32; 3]> {
    let right = [-fwd[2], 0, fwd[0]];
    let mut cand = vec![];
    for f in 1..=2 {
        for s in -f..=f {
            cand.push([origin[0] + fwd[0] * f + right[0] * s, origin[1], origin[2] + fwd[2] * f + right[2] * s]);
        }
    }
    cand.sort_by_key(|p| (p[0] - origin[0]).pow(2) + (p[2] - origin[2]).pow(2));
    cand.into_iter().flat_map(|p| [0, 1, -1, 2, -2].map(|dy| add(p, [0, dy, 0]))).find(|p| !blocked(*p))
}

/// collidesWithSuffocatingBlock of a `size` (width, height) box standing at the middle of `p`'s floor.
/// shortcut: engine-blocked: a suffocating block is taken as a redstone conductor (both are a full collision cube by default, glass
/// and leaves neither); use BlockState.isSuffocating when the engine exposes it.
fn suffocates(host: &dyn ServerHost, level: LevelRef, p: [i32; 3], [w, h]: [f64; 2]) -> bool {
    let b = [p[0] as f64 + 0.5 - w / 2.0, p[1] as f64, p[2] as f64 + 0.5 - w / 2.0, p[0] as f64 + 0.5 + w / 2.0, p[1] as f64 + h, p[2] as f64 + 0.5 + w / 2.0];
    let cells = |lo: f64, hi: f64| lo.floor() as i32..=(hi - 1e-7).floor() as i32;
    for x in cells(b[0], b[3]) {
        for y in cells(b[1], b[4]) {
            for z in cells(b[2], b[5]) {
                if level.is_redstone_conductor(host, [x, y, z]) != Some(true) {
                    continue;
                }
                let cell = [b[0].max(x as f64), b[1].max(y as f64), b[2].max(z as f64), b[3].min(x as f64 + 1.0), b[4].min(y as f64 + 1.0), b[5].min(z as f64 + 1.0)];
                if level.has_collisions(host, cell) == Some(true) {
                    return true;
                }
            }
        }
    }
    false
}

struct Monitor;

#[mod_api::horizon_part]
impl BlockPart for Monitor {}

#[mod_api::horizon_part]
impl BlockEntityPart for Monitor {
    /// MonitorBlock.onRemove (dropDisk) and setRemoved (the process's item at the block), done on the next tick.
    fn pre_remove_side_effects(&self, _: &mut dyn mod_api::LevelRandomHost, ev: &mut PreRemoveSideEffectsEvent<'_>) {
        let nbt = &ev.entity.nbt;
        let text = |k: &str| match nbt.get(&k.into()) {
            Some(Tag::String(s)) => s.to_string_lossy().to_string(),
            _ => String::new(),
        };
        let (dim, facing) = (text("dim"), text("facing"));
        let pos = [ev.pos.x, ev.pos.y, ev.pos.z];
        let mut drops = DROPS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(Tag::Compound(c)) = nbt.get(&DISK.into()).filter(|t| matches!(t, Tag::Compound(c) if !c.is_empty())) {
            drops.push((dim.clone(), pos, facing.clone(), c.clone(), true));
        }
        let gone = PROCESSES.lock().ok().and_then(|mut p| p.as_mut()?.remove(&(dim.clone(), pos)));
        if let Some((dubious, _)) = gone {
            let mut c = Compound::new();
            c.insert("id".into(), Tag::String((if dubious { DUBIOUS } else { UPGRADE }).into()));
            c.insert("count".into(), Tag::Int(1));
            drops.push((dim, pos, facing, c, false));
        }
    }

    fn block_entity_client_ticks(&self, _: &dyn ClientHost, ev: &mut mod_api::BlockEntityClientTicksEvent<'_>) {
        ev.ticks |= ev.block == MONITOR;
    }

    /// The process's loop (MONITOR_LOADING or MONITOR_GLITCHING, volume 0.6) while the screen shows it.
    fn block_entity_client_tick(&self, host: &mut dyn ClientHost, ev: &mut mod_api::BlockEntityClientTickEvent<'_>) {
        crate::sound::block_ticked(ev.pos);
        let s = host.block_state_string(ev.state).unwrap_or_default();
        for (screen, id) in [("screen=porygon_grid", SND_LOADING), ("screen=porygon_glitching", SND_GLITCHING)] {
            if !s.contains(screen) {
                crate::sound::block_stop(&*host, ev.pos, id);
            } else if !crate::sound::block_active(&*host, ev.pos, id) {
                crate::sound::block_play(&*host, ev.pos, id, 0.6, 1.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screens_and_spawn_order() {
        assert_eq!(screen_of(None, None), "off");
        assert_eq!(screen_of(Some("minecraft:music_disc_pigstep"), None), "music");
        assert_eq!(screen_of(Some("cobblemon:technical_machine"), Some("fire")), "tm_fire");
        assert_eq!(screen_of(Some("cobblemon:technical_machine"), Some("normal")), "tm_normal");
        assert_eq!(screen_of(Some("cobblemon:technical_machine"), None), "tm_normal");
        // Facing north: out is south (+z); the spot straight ahead first, then its sides, then 2 ahead.
        assert_eq!(safe_spawn([0, 0, 0], out("north"), |_| false), Some([0, 0, 1]));
        assert_eq!(safe_spawn([0, 0, 0], out("north"), |p| p == [0, 0, 1]), Some([0, 1, 1]));
        let all_y = |p: [i32; 3]| p[0] == 0 && p[2] == 1;
        assert_eq!(safe_spawn([0, 0, 0], [0, 0, 1], all_y), Some([1, 0, 1])); // -clockWise (west) first
        assert_eq!(safe_spawn([0, 0, 0], [0, 0, 1], |_| true), None);
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("fossil::monitor::PROCESSES", PROCESSES.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("fossil::monitor::DROPS", DROPS.lock().map_or(0, |g| g.len())));
}
