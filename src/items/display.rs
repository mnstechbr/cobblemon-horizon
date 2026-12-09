//! Item-holding blocks: the Display Case (DisplayCaseBlock, DisplayCaseBlockEntity, DisplayCaseRenderer), the Disc
//! Shelf (DiscShelfBlock, DiscShelfBlockEntity, DiscShelfBlockEntityRenderer, NoteBlockMixin) and Cobblemon's Lectern
//! that holds a Pokédex (LecternBlock, LecternBlockEntity, LecternBlockMixin, LecternBlockEntityRenderer).
//! Each keeps its items in a mod container; the block entity's tick copies what the renderer and comparators need
//! into the saved data (`view`) and the SIGNALS table, since those hooks cannot read the container.
use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::{
    AnalogOutputEvent, BlockEntityPart, BlockEntitySubmitEvent, BlockEntityTickEvent, BlockEntityTickReply, BlockEntityTicksEvent,
    BlockEntityUpdateTagEvent, BlockPart, BlockSignalEvent, BlockState, BlockUpdateFlags, ClientHost, Compound, Flow, HasAnalogOutputEvent,
    Host, HostSide, HostTransaction, IPayloadContext, IPayloadHandler, InteractionResult, IsSignalSourceEvent, ItemDisplayContext,
    ItemPart, ItemStack, LevelHost, LevelRef, LightEmissionEvent, ModContainer, NoteBlockPlayEvent, PayloadBytes, PayloadHandleError, PayloadId,
    PlayerRef, Registrar, ServerHost, SoundSource, StateForPlacementEvent, Tag, UseItemOnEvent, UseOnEvent, UseWithoutItemEvent,
};

pub const DISPLAY_CASE: &str = "cobblemon:display_case";
pub const DISC_SHELF: &str = "cobblemon:disc_shelf";
pub const LECTERN: &str = "cobblemon:lectern";
/// Server to client: open the Pokédex of this colour (PokedexUIPacket from a lectern).
pub const LECTERN_OPEN: &str = "cobblemon:lectern_pokedex";
const SHELF_SLOTS: usize = 14;

/// Comparator output by (dimension, pos), kept by the block entities' ticks (analog_output has only a LevelHost).
static SIGNALS: Mutex<Option<HashMap<(String, [i32; 3]), i32>>> = Mutex::new(None);
/// Disc shelves' filled slots (bit per slot) by (dimension, pos), for the note block hook.
static SHELVES: Mutex<Option<HashMap<(String, [i32; 3]), u16>>> = Mutex::new(None);
/// Note block pulses heard over a shelf this tick: (dimension, note block pos, sound, filled slots).
static PULSES: Mutex<Vec<(String, [i32; 3], &'static str, u16)>> = Mutex::new(Vec::new());
/// The Pokédex colour and lectern position a lectern asked the client to open.
static OPEN: Mutex<Option<String>> = Mutex::new(None);
/// Client to server: the Pokédex read at this lectern closed (AdjustBlockEntityViewerCountPacket, increment false).
pub const LECTERN_CLOSE: &str = "cobblemon:lectern_close";
/// Viewer count changes waiting for the lectern's tick: (player uuid, lectern pos, +1 open or -1 close).
static VIEWERS: Mutex<Vec<(u128, [i32; 3], i32)>> = Mutex::new(Vec::new());
/// The lectern whose Pokédex this client has open.
static READING: Mutex<Option<[i32; 3]>> = Mutex::new(None);

pub(crate) fn register(r: &mut dyn Registrar) {
    for (id, slots, faces, part) in [
        // getSlotsForFace: the one slot from every side; canTakeItemThroughFace only from below.
        (DISPLAY_CASE, 1usize, true, 0u8),
        (DISC_SHELF, SHELF_SLOTS, true, 1),
        // LecternBlockEntity is no Container: hoppers reach nothing, the Pokédex drops when the block goes.
        (LECTERN, 1, false, 2),
    ] {
        let be = r.block_entity_type(id).blocks(&[id]).build();
        let res = match part {
            0 => r.block_entity_part(&be, CaseEntity),
            1 => r.block_entity_part(&be, ShelfEntity),
            _ => r.block_entity_part(&be, LecternEntity),
        };
        if let Err(e) = res {
            eprintln!("[cobblemon] {id} block entity: {e}");
        }
        let block = r.block_key(id);
        match part {
            0 => r.block_part(block, CaseBlock),
            1 => r.block_part(block, ShelfBlock),
            _ => r.block_part(block, LecternBlock),
        }
        let all: Vec<usize> = if faces { (0..slots).collect() } else { vec![] };
        // Hoppers go through getMaxStackSize 1 and each block's canPlaceItem(ThroughFace) / canTakeItemThroughFace.
        let rules = |place, take| super::hopper::Rules { slots, max: 1, place, take };
        match part {
            0 => super::hopper::register(r, &be, rules(|_, _, _, _, _| true, |_, side| side == Some(mod_api::Direction::Down))),
            1 => super::hopper::register(r, &be, rules(|host, _, _, _, res| shelf_valid(&*host, res.as_stack()), |_, _| true)),
            _ => {}
        }
        r.block_container(&block, ModContainer {
            slots,
            faces: std::array::from_fn(|_| all.clone()),
            inputs: all.clone(),
            outputs: all.clone(),
            menu: None,
        });
    }
    for c in crate::pokedex::client::COLORS {
        let item = r.item_key(&format!("cobblemon:pokedex_{c}"));
        r.item_part(item, PokedexOnLectern);
    }
}

// ---- shared ---------------------------------------------------------------------------------------------------

fn centre(pos: [i32; 3], dy: f64) -> [f64; 3] {
    [pos[0] as f64 + 0.5, pos[1] as f64 + dy, pos[2] as f64 + 0.5]
}

fn str_of(nbt: &Compound, key: &str) -> Option<String> {
    match nbt.get(&key.into()) {
        Some(Tag::String(s)) => Some(s.to_string_lossy().to_string()),
        _ => None,
    }
}

fn dim_of(host: &dyn Host, level: LevelRef) -> String {
    level.dimension().id(host).unwrap_or_default()
}

/// The level of a block entity during its tick: the one saved at its first use, else the first level whose block at
/// `pos` is `block` (the entity is out of the world during its tick, so it cannot be asked).
fn level_of(host: &dyn ServerHost, nbt: &Compound, pos: [i32; 3], block: &str) -> Option<LevelRef> {
    if let Some(level) = str_of(nbt, "dim").and_then(|d| host.level(&d)) {
        return Some(level);
    }
    let prefix = format!("{block}[");
    host.levels().list_levels().into_iter().find(|l| {
        l.block_state(host, pos).and_then(|s| host.block_state_string(s)).is_some_and(|s| s.starts_with(&prefix) || s == block)
    })
}

/// The state at `pos` with these properties changed, written with UPDATE_ALL.
fn set_props(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], block: Option<&str>, changes: &[(&str, &str)]) -> bool {
    let Some(state) = level.block_state(&*host, pos) else { return false };
    let Some(s) = host.block_state_string(state) else { return false };
    let (old, props) = s.trim_end_matches(']').split_once('[').unwrap_or((s.as_str(), ""));
    let mut out: Vec<String> = props.split(',').filter(|kv| !kv.is_empty()).map(str::to_owned).collect();
    for (k, v) in changes {
        match out.iter_mut().find(|kv| kv.split('=').next() == Some(*k)) {
            Some(kv) => *kv = format!("{k}={v}"),
            None => out.push(format!("{k}={v}")),
        }
    }
    let id = format!("{}[{}]", block.unwrap_or(old), out.join(","));
    match host.block_state_id(&id) {
        Some(new) => level.set_block(host, pos, new, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS).unwrap_or(false),
        None => false,
    }
}

fn set_slot(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], slot: u32, stack: Option<ItemStack>) -> bool {
    let Some(entity) = host.block_entity(level, pos) else { return false };
    let dim = dim_of(&*host, level);
    let mut tag = Compound::new();
    tag.insert("dim".into(), Tag::String(dim.as_str().into()));
    let _ = entity.merge_data(host, tag);
    host.transaction(|host, tx| entity.set_item_slot(host, tx, slot, stack)).unwrap_or(false)
}

fn get_slot(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3], slot: u32) -> Option<ItemStack> {
    host.block_entity(level, pos)?.item_slot(host, slot).ok().flatten()
}

fn one(stack: &ItemStack) -> ItemStack {
    let mut s = stack.clone();
    let _ = s.set_count(1);
    s
}

/// The tick's copy of the items: `view` (each slot's stack, an empty compound when empty) and a signature so an
/// unchanged container costs nothing. Extra items past one per slot are dropped at the block.
fn refresh(host: &mut dyn ServerHost, ev: &mut BlockEntityTickEvent<'_>, block: &str, signal: impl Fn(&dyn Host, &[Option<ItemStack>]) -> i32) {
    let pos = ev.pos;
    let Some(level) = level_of(&*host, &ev.entity.nbt, pos, block) else { return };
    let dim = dim_of(&*host, level);
    let mut extra = vec![];
    for slot in ev.entity.items.iter_mut() {
        if let Some(s) = slot.as_mut() {
            if s.count() > 1 {
                let mut rest = s.clone();
                let _ = rest.set_count(s.count() - 1);
                let _ = s.set_count(1);
                extra.push(rest);
            }
        }
    }
    let sig: String = ev.entity.items.iter().map(|s| s.as_ref().map(|s| s.item().id(&*host)).unwrap_or_default()).collect::<Vec<_>>().join(",");
    let filled = ev.entity.items.iter().enumerate().fold(0u16, |m, (i, s)| if s.is_some() { m | (1 << i) } else { m });
    let out = signal(&*host, &ev.entity.items);
    SIGNALS.lock().unwrap().get_or_insert_with(HashMap::new).insert((dim.clone(), pos), out);
    if block == DISC_SHELF {
        SHELVES.lock().unwrap().get_or_insert_with(HashMap::new).insert((dim.clone(), pos), filled);
    }
    for rest in extra {
        let c = centre(pos, 0.5);
        let _ = level.spawn_item(host, c[0], c[1], c[2], rest, 10);
    }
    if str_of(&ev.entity.nbt, "sig").as_deref() == Some(sig.as_str()) && str_of(&ev.entity.nbt, "dim").is_some() {
        *ev.reply = BlockEntityTickReply::Unchanged;
        return;
    }
    let view: Vec<Tag> = ev.entity.items.iter().map(|s| Tag::Compound(s.as_ref().and_then(|s| s.to_nbt(&*host)).unwrap_or_default())).collect();
    let tex: Vec<Tag> = ev.entity.items.iter().map(|s| Tag::String(s.as_ref().map(|s| shelf_texture(&*host, s)).unwrap_or_default().as_str().into())).collect();
    let nbt = &mut ev.entity.nbt;
    nbt.insert("sig".into(), Tag::String(sig.as_str().into()));
    nbt.insert("dim".into(), Tag::String(dim.as_str().into()));
    nbt.insert("view".into(), Tag::List(view));
    if block == DISC_SHELF {
        nbt.insert("tex".into(), Tag::List(tex));
    }
    host.block_entity_sync(pos);
    // updateNeighbourForOutputSignal: comparators read the new count.
    if let Some(state) = level.block_state(&*host, pos) {
        let _ = level.update_neighbors(host, pos, state, mod_api::NeighbourUpdate::Neighbours);
    }
}

fn update_tag(ev: &mut BlockEntityUpdateTagEvent<'_>) -> Option<Compound> {
    let mut tag = Compound::new();
    for key in ["view", "tex", "dim"] {
        if let Some(v) = ev.entity.nbt.get(&key.into()) {
            tag.insert(key.into(), v.clone());
        }
    }
    Some(tag)
}

fn view(host: &dyn ClientHost, nbt: &Compound) -> Vec<Option<ItemStack>> {
    match nbt.get(&"view".into()) {
        Some(Tag::List(l)) => l
            .iter()
            .map(|t| match t {
                Tag::Compound(c) if !c.is_empty() => ItemStack::from_nbt(host, c),
                _ => None,
            })
            .collect(),
        _ => vec![],
    }
}

fn signal_at(dim: &str, pos: [i32; 3]) -> i32 {
    SIGNALS.lock().unwrap().as_ref().and_then(|m| m.get(&(dim.to_owned(), pos)).copied()).unwrap_or(0)
}

fn prop(state: &str, name: &str) -> String {
    state.split(['[', ',', ']']).find_map(|kv| kv.strip_prefix(name)?.strip_prefix('=').map(str::to_owned)).unwrap_or_default()
}

/// Direction.toYRot.
fn y_rot(dir: &str) -> f32 {
    match dir {
        "south" => 0.0,
        "west" => 90.0,
        "north" => 180.0,
        _ => 270.0,
    }
}

fn opposite(dir: &str) -> &'static str {
    match dir {
        "north" => "south",
        "south" => "north",
        "west" => "east",
        _ => "west",
    }
}

/// Direction.fromYRot(yaw): the way the player looks.
fn looking(yaw: f32) -> &'static str {
    match ((yaw / 90.0 + 0.5).floor() as i32) & 3 {
        0 => "south",
        1 => "west",
        2 => "north",
        _ => "east",
    }
}

fn face_dir(face: [i32; 3]) -> Option<&'static str> {
    match face {
        [0, 0, -1] => Some("north"),
        [0, 0, 1] => Some("south"),
        [-1, 0, 0] => Some("west"),
        [1, 0, 0] => Some("east"),
        _ => None,
    }
}

fn in_tag(host: &dyn Host, item: &str, tag: &str) -> bool {
    crate::cooking::host_fits(host)(item, &format!("#{tag}"))
}

fn infinite(host: &dyn ServerHost, player: PlayerRef) -> bool {
    player.has_infinite_materials(host) == Some(true)
}

// ---- Display Case ---------------------------------------------------------------------------------------------

struct CaseBlock;

#[mod_api::horizon_part]
impl BlockPart for CaseBlock {
    /// getStateForPlacement: FACING and ITEM_DIRECTION the first horizontal way the placer looks (it survives
    /// anywhere).
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let dir = looking(ev.context.yaw);
        Some(level.state_with_property(ev.state, "facing", dir).and_then(|s| level.state_with_property(s, "item_facing", dir)))
    }

    /// useWithoutItem: DisplayCaseBlockEntity.updateItem with the main hand; a success on a side turns the item to
    /// face the clicker.
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let level = host.level(click.dimension.key().id())?;
        let player = host.player(click.player)?;
        let living = host.living(player.entity())?;
        let pos = click.pos;
        let held = living.hand_item(&*host, mod_api::Hand::Main);
        let case = get_slot(&*host, level, pos, 0);
        let same = match (&held, &case) {
            (None, None) => true,
            (Some(h), Some(c)) => h.item() == c.item(),
            _ => false,
        };
        let result = if same {
            if held.is_some() { InteractionResult::Success } else { InteractionResult::Fail }
        } else {
            match (held, case) {
                // Empty hand, full case: the item to the hand (kept in the case's place in creative).
                (None, Some(c)) => {
                    if player.is_creative(&*host) != Some(true) {
                        let _ = living.set_hand_item(host, mod_api::Hand::Main, Some(c));
                    }
                    set_case(host, level, pos, None);
                    InteractionResult::Success
                }
                // Empty case: one of the held stack goes in.
                (Some(h), None) => {
                    set_case(host, level, pos, Some(one(&h)));
                    if !infinite(&*host, player) {
                        let _ = living.set_hand_item(host, mod_api::Hand::Main, h.shrink(1));
                    }
                    InteractionResult::Success
                }
                // Both: swap one for the case's item.
                (Some(h), Some(c)) => {
                    set_case(host, level, pos, Some(one(&h)));
                    if !infinite(&*host, player) {
                        let _ = living.set_hand_item(host, mod_api::Hand::Main, h.shrink(1));
                        let _ = player.give_stack(host, c);
                    }
                    InteractionResult::Success
                }
                (None, None) => InteractionResult::Fail,
            }
        };
        if matches!(result, InteractionResult::Success) {
            if let Some(dir) = face_dir(click.hit.face) {
                set_props(host, level, pos, None, &[("item_facing", opposite(dir))]);
            }
        }
        Some(result)
    }

    fn has_analog_output(&self, level: &dyn LevelHost, ev: &mut HasAnalogOutputEvent) {
        if level.state_block(ev.state) == Some(DISPLAY_CASE) {
            ev.output = true;
        }
    }

    fn analog_output(&self, level: &dyn LevelHost, ev: &mut AnalogOutputEvent) {
        if level.state_block(ev.state) == Some(DISPLAY_CASE) {
            ev.output = signal_at(ev.dimension.key().id(), [ev.pos.x, ev.pos.y, ev.pos.z]);
        }
    }
}

/// setCaseStack: one item, the add or remove sound.
fn set_case(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], stack: Option<ItemStack>) {
    let sound = if stack.is_some() { "cobblemon:block.display_case.add_item" } else { "cobblemon:block.display_case.remove_item" };
    set_slot(host, level, pos, 0, stack);
    level.play_sound(host, sound, centre(pos, 0.5), SoundSource::Blocks, 1.0, 1.0);
}

struct CaseEntity;

#[mod_api::horizon_part]
impl BlockPart for CaseEntity {}

#[mod_api::horizon_part]
impl BlockEntityPart for CaseEntity {
    fn block_entity_ticks(&self, _: &dyn Host, ev: &mut BlockEntityTicksEvent<'_>) {
        if ev.block == DISPLAY_CASE {
            ev.ticks = true;
        }
    }

    fn block_entity_tick(&self, host: &mut dyn ServerHost, ev: &mut BlockEntityTickEvent<'_>) {
        // getAnalogOutputSignal: 0 empty, 3 a Poké Ball, 2 a block item, 1 anything else.
        refresh(host, ev, DISPLAY_CASE, |host, items| match items.first().and_then(|s| s.as_ref()) {
            None => 0,
            Some(s) if in_tag(host, &s.item().id(host), "cobblemon:poke_balls") => 3,
            Some(s) if host.item_block(s.item()).is_some() => 2,
            Some(_) => 1,
        });
    }

    fn block_entity_update_tag(&self, ev: &mut BlockEntityUpdateTagEvent<'_>) -> Option<Compound> {
        update_tag(ev)
    }

    /// DisplayCaseRenderer: the item on the stand, placed by its kind (PositioningType) and turned to ITEM_DIRECTION.
    fn block_entity_submit(&self, host: &dyn ClientHost, ev: &mut BlockEntitySubmitEvent<'_>) {
        let Some(Some(mut stack)) = view(host, &ev.entity.nbt).into_iter().next() else { return };
        let id = stack.item().id(host);
        // The coin pouch shows its CustomModelData 1 model.
        if id == "cobblemon:relic_coin_pouch" {
            let mut patch = Compound::new();
            patch.insert("minecraft:custom_model_data".into(), Tag::Int(1));
            let _ = stack.set_components(patch);
        }
        const HEADS: [&str; 7] = [
            "minecraft:skeleton_skull", "minecraft:wither_skeleton_skull", "minecraft:zombie_head", "minecraft:piglin_head",
            "minecraft:player_head", "minecraft:dragon_head", "minecraft:creeper_head",
        ];
        // (translate y, extra y rotation, item model)
        // shortcut: engine-blocked: BLOCK_MODEL is chosen for any item with a block, as no Host call reads an item
        // model's gui3d (BakedModel.isGui3d); upgrade when one does.
        let (ty, rot, item_model) = if HEADS.contains(&id.as_str()) || id == "minecraft:decorated_pot" {
            (-0.025, 180.0, false)
        } else if id.ends_with("_bed") {
            (-0.02, 0.0, false)
        } else if id.ends_with("_banner") {
            (-0.02, 180.0, false)
        } else if in_tag(host, &id, "cobblemon:poke_balls") {
            (0.04, 0.0, false)
        } else if in_tag(host, &id, "cobblemon:plaques") {
            (0.04, 0.0, true)
        } else if crate::pokedex::is_pokedex(&id) {
            (0.04, 180.0, false)
        } else if id == "cobblemon:relic_coin_pouch" {
            (0.415, 0.0, false)
        } else if id == "cobblemon:pasture" {
            (0.0375, 0.0, false)
        } else if id == "minecraft:shield" {
            (-0.045, 180.0, false)
        } else if host.item_block(stack.item()).is_some() {
            (-0.15, 0.0, false)
        } else {
            (0.04, 0.0, true)
        };
        let state = host.block_state_string(ev.state).unwrap_or_default();
        let dir = prop(&state, "item_facing");
        let y = if item_model { y_rot(opposite(&dir)) } else { y_rot(&dir) };
        let d = &mut *ev.draw;
        d.push();
        d.translate([0.5, 0.4 + ty, 0.5]);
        d.rotate_about([0.0, 1.0, 0.0], -y + rot, [0.0; 3]);
        d.item(&stack, ItemDisplayContext::Ground, None, 0);
        d.pop();
    }
}

// ---- Disc Shelf -----------------------------------------------------------------------------------------------

struct ShelfBlock;

/// getHitSlot: the slot under the click on the front face (two columns of seven, top row first, column 0 on the
/// viewer's left).
fn hit_slot(click: &mod_api::BlockClick<'_>, facing: &str) -> Option<usize> {
    if face_dir(click.hit.face) != Some(facing) {
        return None;
    }
    let p = click.pos;
    let r = [click.hit.point[0] - p[0] as f64, click.hit.point[1] - p[1] as f64, click.hit.point[2] - p[2] as f64];
    let (x, y) = match facing {
        "north" => (1.0 - r[0], r[1]),
        "south" => (r[0], r[1]),
        "west" => (r[2], r[1]),
        _ => (1.0 - r[2], r[1]),
    };
    let col = if (1.0 / 16.0..=7.0 / 16.0).contains(&x) {
        0
    } else if (9.0 / 16.0..=15.0 / 16.0).contains(&x) {
        1
    } else {
        return None;
    };
    if !(1.0 / 16.0..=15.0 / 16.0).contains(&y) {
        return None;
    }
    let from_bottom = (((y - 1.0 / 16.0) / (2.0 / 16.0)) as i32).clamp(0, 6);
    Some((6 - from_bottom) as usize * 2 + col)
}

/// isValidItem: TMs, blank TMs, the Upgrade, the Dubious Disc and music discs (JUKEBOX_PLAYABLE).
fn shelf_valid(host: &dyn Host, stack: &ItemStack) -> bool {
    let id = stack.item().id(host);
    let jukebox = stack.components().is_some_and(|c| c.as_nbt().get(&"minecraft:jukebox_playable".into()).is_some());
    ["cobblemon:technical_machine", "cobblemon:blank_tm", "cobblemon:upgrade", "cobblemon:dubious_disc"].contains(&id.as_str())
        || jukebox
        || id.starts_with("minecraft:music_disc_")
        || in_tag(host, &id, "c:music_discs")
}

/// The textures under textures/block/disc_shelf (DiscShelfBlockEntityRenderer.getItemTexture falls back to
/// music_disc_unknown when an item has none).
const SHELF_TEXTURES: [&str; 33] = [
    "blank_tm", "dubious_disc", "music_disc_11", "music_disc_13", "music_disc_5", "music_disc_blocks", "music_disc_bounce", "music_disc_cat",
    "music_disc_chirp", "music_disc_creator", "music_disc_creator_music_box", "music_disc_far", "music_disc_heave_ho", "music_disc_lava_chicken",
    "music_disc_mall", "music_disc_mellohi", "music_disc_otherside", "music_disc_pigstep", "music_disc_precipice", "music_disc_relic",
    "music_disc_stal", "music_disc_strad", "music_disc_tears", "music_disc_wait", "music_disc_ward", "pancake", "upgrade", "fallback",
    "music_disc_unknown", "rock_tm", "steel_tm", "water_tm", "normal_tm",
];

fn shelf_texture(host: &dyn ServerHost, stack: &ItemStack) -> String {
    if let Some(mv) = super::tm::stack_move(host, stack) {
        // The TM's elemental type picks the disc.
        let kind = super::tm::by_move(&mv).map_or("normal", |t| t.kind);
        return format!("cobblemon:block/disc_shelf/{kind}_tm");
    }
    let id = stack.item().id(host);
    let path = id.split_once(':').map_or(id.as_str(), |(_, p)| p);
    let name = if SHELF_TEXTURES.contains(&path) { path } else { "music_disc_unknown" };
    format!("cobblemon:block/disc_shelf/{name}")
}

fn give_or_drop(host: &mut dyn ServerHost, player: PlayerRef, level: LevelRef, pos: [i32; 3], stack: ItemStack) {
    // Player.addItem (a matching stack with room, else an empty main slot), else Containers.dropItemStack at the block.
    let slots = player.inventory_slots(&*host).unwrap_or_default();
    let max = host.max_stack_size(stack.item()).unwrap_or(64);
    let main: Vec<_> = slots.iter().filter(|(i, _)| *i < 36).collect();
    let room = main.iter().any(|(_, s)| s.is_stackable_with(&stack) && s.count() + stack.count() <= max) || main.len() < 36;
    if room {
        let _ = player.give_stack(host, stack);
    } else {
        let [x, y, z] = centre(pos, 0.5);
        let _ = level.spawn_item(host, x, y, z, stack, 10);
    }
}

#[mod_api::horizon_part]
impl BlockPart for ShelfBlock {
    /// getStateForPlacement: facing the placer.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        Some(level.state_with_property(ev.state, "facing", opposite(looking(ev.context.yaw))))
    }

    /// DiscShelfBlockEntity.handleUseItem: a valid item goes into the clicked slot (what was there comes back).
    fn use_item_on(&self, host: &mut dyn ServerHost, ev: &mut UseItemOnEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let stack = click.stack?.clone();
        let level = host.level(click.dimension.key().id())?;
        let facing = level.block_property(&*host, click.pos, "facing")?;
        let Some(slot) = hit_slot(click, &facing) else { return Some(InteractionResult::Pass) };
        if !shelf_valid(&*host, &stack) {
            return Some(InteractionResult::TryWithEmptyHand);
        }
        let player = host.player(click.player)?;
        if let Some(old) = get_slot(&*host, level, click.pos, slot as u32) {
            give_or_drop(host, player, level, click.pos, old);
        }
        set_slot(host, level, click.pos, slot as u32, Some(one(&stack)));
        if player.is_creative(&*host) != Some(true) {
            if let Some(l) = host.living(player.entity()) {
                let _ = l.set_hand_item(host, click.hand, stack.shrink(1));
            }
        }
        Some(InteractionResult::Success)
    }

    /// handleUseWithoutItem: the clicked slot's item back to the player.
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let level = host.level(click.dimension.key().id())?;
        let facing = level.block_property(&*host, click.pos, "facing")?;
        let Some(slot) = hit_slot(click, &facing) else { return Some(InteractionResult::Pass) };
        let Some(old) = get_slot(&*host, level, click.pos, slot as u32) else { return Some(InteractionResult::Pass) };
        let player = host.player(click.player)?;
        set_slot(host, level, click.pos, slot as u32, None);
        give_or_drop(host, player, level, click.pos, old);
        Some(InteractionResult::Success)
    }

    fn has_analog_output(&self, level: &dyn LevelHost, ev: &mut HasAnalogOutputEvent) {
        if level.state_block(ev.state) == Some(DISC_SHELF) {
            ev.output = true;
        }
    }

    fn analog_output(&self, level: &dyn LevelHost, ev: &mut AnalogOutputEvent) {
        if level.state_block(ev.state) == Some(DISC_SHELF) {
            ev.output = signal_at(ev.dimension.key().id(), [ev.pos.x, ev.pos.y, ev.pos.z]);
        }
    }
}

struct ShelfEntity;

#[mod_api::horizon_part]
impl BlockPart for ShelfEntity {}

#[mod_api::horizon_part]
impl BlockEntityPart for ShelfEntity {
    fn block_entity_ticks(&self, _: &dyn Host, ev: &mut BlockEntityTicksEvent<'_>) {
        if ev.block == DISC_SHELF {
            ev.ticks = true;
        }
    }

    fn block_entity_tick(&self, host: &mut dyn ServerHost, ev: &mut BlockEntityTickEvent<'_>) {
        // getAnalogOutputSignal: the filled slots, at most 14.
        refresh(host, ev, DISC_SHELF, |_, items| items.iter().filter(|s| s.is_some()).count().min(14) as i32);
    }

    fn block_entity_update_tag(&self, ev: &mut BlockEntityUpdateTagEvent<'_>) -> Option<Compound> {
        update_tag(ev)
    }

    /// DiscShelfBlockEntityRenderer: each filled slot's 6x2 disc picture on the front face, dimmed to 0.65.
    fn block_entity_submit(&self, host: &dyn ClientHost, ev: &mut BlockEntitySubmitEvent<'_>) {
        let tex: Vec<String> = match ev.entity.nbt.get(&"tex".into()) {
            Some(Tag::List(l)) => l.iter().map(|t| if let Tag::String(s) = t { s.to_string_lossy().to_string() } else { String::new() }).collect(),
            _ => return,
        };
        let state = host.block_state_string(ev.state).unwrap_or_default();
        let rotation = match prop(&state, "facing").as_str() {
            "south" => 180.0,
            "west" => 90.0,
            "east" => -90.0,
            _ => 0.0,
        };
        let d = &mut *ev.draw;
        // shortcut: engine-blocked: the light is the block's own (or full), not LevelRenderer.getLightColor in front
        // of the shelf; BlockEntityDrawContext has no level-light read. Upgrade when it does.
        if d.light() == 0 {
            d.set_light(crate::FULL_BRIGHT);
        }
        d.push();
        d.rotate_about([0.0, 1.0, 0.0], rotation, [0.5; 3]);
        let (w, h) = (6.0 / 16.0, 2.0 / 16.0);
        for (index, t) in tex.iter().enumerate() {
            if t.is_empty() {
                continue;
            }
            let (row, col) = (index / 2, index % 2);
            let x = if 1 - col == 0 { 1.0 / 16.0 } else { (16.0 - 1.0 - 6.0) / 16.0 };
            let y = 1.0 / 16.0 + (6 - row) as f32 * (2.0 / 16.0);
            // The quad faces -Z; its viewer sees +X on their left.
            let z = -0.001;
            d.quad(t, [[x + w, y + h, z], [x + w, y, z], [x, y, z], [x, y + h, z]], [0.0, 0.0, 6.0, 2.0], 0xFFA6_A6A6);
        }
        d.pop();
    }
}

/// NoteBlockMixin: a note block on top of a disc shelf plays the shelf's chord (NOTE_SLOT_TO_SEMITONE, an octave
/// up with slot 1 filled, down with slot 12) and not its own note. The sounds play in the server tick.
// shortcut: engine-blocked: the instrument is the bit when the block under the shelf is air, else the harp, as no
// Host call reads a block's NoteBlockInstrument (BlockState.instrument); upgrade when one does.
pub fn note_block_play(level: &dyn LevelHost, ev: &mut NoteBlockPlayEvent<'_>) -> Flow {
    let pos = [ev.pos.x, ev.pos.y, ev.pos.z];
    let shelf = [pos[0], pos[1] - 1, pos[2]];
    let Some(state) = level.block_state(shelf) else { return Flow::Continue };
    if level.state_block(state) != Some(DISC_SHELF) {
        return Flow::Continue;
    }
    let dim = ev.dimension.key().id().to_owned();
    let filled = SHELVES.lock().unwrap().as_ref().and_then(|m| m.get(&(dim.clone(), shelf)).copied()).unwrap_or(0);
    let below = level.block_state([pos[0], pos[1] - 2, pos[2]]).and_then(|s| level.state_block(s));
    let sound = if matches!(below, None | Some("minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")) {
        "minecraft:block.note_block.bit"
    } else {
        "minecraft:block.note_block.harp"
    };
    let mut p = PULSES.lock().unwrap();
    // lastNotePulseTick: once per shelf per tick.
    if !p.iter().any(|(d, at, _, _)| *d == dim && *at == pos) {
        p.push((dim, pos, sound, filled));
    }
    ev.cancelled = true;
    Flow::Cancel
}

/// Slot → semitone (C = 0).
const NOTE_SLOTS: [(usize, i32); 12] = [(0, 5), (2, 4), (4, 3), (6, 2), (8, 1), (10, 0), (3, 11), (5, 10), (7, 9), (9, 8), (11, 7), (13, 6)];

/// Server tick: the queued shelf chords.
pub fn tick(host: &mut dyn ServerHost) {
    let pulses = std::mem::take(&mut *PULSES.lock().unwrap());
    for (dim, pos, sound, filled) in pulses {
        let Some(level) = host.level(&dim) else { continue };
        let (up, down) = (filled & (1 << 1) != 0, filled & (1 << 12) != 0);
        let shift = match (up, down) {
            (true, false) => 12,
            (false, true) => -12,
            _ => 0,
        };
        for (slot, semitone) in NOTE_SLOTS {
            if filled & (1 << slot) == 0 {
                continue;
            }
            let pitch = 2f32.powf((semitone + shift) as f32 / 12.0);
            level.play_sound(host, sound, centre(pos, 0.5), SoundSource::Records, 3.0, pitch);
        }
    }
}

// ---- Lectern --------------------------------------------------------------------------------------------------

struct LecternBlock;

fn pokedex_colour(id: &str) -> Option<&'static str> {
    let c = id.strip_prefix("cobblemon:pokedex_")?;
    crate::pokedex::client::COLORS.iter().copied().find(|x| *x == c)
}

#[mod_api::horizon_part]
impl BlockPart for LecternBlock {
    /// getStateForPlacement: facing the placer, not lit.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        Some(level.state_with_property(ev.state, "facing", opposite(looking(ev.context.yaw))).and_then(|s| level.state_with_property(s, "emit_light", "false")))
    }

    /// useWithoutItem: with a Pokédex on it, crouching takes it back (the vanilla lectern returns), otherwise its
    /// screen opens for the player.
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let level = host.level(click.dimension.key().id())?;
        let pos = click.pos;
        let player = host.player(click.player)?;
        let dex = get_slot(&*host, level, pos, 0).filter(|s| crate::pokedex::is_pokedex(&s.item().id(&*host)));
        if let Some(dex) = dex {
            if player.is_secondary_use_active(&*host) == Some(true) {
                let living = host.living(player.entity())?;
                if living.hand_item(&*host, mod_api::Hand::Main).is_none() {
                    // takeStoredItem: the Pokédex to the hand, the vanilla lectern back.
                    set_slot(host, level, pos, 0, None);
                    let _ = living.set_hand_item(host, mod_api::Hand::Main, Some(dex));
                    set_props(host, level, pos, Some("minecraft:lectern"), &[]);
                    let facing = level.block_property(&*host, pos, "facing").unwrap_or_else(|| "north".into());
                    if let Some(s) = host.block_state_id(&format!("minecraft:lectern[facing={facing},has_book=false,powered=false]")) {
                        let _ = level.set_block(host, pos, s, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
                    }
                    level.play_sound(host, "minecraft:entity.item.pickup", centre(pos, 0.5), SoundSource::Blocks, 0.7, 1.0);
                }
            } else if let Some(colour) = pokedex_colour(&dex.item().id(&*host)) {
                // incrementViewerCount + PokedexUIPacket (with the lectern's position).
                VIEWERS.lock().unwrap().push((player.uuid(), pos, 1));
                let msg = format!("{colour} {} {} {}", pos[0], pos[1], pos[2]);
                let _ = player.send_payload(host, &PayloadId(LECTERN_OPEN.into()), PayloadBytes(msg.into_bytes()));
                level.play_sound(host, "cobblemon:item.pokedex.open", centre(pos, 0.0), SoundSource::Blocks, 0.25, 1.0);
            }
        }
        Some(InteractionResult::Success)
    }

    /// isSignalSource / getSignal: 15 on every side.
    fn is_signal_source(&self, level: &dyn LevelHost, ev: &mut IsSignalSourceEvent) {
        if level.state_block(ev.state) == Some(LECTERN) {
            ev.source = true;
        }
    }

    fn block_signal(&self, level: &dyn LevelHost, ev: &mut BlockSignalEvent) {
        if level.state_block(ev.state) == Some(LECTERN) && !ev.direct {
            ev.signal = 15;
        }
    }

    /// lightLevel: 13 while EMIT_LIGHT.
    fn light_emission(&self, host: &dyn Host, ev: &mut LightEmissionEvent) -> Option<u8> {
        let s = host.block_state_string(ev.state)?;
        s.starts_with("cobblemon:lectern[").then(|| if s.contains("emit_light=true") { 13 } else { 0 })
    }
}

struct LecternEntity;

#[mod_api::horizon_part]
impl BlockPart for LecternEntity {}

#[mod_api::horizon_part]
impl BlockEntityPart for LecternEntity {
    fn block_entity_ticks(&self, _: &dyn Host, ev: &mut BlockEntityTicksEvent<'_>) {
        if ev.block == LECTERN {
            ev.ticks = true;
        }
    }

    fn block_entity_tick(&self, host: &mut dyn ServerHost, ev: &mut BlockEntityTickEvent<'_>) {
        refresh(host, ev, LECTERN, |_, _| 0);
        viewers(host, ev);
    }

    fn block_entity_update_tag(&self, ev: &mut BlockEntityUpdateTagEvent<'_>) -> Option<Compound> {
        update_tag(ev)
    }

    /// LecternBlockEntityRenderer: the book lying open on the slope.
    // shortcut: engine-blocked: the Pokédex's own item model, not its "flat_off" lectern model, as a block entity
    // draw can only submit an ItemStack's own model (no draw by item model id); upgrade when it can.
    fn block_entity_submit(&self, host: &dyn ClientHost, ev: &mut BlockEntitySubmitEvent<'_>) {
        let Some(Some(stack)) = view(host, &ev.entity.nbt).into_iter().next() else { return };
        let state = host.block_state_string(ev.state).unwrap_or_default();
        let y = y_rot(&prop(&state, "facing"));
        let d = &mut *ev.draw;
        d.push();
        d.translate([0.5, 1.17, 0.5]);
        d.rotate_about([0.0, 1.0, 0.0], -y, [0.0; 3]);
        d.rotate_about([1.0, 0.0, 0.0], 22.5, [0.0; 3]);
        d.translate([0.0, 0.0, 0.13]);
        d.item(&stack, ItemDisplayContext::Ground, None, 0);
        d.pop();
    }
}

struct PokedexOnLectern;

#[mod_api::horizon_part]
impl ItemPart for PokedexOnLectern {
    /// LecternBlockMixin.useItemOn: a Pokédex used on an empty vanilla lectern becomes Cobblemon's lectern holding
    /// it. On the client the same check keeps the Pokédex screen from opening (Item.use after a passed useOn).
    fn use_on(&self, side: HostSide<'_>, ev: &mut UseOnEvent<'_>) -> Option<InteractionResult> {
        let host = match side {
            HostSide::Client(host) => {
                let e = host.entity(ev.player_entity_id as u32)?;
                let level = e.level(&*host)?;
                let s = host.block_state_string(level.block_state(&*host, ev.pos)?)?;
                return (s.starts_with("minecraft:lectern[") && s.contains("has_book=false")).then_some(InteractionResult::Success);
            }
            HostSide::Server(host) => host,
        };
        let player = host.player(ev.player)?;
        let level = player.level(&*host)?;
        let pos = ev.pos;
        let s = host.block_state_string(level.block_state(&*host, pos)?)?;
        if !s.starts_with("minecraft:lectern[") || !s.contains("has_book=false") {
            return None;
        }
        let facing = prop(&s, "facing");
        let new = host.block_state_id(&format!("{LECTERN}[emit_light=false,facing={facing}]"))?;
        let _ = level.set_block(host, pos, new, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
        set_slot(host, level, pos, 0, Some(one(ev.stack)));
        // consumeAndReturn(1, player): kept in creative.
        if !infinite(&*host, player) {
            if let Some(l) = host.living(player.entity()) {
                let _ = l.set_hand_item(host, ev.hand, ev.stack.clone().shrink(1));
            }
        }
        level.play_sound(host, "cobblemon:item.pokedex.close", centre(pos, 0.5), SoundSource::Blocks, 0.5, 1.25);
        Some(InteractionResult::Success)
    }
}

/// The client side of PokedexUIPacket from a lectern: opened on the next client tick (the payload has no host).
/// ViewerCountBlockEntity: opens and closes move userAmount, the TICKER lowers it to the players within 5 blocks
/// looking at the lectern, and LecternBlockEntity.updateBlock keeps EMIT_LIGHT at userAmount > 0.
fn viewers(host: &mut dyn ServerHost, ev: &mut BlockEntityTickEvent<'_>) {
    let pos = ev.pos;
    let Some(level) = level_of(&*host, &ev.entity.nbt, pos, LECTERN) else { return };
    let old = match ev.entity.nbt.get(&"userAmount".into()) {
        Some(Tag::Int(v)) => *v,
        _ => 0,
    };
    let players = host.players().server_players();
    let mut n = old;
    VIEWERS.lock().unwrap().retain(|(uuid, p, d)| {
        let mine = *p == pos && players.iter().any(|pl| pl.uuid() == *uuid && pl.level(&*host) == Some(level));
        if mine {
            n = (n + d).max(0);
        }
        !mine
    });
    let looking = players.iter().filter(|pl| pl.level(&*host) == Some(level) && looks_at(&*host, level, **pl, pos)).count() as i32;
    n = n.min(looking);
    if n != old {
        ev.entity.nbt.insert("userAmount".into(), Tag::Int(n));
        *ev.reply = BlockEntityTickReply::Changed;
        host.block_entity_sync(pos);
    }
    let emit = if n > 0 { "true" } else { "false" };
    if level.block_property(&*host, pos, "emit_light").is_some_and(|v| v != emit) {
        set_props(host, level, pos, None, &[("emit_light", emit)]);
    }
}

/// getInRangeViewerCount's filter: the player's box within 5 blocks of the lectern and isPlayerLookingAt (the
/// block ray along its view out to its block interaction range ends on the lectern).
// shortcut: engine-blocked: the ray ignores fluids (ClipContext.Fluid.ANY upstream), as ClipFluid has only None.
fn looks_at(host: &dyn ServerHost, level: LevelRef, player: PlayerRef, pos: [i32; 3]) -> bool {
    let e = player.entity();
    let Some([lo, hi]) = e.bounding_box(host) else { return false };
    if !(0..3).all(|i| hi[i] > pos[i] as f64 - 5.0 && lo[i] < pos[i] as f64 + 6.0) {
        return false;
    }
    let (Some(eye), Some(dir)) = (e.eye_position(host), e.view_vector(host)) else { return false };
    let range = host.living(e).and_then(|l| l.attribute_value(host, "minecraft:block_interaction_range")).unwrap_or(4.5);
    let end: [f64; 3] = std::array::from_fn(|i| eye[i] + dir[i] * range);
    level.clip(host, eye, end, mod_api::ClipBlock::Outline, mod_api::ClipFluid::None).is_some_and(|h| h.block == pos)
}

pub struct LecternCloseHandler;

impl IPayloadHandler for LecternCloseHandler {
    fn handle(&self, payload: PayloadBytes, ctx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let p: Vec<i32> = String::from_utf8_lossy(&payload.0).split(' ').filter_map(|v| v.parse().ok()).collect();
        if let (Ok(player), [x, y, z]) = (ctx.player(), p.as_slice()) {
            VIEWERS.lock().unwrap().push((player.uuid(), [*x, *y, *z], -1));
        }
        Ok(())
    }
}

pub struct LecternOpenHandler;

impl IPayloadHandler for LecternOpenHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        *OPEN.lock().unwrap() = Some(String::from_utf8_lossy(&payload.0).into_owned());
        Ok(())
    }
}

pub fn client_tick(host: &mut dyn ClientHost) {
    // PokedexGUI.onClose: AdjustBlockEntityViewerCountPacket(blockPos, false).
    let mut reading = READING.lock().unwrap();
    if let Some(p) = *reading {
        if !crate::pokedex::client::is_open() {
            *reading = None;
            let msg = format!("{} {} {}", p[0], p[1], p[2]);
            let _ = host.send_payload_to_server(&PayloadId(LECTERN_CLOSE.into()), PayloadBytes(msg.into_bytes()));
        }
    }
    let Some(msg) = OPEN.lock().unwrap().take() else { return };
    let mut parts = msg.split(' ');
    let c = parts.next().unwrap_or_default();
    let pos: Vec<i32> = parts.filter_map(|v| v.parse().ok()).collect();
    if let Some(colour) = crate::pokedex::client::COLORS.iter().copied().find(|x| *x == c) {
        crate::pokedex::client::open(host, colour, None);
        if let [x, y, z] = pos.as_slice() {
            *reading = Some([*x, *y, *z]);
        }
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("items::display::SIGNALS", SIGNALS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("items::display::SHELVES", SHELVES.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("items::display::PULSES", PULSES.lock().map_or(0, |g| g.len())));
    out.push(("items::display::VIEWERS", VIEWERS.lock().map_or(0, |g| g.len())));
}
