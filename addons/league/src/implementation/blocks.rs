//! The Trainer Repel Rod and the Trainer Spawner. Their positions are followed by block
//! changes and kept with the world.
use super::api;
use mod_api::{
    AttachmentCodec, AttachmentType, BlockPart, BlockUpdateFlags, Compound, Flow, Hand, Holder, HostBlockStates, HostSide, InteractionResult,
    LevelSide, OnBlockStateChangeEvent, Registrar, RightClickBlockEvent, ServerHost, Tag, Text,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

const ROD: &str = "cobblemon_league:trainer_repel_rod";
const SPAWNER: &str = "cobblemon_league:trainer_spawner";
/// The rod keeps the 7×7 chunks around it free of wandering trainers.
const CHUNKS: i32 = 3;
const SLOTS: usize = 6;
type Place = (String, [i32; 3]);

#[derive(Default)]
struct World {
    loaded: bool,
    dirty: bool,
    rods: BTreeSet<Place>,
    /// Rods silenced by redstone.
    off: BTreeSet<Place>,
    spawners: BTreeMap<Place, Vec<String>>,
    /// Changes heard before the saved positions were read.
    early: Vec<(Place, bool, bool)>,
    /// Items of a broken spawner, dropped on the next tick.
    drops: Vec<(Place, Vec<String>)>,
}
static WORLD: Mutex<World> = Mutex::new(World { loaded: false, dirty: false, rods: BTreeSet::new(), off: BTreeSet::new(), spawners: BTreeMap::new(), early: vec![], drops: vec![] });
static SAVED: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon_league",
    name: "trainer_blocks",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: false,
    sync: false,
};

impl World {
    fn change(&mut self, at: Place, spawner: bool, there: bool) {
        if !self.loaded {
            self.early.push((at, spawner, there));
            return;
        }
        self.dirty = true;
        match (spawner, there) {
            (false, true) => drop(self.rods.insert(at)),
            (false, false) => {
                self.rods.remove(&at);
                self.off.remove(&at);
            }
            (true, true) => drop(self.spawners.entry(at).or_default()),
            (true, false) => {
                if let Some(items) = self.spawners.remove(&at).filter(|i| !i.is_empty()) {
                    self.drops.push((at, items));
                }
            }
        }
    }
    fn save(&self) -> Compound {
        let mut c = Compound::new();
        c.insert("rods".into(), Tag::List(self.rods.iter().map(|p| Tag::String(text(p).as_str().into())).collect()));
        let mut s = Compound::new();
        for (p, items) in &self.spawners {
            s.insert(text(p).as_str().into(), Tag::String(items.join(",").as_str().into()));
        }
        c.insert("spawners".into(), Tag::Compound(s));
        c
    }
    fn load(&mut self, c: &Compound) {
        self.loaded = true;
        if let Some(Tag::List(l)) = c.get(&"rods".into()) {
            self.rods.extend(l.iter().filter_map(|t| if let Tag::String(s) = t { place(&s.to_string_lossy()) } else { None }));
        }
        if let Some(Tag::Compound(s)) = c.get(&"spawners".into()) {
            for (k, v) in s.iter() {
                if let (Some(p), Tag::String(items)) = (place(&k.to_string_lossy()), v) {
                    self.spawners.insert(p, items.to_string_lossy().split(',').filter(|i| !i.is_empty()).map(str::to_string).collect());
                }
            }
        }
        for (at, spawner, there) in std::mem::take(&mut self.early) {
            self.change(at, spawner, there);
        }
    }
    fn repelled(&self, dim: &str, [x, _, z]: [i32; 3]) -> bool {
        self.rods.iter().any(|p| p.0 == dim && ((p.1[0] >> 4) - (x >> 4)).abs() <= CHUNKS && ((p.1[2] >> 4) - (z >> 4)).abs() <= CHUNKS && !self.off.contains(p))
    }
}

pub(super) fn text((dim, [x, y, z]): &Place) -> String {
    format!("{dim} {x} {y} {z}")
}
fn place(s: &str) -> Option<Place> {
    let mut it = s.rsplitn(4, ' ');
    let (z, y, x) = (it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?.parse().ok()?);
    Some((it.next()?.to_string(), [x, y, z]))
}

struct Tracked;
#[mod_api::horizon_part]
impl BlockPart for Tracked {
    fn on_block_state_change(&self, side: LevelSide, ev: &mut OnBlockStateChangeEvent) {
        let LevelSide::Server(level) = side else { return };
        if ev.predicted {
            return;
        }
        let (new, old) = (level.state_block(ev.new), level.state_block(ev.old));
        for (id, spawner) in [(ROD, false), (SPAWNER, true)] {
            let (is, was) = (new == Some(id), old == Some(id));
            if is != was {
                WORLD.lock().unwrap().change((ev.dimension.key().id().to_string(), [ev.pos.x, ev.pos.y, ev.pos.z]), spawner, is);
            }
        }
    }
}

pub(crate) fn register(r: &mut dyn Registrar) {
    for id in [ROD, SPAWNER] {
        let key = r.block_key(id);
        r.block_part(key, Tracked);
    }
}

pub(super) fn repelled(dim: &str, pos: [i32; 3]) -> bool {
    WORLD.lock().unwrap().repelled(dim, pos)
}

/// The spawner's block state, read as text: whether a property has this value.
fn has(state: &str, property: &str) -> bool {
    state.contains(property)
}

pub(super) struct Ready {
    pub at: Place,
    pub items: Vec<String>,
    /// Called by redstone: no waiting and no chance roll.
    pub forced: bool,
}

/// Loads and saves the positions, returns what broken spawners held and updates redstone.
pub(super) fn tick(host: &mut dyn ServerHost, now: u64) -> Vec<Ready> {
    let drops = {
        let mut w = WORLD.lock().unwrap();
        if !w.loaded {
            let Ok(saved) = SAVED.get_existing(&mut *host, Holder::Level) else { return vec![] };
            w.load(&saved.unwrap_or_default());
        }
        if w.dirty && SAVED.set(&mut *host, Holder::Level, w.save()).is_ok() {
            w.dirty = false;
        }
        std::mem::take(&mut w.drops)
    };
    for ((dim, [x, y, z]), items) in drops {
        for id in items {
            let stack = mod_api::Identifier::parse(&id).ok().and_then(|i| host.item_key(&i)).and_then(|k| mod_api::ItemStack::new(k, 1));
            if let (Some(stack), Some(level)) = (stack, host.level(&dim)) {
                let _ = level.spawn_item(host, x as f64 + 0.5, y as f64 + 0.5, z as f64 + 0.5, stack, 10);
            }
        }
    }
    if now % 20 != 0 {
        return vec![];
    }
    let (rods, spawners) = {
        let w = WORLD.lock().unwrap();
        (w.rods.iter().cloned().collect::<Vec<_>>(), w.spawners.clone())
    };
    for at in rods {
        if let Some((_, powered)) = power(host, &at) {
            let mut w = WORLD.lock().unwrap();
            if powered { w.off.insert(at); } else { w.off.remove(&at); }
        }
    }
    let mut ready = vec![];
    for (at, items) in spawners {
        let Some((state, powered)) = power(host, &at) else { continue };
        let inverted = has(&state, "inverted=true");
        if items.is_empty() || inverted && powered {
            continue;
        }
        ready.push(Ready { at, items, forced: powered });
    }
    ready
}

/// The block's state and whether it has redstone power, also shown on the block.
fn power(host: &mut dyn ServerHost, (dim, pos): &Place) -> Option<(String, bool)> {
    let level = host.level(dim)?;
    if !level.is_loaded(&*host, *pos) {
        return None;
    }
    let state = host.block_state_string(level.block_state(&*host, *pos)?)?.to_string();
    if !state.starts_with("cobblemon_league:trainer_") {
        return None;
    }
    let powered = level.has_neighbor_signal(&*host, *pos);
    let (from, to) = if powered { ("powered=false", "powered=true") } else { ("powered=true", "powered=false") };
    if has(&state, from) {
        if let Some(new) = host.block_state_id(&state.replace(from, to)) {
            let _ = level.set_block(host, *pos, new, BlockUpdateFlags::CLIENTS);
        }
    }
    Some((state, powered))
}

/// An item goes in; an empty hand while sneaking takes the last one back.
pub(crate) fn click(side: HostSide<'_>, ev: &mut RightClickBlockEvent<'_>) -> Flow {
    if ev.click.hand != Hand::Main {
        return Flow::Continue;
    }
    let dim = ev.click.dimension.key().id().to_string();
    let pos = ev.click.pos;
    let on_spawner = |host: &dyn mod_api::Host, level: Option<mod_api::LevelRef>| {
        level.and_then(|l| l.block_state(host, pos)).and_then(|s| host.block_state_string(s).map(|s| s.to_string())).filter(|s| s.starts_with(SPAWNER))
    };
    match side {
        HostSide::Client(host) => {
            let level = host.local_player().and_then(|p| p.level(&*host));
            if on_spawner(&*host, level).is_none() {
                return Flow::Continue;
            }
        }
        HostSide::Server(host) => {
            let level = host.level(&dim);
            let Some(state) = on_spawner(&*host, level) else { return Flow::Continue };
            let Some(p) = host.player(ev.click.player) else { return Flow::Continue };
            let creative = p.is_creative(&*host) == Some(true);
            let at = (dim, pos);
            let held = ev.click.stack.filter(|s| s.count() > 0).map(|s| s.item().id(&*host).to_string());
            let mut items = WORLD.lock().unwrap().spawners.get(&at).cloned().unwrap_or_default();
            let reply = if has(&state, "locked=true") && !creative {
                super::league::tr("spawner_locked", vec![])
            } else if let Some(id) = held {
                if !super::world::signature(&id) {
                    super::league::tr("spawner_item", vec![])
                } else if items.contains(&id) || items.len() >= SLOTS {
                    super::league::tr("spawner_full", vec![])
                } else {
                    if !creative && !take(host, ev.click.player, &id) {
                        return Flow::Continue;
                    }
                    items.push(id);
                    store(at, &items);
                    list(host, &items)
                }
            } else if p.entity().is_crouching(&*host) == Some(true) && !items.is_empty() {
                let id = items.pop().unwrap_or_default();
                store(at, &items);
                let stack = mod_api::Identifier::parse(&id).ok().and_then(|i| host.item_key(&i)).and_then(|k| mod_api::ItemStack::new(k, 1));
                if let Some(stack) = stack.filter(|_| !creative) {
                    let _ = p.give_stack(host, stack);
                }
                list(host, &items)
            } else {
                list(host, &items)
            };
            let _ = p.action_bar(host, reply);
        }
    }
    *ev.cancellation_result = InteractionResult::Success;
    Flow::Cancel
}

fn store(at: Place, items: &[String]) {
    let mut w = WORLD.lock().unwrap();
    w.spawners.insert(at, items.to_vec());
    w.dirty = true;
}
fn list(host: &dyn ServerHost, items: &[String]) -> Text {
    if items.is_empty() {
        return super::league::tr("spawner_empty", vec![]);
    }
    let mut names = Text::literal("");
    for (i, id) in items.iter().enumerate() {
        names = names.append(Text::literal(if i > 0 { ", " } else { "" })).append(api::item_name(host, id));
    }
    super::league::tr("spawner_items", vec![names])
}
/// One plain item from the hand.
fn take(host: &mut dyn ServerHost, player: u128, id: &str) -> bool {
    let Some(p) = host.player(player) else { return false };
    let Some((slot, stack)) = p.inventory_slots(&*host).unwrap_or_default().into_iter().find(|(i, s)| *i < 36 && s.item().id(&*host).to_string() == id) else { return false };
    let rest = if stack.count() > 1 {
        let mut left = stack.clone();
        left.set_count(stack.count() - 1);
        Some(left)
    } else {
        None
    };
    p.set_inventory_slot(host, slot, rest).is_ok()
}

pub(crate) fn stop(host: &mut dyn ServerHost) {
    tick(host, 1);
    *WORLD.lock().unwrap() = World::default();
}

#[test]
fn rods_cover_seven_chunks_and_redstone_silences_them() {
    let mut w = World::default();
    let rod = ("a".to_string(), [8, 64, 8]);
    w.change(rod.clone(), false, true);
    assert!(!w.repelled("a", [8, 0, 8]));
    w.load(&Compound::new());
    for (x, covered) in [(8, true), (63, true), (64, false), (-48, true), (-49, false)] {
        assert_eq!(w.repelled("a", [x, 0, 8]), covered, "{x}");
    }
    assert!(!w.repelled("b", [8, 0, 8]));
    w.off.insert(rod.clone());
    assert!(!w.repelled("a", [8, 0, 8]));
    w.change(rod, false, false);
    assert!(w.off.is_empty() && w.rods.is_empty());
}

#[test]
fn spawners_keep_items_and_return_them_when_broken() {
    let mut w = World { loaded: true, ..Default::default() };
    let at = ("minecraft:overworld".to_string(), [-1, 70, 5]);
    w.change(at.clone(), true, true);
    w.spawners.get_mut(&at).unwrap().extend(["minecraft:book".to_string(), "minecraft:bone".into()]);
    let mut back = World::default();
    back.load(&w.save());
    assert_eq!(back.spawners, w.spawners);
    back.change(at.clone(), true, false);
    assert_eq!(back.drops, vec![(at, vec!["minecraft:book".to_string(), "minecraft:bone".into()])]);
}
