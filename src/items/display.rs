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
static PULSES: Mutex<Vec<(String, [i32; 3], &'static str, u16, Option<mod_api::BlockState>)>> = Mutex::new(Vec::new());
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
            facing: None,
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

/// Select the existing Blockbench model on the renderer's private copy of the stack.
/// Like technical_machine.json, the new item definitions read strings[0], not an integer.
fn select_display_model(stack: &mut ItemStack, variant: &str) {
    let mut patch = stack.components().map(|c| c.as_nbt().clone()).unwrap_or_default();
    let mut data = Compound::new();
    data.insert("strings".into(), Tag::List(vec![Tag::String(variant.into())]));
    patch.insert("minecraft:custom_model_data".into(), Tag::Compound(data));
    let _ = stack.set_components(patch);
}

fn lectern_variant(state: &str) -> &'static str {
    if state.contains("emit_light=true") { "cobblemon:flat" } else { "cobblemon:flat_off" }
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
        let dir = looking(crate::blocks::placement_yaw(ev.context.source));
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
        // The coin pouch uses its 3D model in the display case.
        if id == "cobblemon:relic_coin_pouch" {
            select_display_model(&mut stack, "cobblemon:case");
        }
        const HEADS: [&str; 7] = [
            "minecraft:skeleton_skull", "minecraft:wither_skeleton_skull", "minecraft:zombie_head", "minecraft:piglin_head",
            "minecraft:player_head", "minecraft:dragon_head", "minecraft:creeper_head",
        ];
        // (translate y, extra y rotation, item model)
        // shortcut: engine-blocked: mixed 2D/3D model branches need BakedModel.isGui3d for the active stack.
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
        } else if host.item_block(stack.item()).is_some() && !flat_block_item(host, &id) {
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
        Some(level.state_with_property(ev.state, "facing", opposite(looking(crate::blocks::placement_yaw(ev.context.source)))))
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
        let facing = prop(&state, "facing");
        let rotation = match facing.as_str() {
            "south" => 180.0,
            "west" => 90.0,
            "east" => -90.0,
            _ => 0.0,
        };
        let d = &mut *ev.draw;
        let light = d.light();
        if let Some(front) = crate::blocks::adjacent_light(host, ev.pos, &facing) {
            d.set_light(front);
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
        d.set_light(light);
    }
}

/// Horizon 26.3 c666da0: facts.states[i][0] paired with block-behaviours.states[i][8].
/// All states of each vanilla block agree. Omit harp, use BIT for air per NoteBlockMixin,
/// and group by sound to avoid hundreds of individual match arms.
fn vanilla_shelf_instrument(id: &str) -> &'static str {
    static SOUNDS: std::sync::OnceLock<HashMap<&'static str, &'static str>> = std::sync::OnceLock::new();
    const GROUPS: &[(&str, &str)] = &[
        ("minecraft:block.note_block.banjo", "
            hay_block"),
        ("minecraft:block.note_block.basedrum", "
            andesite andesite_slab andesite_stairs andesite_wall basalt bedrock black_concrete black_concrete_slab
            black_concrete_stairs black_glazed_terracotta black_terracotta blackstone blackstone_slab blackstone_stairs
            blackstone_wall blast_furnace blue_concrete blue_concrete_slab blue_concrete_stairs blue_glazed_terracotta
            blue_terracotta brain_coral_block brick_slab brick_stairs brick_wall bricks brown_concrete brown_concrete_slab
            brown_concrete_stairs brown_glazed_terracotta brown_terracotta bubble_coral_block calcite chiseled_cinnabar
            chiseled_deepslate chiseled_nether_bricks chiseled_polished_blackstone chiseled_quartz_block
            chiseled_red_sandstone chiseled_resin_bricks chiseled_sandstone chiseled_stone_bricks chiseled_sulfur
            chiseled_tuff chiseled_tuff_bricks cinnabar cinnabar_brick_slab cinnabar_brick_stairs cinnabar_brick_wall
            cinnabar_bricks cinnabar_slab cinnabar_stairs cinnabar_wall coal_block coal_ore cobbled_deepslate
            cobbled_deepslate_slab cobbled_deepslate_stairs cobbled_deepslate_wall cobblestone cobblestone_slab
            cobblestone_stairs cobblestone_wall copper_ore cracked_deepslate_bricks cracked_deepslate_tiles
            cracked_nether_bricks cracked_polished_blackstone_bricks cracked_stone_bricks creaking_heart crimson_nylium
            crying_obsidian cut_red_sandstone cut_red_sandstone_slab cut_sandstone cut_sandstone_slab cyan_concrete
            cyan_concrete_slab cyan_concrete_stairs cyan_glazed_terracotta cyan_terracotta dark_prismarine
            dark_prismarine_slab dark_prismarine_stairs dead_brain_coral dead_brain_coral_block dead_brain_coral_fan
            dead_brain_coral_wall_fan dead_bubble_coral dead_bubble_coral_block dead_bubble_coral_fan
            dead_bubble_coral_wall_fan dead_fire_coral dead_fire_coral_block dead_fire_coral_fan dead_fire_coral_wall_fan
            dead_horn_coral dead_horn_coral_block dead_horn_coral_fan dead_horn_coral_wall_fan dead_tube_coral
            dead_tube_coral_block dead_tube_coral_fan dead_tube_coral_wall_fan deepslate deepslate_brick_slab
            deepslate_brick_stairs deepslate_brick_wall deepslate_bricks deepslate_coal_ore deepslate_copper_ore
            deepslate_diamond_ore deepslate_emerald_ore deepslate_gold_ore deepslate_iron_ore deepslate_lapis_ore
            deepslate_redstone_ore deepslate_tile_slab deepslate_tile_stairs deepslate_tile_wall deepslate_tiles
            diamond_ore diorite diorite_slab diorite_stairs diorite_wall dispenser dripstone_block dropper emerald_ore
            enchanting_table end_portal_frame end_stone end_stone_brick_slab end_stone_brick_stairs end_stone_brick_wall
            end_stone_bricks ender_chest fire_coral_block furnace gilded_blackstone gold_ore granite granite_slab
            granite_stairs granite_wall gray_concrete gray_concrete_slab gray_concrete_stairs gray_glazed_terracotta
            gray_terracotta green_concrete green_concrete_slab green_concrete_stairs green_glazed_terracotta
            green_terracotta horn_coral_block iron_ore lapis_ore light_blue_concrete light_blue_concrete_slab
            light_blue_concrete_stairs light_blue_glazed_terracotta light_blue_terracotta light_gray_concrete
            light_gray_concrete_slab light_gray_concrete_stairs light_gray_glazed_terracotta light_gray_terracotta
            lime_concrete lime_concrete_slab lime_concrete_stairs lime_glazed_terracotta lime_terracotta magenta_concrete
            magenta_concrete_slab magenta_concrete_stairs magenta_glazed_terracotta magenta_terracotta magma_block
            mossy_cobblestone mossy_cobblestone_slab mossy_cobblestone_stairs mossy_cobblestone_wall mossy_stone_brick_slab
            mossy_stone_brick_stairs mossy_stone_brick_wall mossy_stone_bricks mud_brick_slab mud_brick_stairs
            mud_brick_wall mud_bricks nether_brick_fence nether_brick_slab nether_brick_stairs nether_brick_wall
            nether_bricks nether_gold_ore nether_quartz_ore netherrack observer obsidian orange_concrete
            orange_concrete_slab orange_concrete_stairs orange_glazed_terracotta orange_terracotta petrified_oak_slab
            pink_concrete pink_concrete_slab pink_concrete_stairs pink_glazed_terracotta pink_terracotta pointed_dripstone
            polished_andesite polished_andesite_slab polished_andesite_stairs polished_basalt polished_blackstone
            polished_blackstone_brick_slab polished_blackstone_brick_stairs polished_blackstone_brick_wall
            polished_blackstone_bricks polished_blackstone_pressure_plate polished_blackstone_slab
            polished_blackstone_stairs polished_blackstone_wall polished_cinnabar polished_cinnabar_slab
            polished_cinnabar_stairs polished_cinnabar_wall polished_deepslate polished_deepslate_slab
            polished_deepslate_stairs polished_deepslate_wall polished_diorite polished_diorite_slab
            polished_diorite_stairs polished_granite polished_granite_slab polished_granite_stairs polished_sulfur
            polished_sulfur_slab polished_sulfur_stairs polished_sulfur_wall polished_tuff polished_tuff_slab
            polished_tuff_stairs polished_tuff_wall potent_sulfur prismarine prismarine_brick_slab prismarine_brick_stairs
            prismarine_bricks prismarine_slab prismarine_stairs prismarine_wall purple_concrete purple_concrete_slab
            purple_concrete_stairs purple_glazed_terracotta purple_terracotta purpur_block purpur_pillar purpur_slab
            purpur_stairs quartz_block quartz_bricks quartz_pillar quartz_slab quartz_stairs raw_copper_block
            raw_gold_block raw_iron_block red_concrete red_concrete_slab red_concrete_stairs red_glazed_terracotta
            red_nether_brick_slab red_nether_brick_stairs red_nether_brick_wall red_nether_bricks red_sandstone
            red_sandstone_slab red_sandstone_stairs red_sandstone_wall red_terracotta redstone_ore reinforced_deepslate
            resin_block resin_brick_slab resin_brick_stairs resin_brick_wall resin_bricks respawn_anchor sandstone
            sandstone_slab sandstone_stairs sandstone_wall smoker smooth_basalt smooth_quartz smooth_quartz_slab
            smooth_quartz_stairs smooth_red_sandstone smooth_red_sandstone_slab smooth_red_sandstone_stairs
            smooth_sandstone smooth_sandstone_slab smooth_sandstone_stairs smooth_stone smooth_stone_slab spawner stone
            stone_brick_slab stone_brick_stairs stone_brick_wall stone_bricks stone_pressure_plate stone_slab stone_stairs
            stonecutter sulfur sulfur_brick_slab sulfur_brick_stairs sulfur_brick_wall sulfur_bricks sulfur_slab
            sulfur_spike sulfur_stairs sulfur_wall terracotta trial_spawner tube_coral_block tuff tuff_brick_slab
            tuff_brick_stairs tuff_brick_wall tuff_bricks tuff_slab tuff_stairs tuff_wall vault warped_nylium
            white_concrete white_concrete_slab white_concrete_stairs white_glazed_terracotta white_terracotta
            yellow_concrete yellow_concrete_slab yellow_concrete_stairs yellow_glazed_terracotta yellow_terracotta"),
        ("minecraft:block.note_block.bass", "
            acacia_door acacia_fence acacia_fence_gate acacia_hanging_sign acacia_log acacia_planks acacia_pressure_plate
            acacia_shelf acacia_sign acacia_slab acacia_stairs acacia_trapdoor acacia_wall_hanging_sign acacia_wall_sign
            acacia_wood bamboo_block bamboo_door bamboo_fence bamboo_fence_gate bamboo_hanging_sign bamboo_mosaic
            bamboo_mosaic_slab bamboo_mosaic_stairs bamboo_planks bamboo_pressure_plate bamboo_shelf bamboo_sign
            bamboo_slab bamboo_stairs bamboo_trapdoor bamboo_wall_hanging_sign bamboo_wall_sign barrel bee_nest beehive
            birch_door birch_fence birch_fence_gate birch_hanging_sign birch_log birch_planks birch_pressure_plate
            birch_shelf birch_sign birch_slab birch_stairs birch_trapdoor birch_wall_hanging_sign birch_wall_sign
            birch_wood black_banner black_wall_banner blue_banner blue_wall_banner bookshelf brown_banner
            brown_mushroom_block brown_wall_banner campfire cartography_table cherry_door cherry_fence cherry_fence_gate
            cherry_hanging_sign cherry_log cherry_planks cherry_pressure_plate cherry_shelf cherry_sign cherry_slab
            cherry_stairs cherry_trapdoor cherry_wall_hanging_sign cherry_wall_sign cherry_wood chest chiseled_bookshelf
            composter crafting_table crimson_door crimson_fence crimson_fence_gate crimson_hanging_sign crimson_hyphae
            crimson_planks crimson_pressure_plate crimson_shelf crimson_sign crimson_slab crimson_stairs crimson_stem
            crimson_trapdoor crimson_wall_hanging_sign crimson_wall_sign cyan_banner cyan_wall_banner dark_oak_door
            dark_oak_fence dark_oak_fence_gate dark_oak_hanging_sign dark_oak_log dark_oak_planks dark_oak_pressure_plate
            dark_oak_shelf dark_oak_sign dark_oak_slab dark_oak_stairs dark_oak_trapdoor dark_oak_wall_hanging_sign
            dark_oak_wall_sign dark_oak_wood daylight_detector fletching_table gray_banner gray_wall_banner green_banner
            green_wall_banner jukebox jungle_door jungle_fence jungle_fence_gate jungle_hanging_sign jungle_log
            jungle_planks jungle_pressure_plate jungle_shelf jungle_sign jungle_slab jungle_stairs jungle_trapdoor
            jungle_wall_hanging_sign jungle_wall_sign jungle_wood lectern light_blue_banner light_blue_wall_banner
            light_gray_banner light_gray_wall_banner lime_banner lime_wall_banner loom magenta_banner magenta_wall_banner
            mangrove_door mangrove_fence mangrove_fence_gate mangrove_hanging_sign mangrove_log mangrove_planks
            mangrove_pressure_plate mangrove_roots mangrove_shelf mangrove_sign mangrove_slab mangrove_stairs
            mangrove_trapdoor mangrove_wall_hanging_sign mangrove_wall_sign mangrove_wood mushroom_stem note_block oak_door
            oak_fence oak_fence_gate oak_hanging_sign oak_log oak_planks oak_pressure_plate oak_shelf oak_sign oak_slab
            oak_stairs oak_trapdoor oak_wall_hanging_sign oak_wall_sign oak_wood orange_banner orange_wall_banner
            pale_oak_door pale_oak_fence pale_oak_fence_gate pale_oak_hanging_sign pale_oak_log pale_oak_planks
            pale_oak_pressure_plate pale_oak_shelf pale_oak_sign pale_oak_slab pale_oak_stairs pale_oak_trapdoor
            pale_oak_wall_hanging_sign pale_oak_wall_sign pale_oak_wood pink_banner pink_wall_banner poplar_door
            poplar_fence poplar_fence_gate poplar_hanging_sign poplar_log poplar_planks poplar_pressure_plate poplar_shelf
            poplar_sign poplar_slab poplar_stairs poplar_trapdoor poplar_wall_hanging_sign poplar_wall_sign poplar_wood
            purple_banner purple_wall_banner red_banner red_mushroom_block red_wall_banner smithing_table soul_campfire
            spruce_door spruce_fence spruce_fence_gate spruce_hanging_sign spruce_log spruce_planks spruce_pressure_plate
            spruce_shelf spruce_sign spruce_slab spruce_stairs spruce_trapdoor spruce_wall_hanging_sign spruce_wall_sign
            spruce_wood stripped_acacia_log stripped_acacia_wood stripped_bamboo_block stripped_birch_log
            stripped_birch_wood stripped_cherry_log stripped_cherry_wood stripped_crimson_hyphae stripped_crimson_stem
            stripped_dark_oak_log stripped_dark_oak_wood stripped_jungle_log stripped_jungle_wood stripped_mangrove_log
            stripped_mangrove_wood stripped_oak_log stripped_oak_wood stripped_pale_oak_log stripped_pale_oak_wood
            stripped_poplar_log stripped_poplar_wood stripped_spruce_log stripped_spruce_wood stripped_warped_hyphae
            stripped_warped_stem trapped_chest warped_door warped_fence warped_fence_gate warped_hanging_sign warped_hyphae
            warped_planks warped_pressure_plate warped_shelf warped_sign warped_slab warped_stairs warped_stem
            warped_trapdoor warped_wall_hanging_sign warped_wall_sign white_banner white_wall_banner yellow_banner
            yellow_wall_banner"),
        ("minecraft:block.note_block.bell", "
            gold_block"),
        ("minecraft:block.note_block.bit", "
            air cave_air emerald_block void_air"),
        ("minecraft:block.note_block.chime", "
            packed_ice"),
        ("minecraft:block.note_block.cow_bell", "
            soul_sand"),
        ("minecraft:block.note_block.didgeridoo", "
            pumpkin"),
        ("minecraft:block.note_block.flute", "
            clay"),
        ("minecraft:block.note_block.guitar", "
            black_wool black_wool_slab black_wool_stairs blue_wool blue_wool_slab blue_wool_stairs brown_wool
            brown_wool_slab brown_wool_stairs cyan_wool cyan_wool_slab cyan_wool_stairs gray_wool gray_wool_slab
            gray_wool_stairs green_wool green_wool_slab green_wool_stairs light_blue_wool light_blue_wool_slab
            light_blue_wool_stairs light_gray_wool light_gray_wool_slab light_gray_wool_stairs lime_wool lime_wool_slab
            lime_wool_stairs magenta_wool magenta_wool_slab magenta_wool_stairs orange_wool orange_wool_slab
            orange_wool_stairs pink_wool pink_wool_slab pink_wool_stairs purple_wool purple_wool_slab purple_wool_stairs
            red_wool red_wool_slab red_wool_stairs white_wool white_wool_slab white_wool_stairs yellow_wool
            yellow_wool_slab yellow_wool_stairs"),
        ("minecraft:block.note_block.hat", "
            beacon black_stained_glass black_stained_glass_pane blue_stained_glass blue_stained_glass_pane
            brown_stained_glass brown_stained_glass_pane conduit cyan_stained_glass cyan_stained_glass_pane glass
            glass_pane gray_stained_glass gray_stained_glass_pane green_stained_glass green_stained_glass_pane
            light_blue_stained_glass light_blue_stained_glass_pane light_gray_stained_glass light_gray_stained_glass_pane
            lime_stained_glass lime_stained_glass_pane magenta_stained_glass magenta_stained_glass_pane
            orange_stained_glass orange_stained_glass_pane pink_stained_glass pink_stained_glass_pane purple_stained_glass
            purple_stained_glass_pane red_stained_glass red_stained_glass_pane sea_lantern tinted_glass white_stained_glass
            white_stained_glass_pane yellow_stained_glass yellow_stained_glass_pane"),
        ("minecraft:block.note_block.imitate.creeper", "
            creeper_head"),
        ("minecraft:block.note_block.imitate.ender_dragon", "
            dragon_head"),
        ("minecraft:block.note_block.imitate.piglin", "
            piglin_head"),
        ("minecraft:block.note_block.imitate.skeleton", "
            skeleton_skull"),
        ("minecraft:block.note_block.imitate.wither_skeleton", "
            wither_skeleton_skull"),
        ("minecraft:block.note_block.imitate.zombie", "
            zombie_head"),
        ("minecraft:block.note_block.iron_xylophone", "
            iron_block"),
        ("minecraft:block.note_block.pling", "
            glowstone"),
        ("minecraft:block.note_block.snare", "
            black_concrete_powder blue_concrete_powder brown_concrete_powder cyan_concrete_powder gravel
            gray_concrete_powder green_concrete_powder heavy_core light_blue_concrete_powder light_gray_concrete_powder
            lime_concrete_powder magenta_concrete_powder orange_concrete_powder pink_concrete_powder purple_concrete_powder
            red_concrete_powder red_sand sand suspicious_gravel suspicious_sand white_concrete_powder
            yellow_concrete_powder"),
        ("minecraft:block.note_block.trumpet", "
            chiseled_copper copper_block cut_copper cut_copper_slab cut_copper_stairs waxed_chiseled_copper
            waxed_copper_block waxed_cut_copper waxed_cut_copper_slab waxed_cut_copper_stairs"),
        ("minecraft:block.note_block.trumpet_exposed", "
            exposed_chiseled_copper exposed_copper exposed_cut_copper exposed_cut_copper_slab exposed_cut_copper_stairs
            waxed_exposed_chiseled_copper waxed_exposed_copper waxed_exposed_cut_copper waxed_exposed_cut_copper_slab
            waxed_exposed_cut_copper_stairs"),
        ("minecraft:block.note_block.trumpet_oxidized", "
            oxidized_chiseled_copper oxidized_copper oxidized_cut_copper oxidized_cut_copper_slab
            oxidized_cut_copper_stairs waxed_oxidized_chiseled_copper waxed_oxidized_copper waxed_oxidized_cut_copper
            waxed_oxidized_cut_copper_slab waxed_oxidized_cut_copper_stairs"),
        ("minecraft:block.note_block.trumpet_weathered", "
            waxed_weathered_chiseled_copper waxed_weathered_copper waxed_weathered_cut_copper
            waxed_weathered_cut_copper_slab waxed_weathered_cut_copper_stairs weathered_chiseled_copper weathered_copper
            weathered_cut_copper weathered_cut_copper_slab weathered_cut_copper_stairs"),
        ("minecraft:block.note_block.xylophone", "
            bone_block"),
    ];
    let sounds = SOUNDS.get_or_init(|| {
        let mut sounds = HashMap::new();
        for &(sound, names) in GROUPS {
            for name in names.split_ascii_whitespace() {
                sounds.insert(name, sound);
            }
        }
        sounds
    });
    sounds.get(id).copied().unwrap_or("minecraft:block.note_block.harp")
}

/// Fallback for levels where a placement preview is unavailable (parked or unloaded).
/// Use the vanilla table and CobblemonBlocks declarations, including copied stair and log properties.
fn shelf_instrument(id: &str) -> &'static str {
    if let Some(name) = id.strip_prefix("minecraft:") {
        return vanilla_shelf_instrument(name);
    }
    match id {
        "cobblemon:hearty_grain_bale"
            => "minecraft:block.note_block.banjo",
        "cobblemon:black_tumblestone_block" | "cobblemon:black_tumblestone_brick_slab"
        | "cobblemon:black_tumblestone_brick_wall" | "cobblemon:black_tumblestone_bricks"
        | "cobblemon:chiseled_black_tumblestone_bricks" | "cobblemon:chiseled_polished_black_tumblestone"
        | "cobblemon:chiseled_polished_sky_tumblestone" | "cobblemon:chiseled_polished_tumblestone"
        | "cobblemon:chiseled_sky_tumblestone_bricks" | "cobblemon:chiseled_tumblestone_bricks"
        | "cobblemon:dripstone_moon_stone_ore" | "cobblemon:nether_fire_stone_ore"
        | "cobblemon:polished_black_tumblestone" | "cobblemon:polished_black_tumblestone_slab"
        | "cobblemon:polished_black_tumblestone_wall" | "cobblemon:polished_sky_tumblestone"
        | "cobblemon:polished_sky_tumblestone_slab" | "cobblemon:polished_sky_tumblestone_wall"
        | "cobblemon:polished_tumblestone" | "cobblemon:polished_tumblestone_slab" | "cobblemon:polished_tumblestone_wall"
        | "cobblemon:sky_tumblestone_block" | "cobblemon:sky_tumblestone_brick_slab"
        | "cobblemon:sky_tumblestone_brick_wall" | "cobblemon:sky_tumblestone_bricks"
        | "cobblemon:smooth_black_tumblestone" | "cobblemon:smooth_black_tumblestone_slab"
        | "cobblemon:smooth_sky_tumblestone" | "cobblemon:smooth_sky_tumblestone_slab" | "cobblemon:smooth_tumblestone"
        | "cobblemon:smooth_tumblestone_slab" | "cobblemon:terracotta_sun_stone_ore" | "cobblemon:tumblestone_block"
        | "cobblemon:tumblestone_brick_slab" | "cobblemon:tumblestone_brick_wall" | "cobblemon:tumblestone_bricks"
            => "minecraft:block.note_block.basedrum",
        "cobblemon:apricorn_door" | "cobblemon:apricorn_fence" | "cobblemon:apricorn_log" | "cobblemon:apricorn_planks"
        | "cobblemon:apricorn_slab" | "cobblemon:apricorn_stairs" | "cobblemon:apricorn_trapdoor"
        | "cobblemon:apricorn_wood" | "cobblemon:disc_shelf" | "cobblemon:lectern" | "cobblemon:saccharine_door"
        | "cobblemon:saccharine_fence" | "cobblemon:saccharine_fence_gate" | "cobblemon:saccharine_log"
        | "cobblemon:saccharine_log_slathered" | "cobblemon:saccharine_planks" | "cobblemon:saccharine_pressure_plate"
        | "cobblemon:saccharine_slab" | "cobblemon:saccharine_stairs" | "cobblemon:saccharine_trapdoor"
        | "cobblemon:saccharine_wood" | "cobblemon:stripped_apricorn_log" | "cobblemon:stripped_apricorn_wood"
        | "cobblemon:stripped_saccharine_log" | "cobblemon:stripped_saccharine_wood"
            => "minecraft:block.note_block.bass",
        "cobblemon:dawn_stone_block" | "cobblemon:dusk_stone_block" | "cobblemon:fire_stone_block"
        | "cobblemon:ice_stone_block" | "cobblemon:leaf_stone_block" | "cobblemon:moon_stone_block"
        | "cobblemon:shiny_stone_block" | "cobblemon:sun_stone_block" | "cobblemon:thunder_stone_block"
        | "cobblemon:water_stone_block"
            => "minecraft:block.note_block.bit",
        _ => "minecraft:block.note_block.harp",
    }
}

#[test]
fn shelf_uses_the_instrument_below_it() {
    assert_eq!(shelf_instrument("minecraft:air"), "minecraft:block.note_block.bit");
    assert_eq!(shelf_instrument("minecraft:oxidized_copper"), "minecraft:block.note_block.trumpet_oxidized");
    assert_eq!(shelf_instrument("minecraft:black_stained_glass"), "minecraft:block.note_block.hat");
    assert_eq!(shelf_instrument("minecraft:dragon_head"), "minecraft:block.note_block.imitate.ender_dragon");
    assert_eq!(shelf_instrument("cobblemon:apricorn_stairs"), "minecraft:block.note_block.bass");
    assert_eq!(shelf_instrument("minecraft:gold_block"), "minecraft:block.note_block.bell");
    assert_eq!(shelf_instrument("cobblemon:saccharine_planks"), "minecraft:block.note_block.bass");
    assert_eq!(shelf_instrument("cobblemon:nether_fire_stone_ore"), "minecraft:block.note_block.basedrum");
    assert_eq!(shelf_instrument("other:gold_block"), "minecraft:block.note_block.harp");
}

// The real note block sits one block above the shelf. Previewing a note block
// at the shelf instead queries the block below it without placing or updating anything.
// Head instruments only work above notes, so also probe below a possible head.
// shortcut: engine-blocked: a parked level cannot preview placement and custom_head
// sounds require the head's own data. The SDK does not expose BlockState.instrument.
fn other_mod_sound(host: &mut dyn ServerHost, level: LevelRef, [x, y, z]: [i32; 3], original: mod_api::BlockState) -> Option<String> {
    if level.block_state(&*host, [x, y - 2, z])? != original { return None; }
    let note = host.block_key("minecraft:note_block")?;
    let mut preview = |height| {
        let pos = mod_api::BlockPos::new(x, height, z);
        let ctx = mod_api::PlacementContext::new(pos, mod_api::Direction::Up, None);
        let state = level.state_for_placement(host, note, &ctx).ok()??;
        let text = host.block_state_string(state)?;
        Some(prop(&text, "instrument"))
    };
    let name = preview(y - 1)?;
    if name == "harp" {
        if let Some(sound) = preview(y - 3).and_then(|head| head_sound(&head)) {
            return Some(sound);
        }
    }
    if !mod_api::NoteInstrument::ALL.iter().any(|instrument| instrument.name() == name) { return None; }
    Some(format!("minecraft:block.note_block.{name}"))
}

fn head_sound(name: &str) -> Option<String> {
    let mob = match name {
        "dragon" => "ender_dragon",
        "zombie" | "skeleton" | "creeper" | "wither_skeleton" | "piglin" => name,
        _ => return None,
    };
    Some(format!("minecraft:block.note_block.imitate.{mob}"))
}

#[test]
fn shelf_preview_does_not_use_the_block_under_a_head() {
    assert_eq!(head_sound("dragon").as_deref(), Some("minecraft:block.note_block.imitate.ender_dragon"));
    assert_eq!(head_sound("piglin").as_deref(), Some("minecraft:block.note_block.imitate.piglin"));
    assert!(head_sound("bell").is_none());
    assert!(head_sound("custom_head").is_none());
}

/// NoteBlockMixin: a note block on top of a disc shelf plays the shelf's chord (NOTE_SLOT_TO_SEMITONE, an octave
/// up with slot 1 filled, down with slot 12) and not its own note. The sounds play in the server tick.
pub fn note_block_play(level: &dyn LevelHost, ev: &mut NoteBlockPlayEvent<'_>) -> Flow {
    let pos = [ev.pos.x, ev.pos.y, ev.pos.z];
    let shelf = [pos[0], pos[1] - 1, pos[2]];
    let Some(state) = level.block_state(shelf) else { return Flow::Continue };
    if level.state_block(state) != Some(DISC_SHELF) {
        return Flow::Continue;
    }
    let dim = ev.dimension.key().id().to_owned();
    let filled = SHELVES.lock().unwrap().as_ref().and_then(|m| m.get(&(dim.clone(), shelf)).copied()).unwrap_or(0);
    let below = level.block_state([pos[0], pos[1] - 2, pos[2]]);
    let id = below.and_then(|s| level.state_block(s)).unwrap_or("minecraft:air");
    let sound = shelf_instrument(id);
    let preview = below.filter(|_| !id.starts_with("minecraft:") && !id.starts_with("cobblemon:"));
    let mut p = PULSES.lock().unwrap();
    // lastNotePulseTick: once per shelf per tick.
    if !p.iter().any(|(d, at, _, _, _)| *d == dim && *at == pos) {
        p.push((dim, pos, sound, filled, preview));
    }
    ev.cancelled = true;
    Flow::Cancel
}

/// Slot â†’ semitone (C = 0).
const NOTE_SLOTS: [(usize, i32); 12] = [(0, 5), (2, 4), (4, 3), (6, 2), (8, 1), (10, 0), (3, 11), (5, 10), (7, 9), (9, 8), (11, 7), (13, 6)];

/// Server tick: the queued shelf chords.
pub fn tick(host: &mut dyn ServerHost) {
    let pulses = std::mem::take(&mut *PULSES.lock().unwrap());
    for (dim, pos, sound, filled, preview) in pulses {
        let Some(level) = host.level(&dim) else { continue };
        let resolved = preview.and_then(|state| other_mod_sound(host, level, pos, state));
        let sound = resolved.as_deref().unwrap_or(sound);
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
        Some(level.state_with_property(ev.state, "facing", opposite(looking(crate::blocks::placement_yaw(ev.context.source)))).and_then(|s| level.state_with_property(s, "emit_light", "false")))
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
    fn block_entity_submit(&self, host: &dyn ClientHost, ev: &mut BlockEntitySubmitEvent<'_>) {
        let Some(Some(mut stack)) = view(host, &ev.entity.nbt).into_iter().next() else { return };
        let state = host.block_state_string(ev.state).unwrap_or_default();
        if pokedex_colour(&stack.item().id(host)).is_some() {
            select_display_model(&mut stack, lectern_variant(&state));
        }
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

#[cfg(test)]
#[test]
fn lectern_and_display_case_models_keep_inventory_fallbacks() {
    let check = |raw: &str, item: &str, variants: &[(&str, &str)]| {
        let data: serde_json::Value = serde_json::from_str(raw).unwrap();
        let selector = &data["model"];
        assert_eq!(selector["property"], "minecraft:custom_model_data");
        assert_eq!(selector["index"], 0);
        assert_eq!(selector["fallback"]["model"], format!("cobblemon:item/{item}"));
        for &(key, suffix) in variants {
            let case = selector["cases"].as_array().unwrap().iter().find(|c| c["when"] == key).unwrap();
            assert_eq!(case["model"]["model"], format!("cobblemon:item/{item}{suffix}"));
        }
    };
    let variants = [
        (lectern_variant("cobblemon:lectern[facing=east,emit_light=false]"), "_model_flat_off"),
        (lectern_variant("cobblemon:lectern[emit_light=true,facing=south]"), "_model_flat"),
    ];
    macro_rules! dex {
        ($($color:literal),+) => { $(
            check(include_str!(concat!("../../assets/cobblemon/items/pokedex_", $color, ".json")),
                  concat!("pokedex_", $color), &variants);
        )+ };
    }
    dex!("black", "blue", "green", "pink", "red", "white", "yellow");
    check(include_str!("../../assets/cobblemon/items/relic_coin_pouch.json"), "relic_coin_pouch", &[("cobblemon:case", "_case")]);
}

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
fn looks_at(host: &dyn ServerHost, level: LevelRef, player: PlayerRef, pos: [i32; 3]) -> bool {
    let e = player.entity();
    let Some([lo, hi]) = e.bounding_box(host) else { return false };
    if !(0..3).all(|i| hi[i] > pos[i] as f64 - 5.0 && lo[i] < pos[i] as f64 + 6.0) {
        return false;
    }
    let (Some(eye), Some(dir)) = (e.eye_position(host), e.view_vector(host)) else { return false };
    let range = host.living(e).and_then(|l| l.attribute_value(host, "minecraft:block_interaction_range")).unwrap_or(4.5);
    let end: [f64; 3] = std::array::from_fn(|i| eye[i] + dir[i] * range);
    level.clip(host, eye, end, mod_api::ClipBlock::Outline, mod_api::ClipFluid::Any).is_some_and(|h| h.block == pos)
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

static FLAT: std::sync::LazyLock<Mutex<HashMap<String, bool>>> = std::sync::LazyLock::new(Default::default);

pub(crate) fn reset_models() { FLAT.lock().unwrap().clear(); }

fn generated_parent(id: &str, read: impl Fn(&str, &str) -> Option<serde_json::Value>) -> Option<bool> {
    let item = read("items", id)?;
    // Classify a dynamic model only when every possible choice agrees. FLAT caches
    // the answer per id, so a stack-dependent guess would affect unrelated stacks.
    let mut budget = 64;
    branch_flat(&item["model"], &read, &mut budget)
}

fn branch_flat(model: &serde_json::Value, read: &impl Fn(&str, &str) -> Option<serde_json::Value>, budget: &mut usize) -> Option<bool> {
    *budget = budget.checked_sub(1)?;
    let ty = model["type"].as_str()?;
    match ty.strip_prefix("minecraft:").unwrap_or(ty) {
        "condition" => {
            let flat = branch_flat(&model["on_true"], read, budget)?;
            return (flat == branch_flat(&model["on_false"], read, budget)?).then_some(flat);
        }
        kind @ ("select" | "range_dispatch") => {
            let flat = branch_flat(&model["fallback"], read, budget)?;
            let field = if kind == "select" { "cases" } else { "entries" };
            for branch in model[field].as_array()? {
                if flat != branch_flat(&branch["model"], read, budget)? { return None; }
            }
            return Some(flat);
        }
        "model" => {}
        _ => return None,
    }
    let mut path = model["model"].as_str()?.to_owned();
    for _ in 0..16 {
        match path.strip_prefix("minecraft:").unwrap_or(&path) {
            "item/generated" | "builtin/generated" => return Some(true),
            "block/block" => return Some(false),
            _ => {}
        }
        *budget = budget.checked_sub(1)?;
        let json = read("models", &path)?;
        if json.get("elements").is_some() { return Some(false); }
        path = json["parent"].as_str()?.to_owned();
    }
    None
}

fn flat_block_item(host: &dyn ClientHost, id: &str) -> bool {
    if let Some(v) = FLAT.lock().unwrap().get(id) { return *v; }
    let flat = generated_parent(id, |dir, key| {
        let (ns, path) = key.split_once(':').unwrap_or(("minecraft", key));
        let at = mod_api::Identifier::from_parts(ns, &format!("{dir}/{path}.json")).ok()?;
        serde_json::from_slice(&host.resource(mod_api::PackType::ClientResources, &at)?).ok()
    }).unwrap_or(false);
    FLAT.lock().unwrap().insert(id.to_string(), flat);
    flat
}

#[test]
fn display_flat_and_solid_models() {
    let read = |dir: &str, key: &str| match dir {
        "items" => Some(serde_json::json!({"model":{"type":"minecraft:model","model":key}})),
        _ if key == "door" => serde_json::from_str(include_str!("../../assets/cobblemon/models/item/apricorn_door.json")).ok(),
        _ if key == "stone" => Some(serde_json::json!({"elements":[{}]})),
        _ => Some(serde_json::json!({"parent":key})),
    };
    assert_eq!(generated_parent("door", read), Some(true));
    assert_eq!(generated_parent("stone", read), Some(false));
    assert_eq!(generated_parent("cycle", read), None);
}

#[test]
fn display_dynamic_models_require_unanimous_parents() {
    use serde_json::json;
    let flat = json!({"type":"minecraft:model","model":"minecraft:item/generated"});
    let solid = json!({"type":"model","model":"block/block"});
    let read = |_: &str, _: &str| None;
    let mut model = json!({"type":"minecraft:select", "cases":[{"model":flat}], "fallback":{
        "type":"condition","on_true":flat,"on_false":flat}});
    assert_eq!(branch_flat(&model, &read, &mut 64), Some(true));
    assert_eq!(branch_flat(&model, &read, &mut 2), None);
    model["fallback"]["on_false"] = solid.clone();
    assert_eq!(branch_flat(&model, &read, &mut 64), None);
    let ranges = json!({"type":"range_dispatch","entries":[{"model":solid}],"fallback":solid});
    assert_eq!(branch_flat(&ranges, &read, &mut 64), Some(false));
}
