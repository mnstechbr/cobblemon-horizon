//! The TM Machine (TMMachineBlock, TMMachineBlockEntity, TMMachineMenu, TMMachineScreen, SetActiveTMPacket,
//! SetTMMachineContainerDataPacket): pick a TM the player has learned (or one every player has), put a blank TM and
//! the TM's recipe in, and Start burns a TM over 200 progress (2 a tick), crafts it 10 ticks later and resets 4 after
//! that. Redstone power starts it and keeps it running in batches.
use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::{
    AnalogOutputEvent, BlockEntityPart, BlockEntityTickEvent, BlockEntityTicksEvent, BlockEntityUpdateTagEvent, BlockPart, BlockState,
    BlockUpdateFlags, ClientHost, Compound, DrawContext, Flow, HasAnalogOutputEvent, Host, IPayloadContext, IPayloadHandler, Identifier,
    InteractionResult, ItemStack, LevelHost, LevelRef, MenuButtonEvent, MenuContainer, MenuPart, MenuQuickMoveEvent, MenuSlotRulesEvent,
    ModContainer, PayloadBytes, PayloadHandleError, PayloadId, Registrar, Screen, ScreenClickEvent, ScreenDrawEvent, ScreenEvent, ServerHost,
    SoundSource, StateForPlacementEvent, Tag, UseWithoutItemEvent,
};

use super::tm::{self, Tm};

pub const BLOCK: &str = "cobblemon:tm_machine";
const MENU: &str = "cobblemon:tm_machine";
/// Server to client: the TM ids (`cobblemon:<id>`) this player may pick (TMMoveData.learnedTMs).
pub const LEARNED: &str = "cobblemon:tm_learned";

const SLOTS: usize = 5;
const RESULT: usize = 0;
const BLANK: usize = 1;
const INGREDIENTS: std::ops::Range<usize> = 2..5;
const BLANK_TM: &str = "cobblemon:blank_tm";

const BURN_PROGRESS_PER_TICK: i32 = 2;
const BURN_TOTAL_TIME: i32 = 200;
/// TMMachineScreen.CRAFT_TICKS and RESET_DISC_TICKS.
const CRAFT_TICKS: i32 = 10;
const RESET_DISC_TICKS: i32 = 4;
const TOTAL_PROCESS_TIME: i32 = BURN_TOTAL_TIME + (CRAFT_TICKS + RESET_DISC_TICKS) * BURN_PROGRESS_PER_TICK;

/// Menu data slots: TMMachineBlockEntity's six, then the selected TM (its index in tm::all() plus one, 0 for none)
/// so the screen knows it without SynchronizeActiveTMPacket.
const PROGRESS: usize = 0;
const ACTIVE: usize = 1;
const REPEAT: usize = 2;
const SELECTED: usize = 6;
const DATA: usize = 7;

/// Screen layout (TMMachineScreen, 191x226).
const WIDTH: f32 = 191.0;
const HEIGHT: f32 = 226.0;

static SIGNALS: Mutex<Option<HashMap<(String, [i32; 3]), i32>>> = Mutex::new(None);

pub(crate) fn register(r: &mut dyn Registrar) {
    let be = r.block_entity_type(BLOCK).blocks(&[BLOCK]).build();
    if let Err(e) = r.block_entity_part(&be, Machine) {
        eprintln!("[cobblemon] tm machine block entity: {e}");
    }
    // block_entity_part attaches Machine's BlockPart too.
    let block = r.block_key(BLOCK);
    // BaseContainerBlockEntity is no WorldlyContainer: every side reaches every slot, under TMMachineBlockInventory's
    // canTakeItem (the result only) and canPlaceItem.
    super::hopper::register(r, &be, super::hopper::Rules { slots: SLOTS, max: 99, place: may_place, take: |slot, _| slot == RESULT });
    let all: Vec<usize> = (0..SLOTS).collect();
    r.block_container(&block, ModContainer {
        facing: None,
        slots: SLOTS,
        faces: std::array::from_fn(|_| all.clone()),
        inputs: vec![BLANK, 2, 3, 4],
        outputs: vec![RESULT],
        menu: Some(MENU.to_owned()),
    });
    r.menu_part(MENU, Machine);
}

fn centre(pos: [i32; 3]) -> [f64; 3] {
    [pos[0] as f64 + 0.5, pos[1] as f64, pos[2] as f64 + 0.5]
}

fn str_of(nbt: &Compound, key: &str) -> Option<String> {
    match nbt.get(&key.into()) {
        Some(Tag::String(s)) => Some(s.to_string_lossy().to_string()),
        _ => None,
    }
}

fn level_of(host: &dyn ServerHost, nbt: &Compound, pos: [i32; 3]) -> Option<LevelRef> {
    if let Some(level) = str_of(nbt, "dim").and_then(|d| host.level(&d)) {
        return Some(level);
    }
    host.levels().list_levels().into_iter().find(|l| {
        l.block_state(host, pos).and_then(|s| host.block_state_string(s)).is_some_and(|s| s.starts_with("cobblemon:tm_machine["))
    })
}

/// The state at `pos` with these properties changed, written with UPDATE_ALL (setBlockAndUpdate).
fn set_props(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], changes: &[(&str, &str)]) {
    let Some(state) = level.block_state(&*host, pos) else { return };
    let Some(s) = host.block_state_string(state) else { return };
    let Some((block, props)) = s.trim_end_matches(']').split_once('[') else { return };
    let new: Vec<String> = props
        .split(',')
        .map(|kv| match kv.split_once('=').and_then(|(k, _)| changes.iter().find(|(c, _)| *c == k)) {
            Some((k, v)) => format!("{k}={v}"),
            None => kv.to_owned(),
        })
        .collect();
    let new = format!("{block}[{}]", new.join(","));
    if new != s {
        if let Some(id) = host.block_state_id(&new) {
            let _ = level.set_block(host, pos, id, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
        }
    }
}

fn fits(host: &dyn Host, cond: &str, item: &str) -> bool {
    crate::cooking::host_fits(host)(item, cond)
}

/// TMMachineBlockInventory.canPlaceItem: only while burning or powered, a blank TM in its slot and the selected
/// TM's recipe ingredient in each ingredient slot.
fn may_place(host: &mut dyn ServerHost, at: &mod_api::BlockSide, be: mod_api::BlockEntityRef, slot: usize, r: &mod_api::ItemResource) -> bool {
    let data = be.data_slots(&*host).unwrap_or_default();
    let active = data.get(ACTIVE) == Some(&1);
    if !(active || at.level.has_neighbor_signal(&*host, at.pos)) {
        return false;
    }
    let Some(t) = selected(&data) else { return false };
    let id = r.item().id(&*host);
    match slot {
        BLANK => id == BLANK_TM,
        s if INGREDIENTS.contains(&s) => t.clamped_recipe().get(s - INGREDIENTS.start).is_some_and(|(cond, _)| fits(&*host, cond, &id)),
        _ => false,
    }
}

fn selected(data: &[i32]) -> Option<&'static Tm> {
    let i = *data.get(SELECTED)?;
    (i > 0).then(|| tm::all().get(i as usize - 1)).flatten()
}

/// TechnicalMachine.isPassivelyObtained || learned.
fn may_pick(t: &Tm, learned: &[String]) -> bool {
    t.passive || learned.iter().any(|l| l == &format!("cobblemon:{}", t.id))
}

/// canCraftSelectedTM: the result slot empty or holding the same TM with room, a blank TM, and each ingredient in
/// its slot with enough of it.
fn can_craft(host: &dyn Host, items: &[Option<ItemStack>], t: &Tm) -> bool {
    let output_ok = match &items[RESULT] {
        None => true,
        Some(r) => {
            r.count() < host.max_stack_size(r.item()).unwrap_or(64) && tm::stack_move(host, r).as_deref() == Some(t.mv)
        }
    };
    output_ok && has_cost(host, items, t)
}

fn has_cost(host: &dyn Host, items: &[Option<ItemStack>], t: &Tm) -> bool {
    let blank = items[BLANK].as_ref().is_some_and(|s| s.item().id(host) == BLANK_TM);
    blank
        && t.clamped_recipe().iter().enumerate().all(|(i, (cond, count))| {
            items[INGREDIENTS.start + i].as_ref().is_some_and(|s| fits(host, cond, &s.item().id(host)) && s.count() >= *count)
        })
}

/// craftTM: one blank and the recipe's counts used, the TM into the result slot, the craft sound. True when the
/// result slot was empty, where Cobblemon calls setTint(type hue, 0.8).
fn craft(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], items: &mut [Option<ItemStack>], t: &Tm) -> bool {
    if !can_craft(&*host, items, t) {
        return false;
    }
    let tinted = items[RESULT].is_none();
    items[BLANK] = items[BLANK].take().and_then(|s| s.shrink(1));
    for (i, (_, count)) in t.clamped_recipe().iter().enumerate() {
        let slot = INGREDIENTS.start + i;
        items[slot] = items[slot].take().and_then(|s| s.shrink(*count));
    }
    items[RESULT] = match items[RESULT].take() {
        None => tm::create_stack(&*host, t.mv, 1),
        Some(mut r) => {
            let _ = r.grow(1);
            Some(r)
        }
    };
    level.play_sound(host, "cobblemon:block.tm_machine.craft", [pos[0] as f64 + 0.5, pos[1] as f64 + 0.5, pos[2] as f64 + 0.5], SoundSource::Blocks, 1.0, 1.0);
    tinted
}

/// TintBlockEntity.setTint(hue, opacity): each channel moved toward white by 1 - opacity.
fn tint(hue: u32, opacity: f32) -> i32 {
    let ch = |shift: u32| ((((hue >> shift) & 0xFF) as f32 * opacity + 255.0 * (1.0 - opacity)) as u32) << shift;
    (ch(16) | ch(8) | ch(0)) as i32
}

/// Client copy of each machine's tint (TintBlockEntity.tint), read by the block colour of the dispensed models.
static TINTS: Mutex<Option<HashMap<[i32; 3], u32>>> = Mutex::new(None);

struct Tint;

impl mod_api::BlockTintSource for Tint {
    fn color(&self, _: &BlockState, _: &dyn mod_api::BlockMetadata) -> u32 {
        0xFFFF_FFFF
    }

    fn color_in_world(&self, _: &BlockState, _: &dyn mod_api::BlockMetadata, _: &dyn mod_api::BlockAndTintGetter, pos: [i32; 3]) -> u32 {
        0xFF00_0000 | TINTS.lock().unwrap().as_ref().and_then(|t| t.get(&pos).copied()).unwrap_or(0xFFFFFF)
    }
}

/// CobblemonClient.registerColors for the TM Machine.
pub fn tint_sources(ev: &mut mod_api::RegisterBlockTintSourcesEvent<'_>) {
    ev.sources.register(vec![mod_api::TintLayer::Source(std::sync::Arc::new(Tint))], vec![BLOCK.into()]);
}

struct Machine;

#[mod_api::horizon_part]
impl BlockPart for Machine {
    /// getStateForPlacement: facing the placer, empty, idle, shut, waterlogged in water.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let facing = match ((crate::blocks::placement_yaw(ev.context.source) / 90.0 + 0.5).floor() as i32) & 3 {
            0 => "north",
            1 => "east",
            2 => "south",
            _ => "west",
        };
        let mut s = Some(ev.state);
        for (k, v) in [("facing", facing), ("empty", "true"), ("active", "false"), ("open", "false"), ("dispensed", "false")] {
            s = s.and_then(|s| level.state_with_property(s, k, v));
        }
        Some(s.map(|s| crate::blocks::waterlogged(level, s, &ev.fluid)))
    }

    /// useWithoutItem: crouching opens or shuts the lid; otherwise the menu opens (and the player is told which
    /// TMs they may pick).
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let level = host.level(click.dimension.key().id())?;
        let player = host.player(click.player)?;
        let pos = click.pos;
        if player.is_secondary_use_active(&*host) == Some(true) {
            let open = level.block_property(&*host, pos, "open").as_deref() == Some("true");
            set_props(host, level, pos, &[("open", if open { "false" } else { "true" })]);
            let sound = if open { "cobblemon:block.tm_machine.close" } else { "cobblemon:block.tm_machine.open" };
            level.play_sound(host, sound, centre(pos), SoundSource::Blocks, 1.0, 1.0);
        } else {
            // awardRecipes(tm_machine) when the book lacks it (a known recipe adds nothing).
            let _ = player.award_recipes(host, &["cobblemon:tm_machine"]);
            let entity = host.block_entity(level, pos)?;
            if let Some(dim) = level.dimension().id(&*host) {
                let mut tag = Compound::new();
                tag.insert("dim".into(), Tag::String(dim.as_str().into()));
                let _ = entity.merge_data(host, tag);
            }
            let learned = tm::learned(host, click.player);
            let unlock_all = crate::config::get().unlockAllMoveDexMovesByDefault;
            let msg = serde_json::json!({"learned": learned, "unlockAll": unlock_all}).to_string();
            let _ = player.send_payload(host, &PayloadId(LEARNED.into()), PayloadBytes(msg.into_bytes()));
            let _ = player.open_menu(host, entity);
        }
        Some(InteractionResult::Success)
    }

    fn has_analog_output(&self, level: &dyn LevelHost, ev: &mut HasAnalogOutputEvent) {
        if level.state_block(ev.state) == Some(BLOCK) {
            ev.output = true;
        }
    }

    fn analog_output(&self, level: &dyn LevelHost, ev: &mut AnalogOutputEvent) {
        if level.state_block(ev.state) == Some(BLOCK) {
            let key = (ev.dimension.key().id().to_owned(), [ev.pos.x, ev.pos.y, ev.pos.z]);
            ev.output = SIGNALS.lock().unwrap().as_ref().and_then(|m| m.get(&key).copied()).unwrap_or(0);
        }
    }
}

#[mod_api::horizon_part]
impl BlockEntityPart for Machine {
    fn block_entity_ticks(&self, _: &dyn Host, ev: &mut BlockEntityTicksEvent<'_>) {
        if ev.block == BLOCK {
            ev.ticks = true;
        }
    }

    fn block_entity_client_ticks(&self, _: &dyn ClientHost, ev: &mut mod_api::BlockEntityClientTicksEvent<'_>) {
        ev.ticks |= ev.block == BLOCK;
    }

    /// TMMachineBlockEntity.clientTick: the burn loop while burning (the ACTIVE state, which the server tick keeps
    /// equal to BURN_ACTIVE; the client copy holds no container data).
    fn block_entity_client_tick(&self, host: &mut dyn ClientHost, ev: &mut mod_api::BlockEntityClientTickEvent<'_>) {
        const LOOP: &str = "cobblemon:block.tm_machine.burn_loop";
        crate::sound::block_ticked(ev.pos);
        let burning = host.block_state_string(ev.state).is_some_and(|s| s.contains("active=true"));
        if !burning {
            crate::sound::block_stop(&*host, ev.pos, LOOP);
        } else if !crate::sound::block_active(&*host, ev.pos, LOOP) {
            crate::sound::block_play(&*host, ev.pos, LOOP, 1.0, 1.0);
        }
    }

    /// TMMachineBlockEntity.serverTick, with setChanged's EMPTY / DISPENSED / ACTIVE state and the comparator output.
    fn block_entity_tick(&self, host: &mut dyn ServerHost, ev: &mut BlockEntityTickEvent<'_>) {
        let pos = ev.pos;
        let Some(level) = level_of(&*host, &ev.entity.nbt, pos) else { return };
        if ev.entity.data.len() < DATA {
            ev.entity.data.resize(DATA, 0);
        }
        if ev.entity.items.len() < SLOTS {
            return;
        }
        // The selected TM is saved as activeMove; the data slot follows it after a reload.
        let active_move = str_of(&ev.entity.nbt, "activeMove").unwrap_or_default();
        let mut data: Vec<i32> = ev.entity.data.clone();
        let mut items: Vec<Option<ItemStack>> = ev.entity.items.clone();
        data[SELECTED] = tm::all().iter().position(|t| t.mv == active_move).map_or(0, |i| i as i32 + 1);
        data[3..6].copy_from_slice(&pos);
        let powered = level.has_neighbor_signal(&*host, pos);
        let t = selected(&data);
        // TMMachineMenu.slotChanged: while burning, taking the blank or an ingredient away stops it.
        if data[ACTIVE] == 1 && data[PROGRESS] < BURN_TOTAL_TIME && !t.is_some_and(|t| has_cost(&*host, &items, t)) {
            data[ACTIVE] = 0;
            data[PROGRESS] = 0;
        }
        if data[ACTIVE] == 1 && data[PROGRESS] < TOTAL_PROCESS_TIME {
            data[PROGRESS] += if data[PROGRESS] >= BURN_TOTAL_TIME { 1 } else { BURN_PROGRESS_PER_TICK };
        }
        // Powered and idle: start when the selected TM can be crafted.
        if powered && data[ACTIVE] == 0 && t.is_some_and(|t| can_craft(&*host, &items, t)) {
            data[ACTIVE] = 1;
            data[PROGRESS] = 0;
        }
        let post = (data[PROGRESS] - BURN_TOTAL_TIME).max(0);
        if post > 0 {
            if post == CRAFT_TICKS {
                if let Some(t) = t {
                    if craft(host, level, pos, &mut items, t) {
                        let hue = crate::battle::ui::TYPES.iter().find(|(k, _)| *k == t.kind).map_or(0xFFFFFF, |(_, h)| *h);
                        ev.entity.nbt.insert("tint".into(), Tag::Int(tint(hue, 0.8)));
                        host.block_entity_sync(pos);
                    }
                }
            }
            if post >= CRAFT_TICKS + RESET_DISC_TICKS {
                data[PROGRESS] = 0;
                let keep = powered && t.is_some_and(|t| can_craft(&*host, &items, t));
                data[ACTIVE] = keep as i32;
            }
        }
        // getAnalogOutputSignal.
        let signal = if data[ACTIVE] == 1 {
            ((data[PROGRESS] as f32 / TOTAL_PROCESS_TIME as f32 * 15.0) as i32).clamp(0, 15)
        } else if data[REPEAT] == 0 {
            if t.is_some_and(|t| can_craft(&*host, &items, t)) { 15 } else { 0 }
        } else {
            let blocked = t.is_some_and(|t| {
                items[RESULT].as_ref().is_some_and(|r| {
                    tm::stack_move(&*host, r).as_deref() != Some(t.mv) || r.count() >= host.max_stack_size(r.item()).unwrap_or(64)
                })
            });
            if blocked { 8 } else { 4 }
        };
        if let Some(dim) = level.dimension().id(&*host) {
            SIGNALS.lock().unwrap().get_or_insert_with(HashMap::new).insert((dim, pos), signal);
        }
        let (empty, dispensed, active) = (items[BLANK].is_none(), items[RESULT].is_some(), data[ACTIVE] == 1);
        if ev.entity.data != data {
            ev.entity.data = data;
        }
        if post == CRAFT_TICKS {
            ev.entity.items = items;
        }
        let b = |v: bool| if v { "true" } else { "false" };
        set_props(host, level, pos, &[("empty", b(empty)), ("dispensed", b(dispensed)), ("active", b(active))]);
    }

    fn block_entity_update_tag(&self, ev: &mut BlockEntityUpdateTagEvent<'_>) -> Option<Compound> {
        let mut tag = Compound::new();
        for key in ["activeMove", "tint"] {
            if let Some(v) = ev.entity.nbt.get(&key.into()) {
                tag.insert(key.into(), v.clone());
            }
        }
        Some(tag)
    }

    fn block_entity_data_received(&self, host: &dyn ClientHost, ev: &mut mod_api::BlockEntityDataReceivedEvent<'_>) {
        if let (Some(Tag::Int(t)), Some(pos)) = (ev.tag.get(&"tint".into()), ev.entity.position(host)) {
            TINTS.lock().unwrap().get_or_insert_with(HashMap::new).insert(pos, *t as u32);
        }
    }

    /// TMMachineMenu: the result, blank and three ingredient slots over the inventory at (15, 144).
    fn screen(&self, _: &dyn Host, ev: &mut ScreenEvent<'_>) -> Option<Screen> {
        if ev.block != BLOCK {
            return None;
        }
        let (x, y) = (15.0, 144.0);
        let mut slots = vec![crate::blocks::screen_slot([x + 37.0, y - 28.0]), crate::blocks::screen_slot([x + 90.0, y - 28.0])];
        for i in 0..3 {
            slots.push(crate::blocks::screen_slot([x + 114.0 + 18.0 * i as f32, y - 28.0]));
        }
        Some(Screen {
            width: WIDTH,
            height: HEIGHT,
            slots,
            inventory_x: x,
            inventory_y: y,
            own_labels: true,
            own_background: true,
            recipe_book: None,
            recipe_book_toggle: None,
            ..Default::default()
        })
    }

    fn screen_draw(&self, host: &dyn ClientHost, ev: &mut ScreenDrawEvent<'_>) {
        if ev.block == BLOCK {
            draw(host, &mut *ev.draw, ev.origin, ev.data);
        }
    }

    fn screen_click(&self, host: &dyn ClientHost, ev: &mut ScreenClickEvent<'_>) -> Option<i32> {
        if ev.block != BLOCK || ev.right {
            return None;
        }
        click(host, ev.at, ev.data)
    }

    /// Button 0: SetTMMachineContainerDataPacket(BURN_ACTIVE, toggled), stopping resets progress. 1000 + i:
    /// SetActiveTMPacket for tm::all()[i], refused for a TM the player may not pick. 2000 + i: the held TM taught to
    /// party member i (TMPartySlotWidget). 9999: a press the screen took for itself.
    fn menu_button(&self, host: &mut dyn ServerHost, ev: &mut MenuButtonEvent<'_>) {
        let id = ev.context.id;
        let pos = ev.context.pos;
        if ev.entity.data.len() < DATA {
            ev.entity.data.resize(DATA, 0);
        }
        if id == 0 {
            if selected(&ev.entity.data).is_none() {
                return;
            }
            let was = ev.entity.data[ACTIVE];
            ev.entity.data[ACTIVE] = was ^ 1;
            if was == 1 {
                ev.entity.data[PROGRESS] = 0;
            }
        } else if (2000..2006).contains(&id) {
            teach(host, ev.context.player, (id - 2000) as usize, ev.carried);
        } else if (1000..2000).contains(&id) {
            let Some(t) = tm::all().get((id - 1000) as usize) else { return };
            let learned = tm::learned(host, ev.context.player);
            if !crate::config::get().unlockAllMoveDexMovesByDefault && !may_pick(t, &learned) {
                return;
            }
            ev.entity.nbt.insert("activeMove".into(), Tag::String(t.mv.into()));
            ev.entity.data[SELECTED] = (id - 1000) + 1;
            ev.entity.data[ACTIVE] = 0;
            ev.entity.data[PROGRESS] = 0;
            host.block_entity_sync(pos);
        }
    }

    /// quickMoveStack: from the machine to the inventory (the game's routing); from the inventory into the blank and
    /// ingredient slots, which the slot rules sort.
    fn menu_quick_move(&self, _: &mut dyn ServerHost, _: &mut MenuQuickMoveEvent<'_>) -> Flow {
        Flow::Continue
    }
}

/// TMPartySlotWidget.onClick on the server: the carried TM's move taught to a party member that can learn it and does
/// not know it, the TM used up (unless creative or infiniteTmUses).
fn teach(host: &mut dyn ServerHost, uuid: u128, i: usize, carried: &mut Option<ItemStack>) {
    let Some(player) = host.player(uuid) else { return };
    let Some(mv) = carried.as_ref().and_then(|s| tm::stack_move(&*host, s)) else { return };
    // i is the party slot (TMMachineScreen lays the gappy ClientParty out by index).
    let mut team = crate::party::load_slots(host, uuid);
    let Some(p) = team.get_mut(i).and_then(Option::as_mut) else { return };
    if !tm::tm_learnable(&p.species, &p.all_aspects(), &mv)
        || p.moves.iter().any(|m| m.id == mv)
        || p.benched.contains(&mv)
        || crate::evolution::relearnable(p).contains(&mv)
    {
        return;
    }
    tm::add_move(p, &mv);
    crate::party::save_slots(host, uuid, &team);
    if player.is_creative(&*host) != Some(true) && !crate::config::get().infiniteTmUses {
        *carried = carried.take().and_then(|s| s.shrink(1));
    }
    let _ = player.play_sound(host, "cobblemon:item.tm.use", SoundSource::Master, 1.0, 1.0);
    let _ = player.play_sound(host, "cobblemon:gui.move_learn", SoundSource::Master, 1.0, 1.0);
}

#[mod_api::horizon_part]
impl MenuPart for Machine {
    /// TMResultSlot takes nothing; BlankTMSlot only blank TMs.
    fn menu_slot_rules(&self, host: &dyn Host, ev: &mut MenuSlotRulesEvent<'_>) {
        if !matches!(ev.container, MenuContainer::Main) {
            return;
        }
        match ev.slot {
            RESULT => ev.may_place = false,
            BLANK => ev.may_place = ev.stack.item().id(host) == BLANK_TM,
            _ => {}
        }
    }
}

// ---- client: TMMachineScreen ----------------------------------------------------------------------------------

use crate::battle::ui::{argb, blit, style, text, TYPES};
use mod_api::{SoundPlay, Text};
use serde_json::Value;

const TYPE_MODE: u8 = 1;
const MOVE_MODE: u8 = 2;
const BURN_MODE: u8 = 3;
const SCREEN_SAVER_TIMEOUT_TICKS: u32 = 1200;
/// TMPartySlotWidget's teachable states.
const CAN_LEARN: u8 = 1;
const CANNOT_LEARN: u8 = 2;
const LEARNED_MOVE: u8 = 3;
/// ElementalType.secondaryColor in ElementalTypes order (TYPES' hues are the primaries).
const SECONDARY: [u32; 18] = [
    0xFFFBE2, 0xF99B1D, 0x50DDF9, 0xC6F554, 0xFFF257, 0x91F4F9, 0xF36A3F, 0xE568F4, 0xFFD057, 0xD5CCFA, 0xF69DD5, 0xE9FB5B, 0xEECB7A,
    0xC182F1, 0x47C7F7, 0x689EBF, 0xD6F7F3, 0xF5A7B7,
];

/// A ScrollingWidget (AbstractSelectionList) relative to the screen: x, y, width, height, row height, scrollbar x.
#[derive(Clone, Copy)]
struct List {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    row: f32,
    bar: f32,
}

const TYPE_LIST: List = List { x: 6.0, y: 11.0, w: 113.0, h: 100.0, row: 27.0, bar: 116.0 };
const MOVE_LIST: List = List { x: 4.0, y: 29.0, w: 115.0, h: 82.0, row: 26.0, bar: 116.0 };
const DESC_LIST: List = List { x: 125.0, y: 42.0, w: 60.0, h: 34.0, row: 6.0, bar: 183.0 };

/// Mth.clamp, which takes the minimum when it is above the maximum.
fn mclamp(v: f32, lo: f32, hi: f32) -> f32 {
    if v < lo { lo } else { v.min(hi) }
}

impl List {
    fn max_scroll(&self, n: usize) -> f32 {
        (n as f32 * self.row - (self.h - 4.0)).max(0.0)
    }
    fn over(&self, m: [f32; 2]) -> bool {
        m[0] >= self.x && m[0] <= self.x + self.w && m[1] >= self.y && m[1] <= self.y + self.h
    }
    fn row_top(&self, i: usize, scroll: f32) -> f32 {
        self.y - scroll + i as f32 * self.row
    }
    /// getEntryAtPosition.
    fn hit(&self, m: [f32; 2], scroll: f32, n: usize) -> Option<usize> {
        let k = (m[1] - self.y).floor() + scroll.trunc() - 4.0;
        if m[0] >= self.bar || m[0] < self.x || m[0] > self.x + self.w || k < 0.0 {
            return None;
        }
        let i = (k / self.row) as usize;
        (i < n).then_some(i)
    }
    fn thumb(&self, n: usize) -> f32 {
        mclamp(self.h * self.h / (n as f32 * self.row).max(1.0), 32.0, self.h - 8.0)
    }
    fn wheel(&self, scroll: &mut f32, n: usize, dy: f64) {
        *scroll = (*scroll - dy as f32 * self.row / 2.0).clamp(0.0, self.max_scroll(n));
    }
    /// mouseDragged on the scrollbar.
    fn drag(&self, scroll: &mut f32, n: usize, my: f32, dy: f32) {
        let max = self.max_scroll(n);
        *scroll = if my < self.y {
            0.0
        } else if my > self.y + self.h {
            max
        } else {
            (*scroll + dy * (max.max(1.0) / (self.h - self.thumb(n))).max(1.0)).clamp(0.0, max)
        };
    }
    /// renderScrollbar's vanilla look.
    fn scrollbar(&self, d: &mut dyn DrawContext, [ox, oy]: [f32; 2], scroll: f32, n: usize) {
        let max = self.max_scroll(n);
        if max <= 0.0 {
            return;
        }
        let th = self.thumb(n);
        let top = (scroll * (self.h - th) / max + self.y).max(self.y);
        d.fill([ox + self.bar, oy + self.y, 3.0, self.h], 0xFF4B4B4B);
        d.fill([ox + self.bar, oy + top, 3.0, th], 0xFF8D8D8D);
    }
}

#[derive(Default)]
struct Ui {
    learned: Vec<String>,
    unlock_all: bool,
    /// 0 until the menu's data arrives (initScreen), then TYPE_MODE, MOVE_MODE or BURN_MODE.
    mode: u8,
    sort: Option<&'static str>,
    pokemon: Option<usize>,
    /// tmList: indexes into tm::all().
    list: Vec<usize>,
    search: Option<EditBox>,
    focused: bool,
    scroll: [f32; 3],
    /// Which list's scrollbar the press grabbed (0 types, 1 moves, 2 description).
    dragging: Option<usize>,
    /// moveInfoTM, also the moves list's highlighted entry.
    info: Option<usize>,
    /// heldStackMove.
    held: Option<String>,
    /// The cursor's TM move and the machine's slots, read each tick.
    carried_move: Option<String>,
    slots: Vec<Option<ItemStack>>,
    memory: Vec<Option<String>>,
    pressed: bool,
    last_selected: i32,
    ticks: u32,
    tick: u64,
    saver_init: bool,
    logo: [f32; 2],
    slide: [bool; 2],
    logo_tint: u32,
    scan_y: f32,
    scan_offset: f32,
    frames: [u32; 2],
    mouse: [f32; 2],
    origin: [f32; 2],
    data: Vec<i32>,
    drawn: bool,
    open: bool,
}

static UI: Mutex<Option<Ui>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Ui) -> R) -> R {
    f(UI.lock().unwrap().get_or_insert_with(Ui::default))
}

use crate::commands::edit_box::EditBox;

pub struct LearnedHandler;

impl IPayloadHandler for LearnedHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let v: Value = serde_json::from_slice(&payload.0).unwrap_or_default();
        let learned = v["learned"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(String::from)).collect();
        with(|u| *u = Ui { learned, unlock_all: v["unlockAll"] == true, ..Ui::default() });
        Ok(())
    }
}

fn type_index(kind: &str) -> usize {
    TYPES.iter().position(|(k, _)| *k == kind).unwrap_or(0)
}

fn big(t: Text) -> Text {
    t.with_style(style(true, true, None))
}

fn width(host: &dyn ClientHost, t: &Text) -> f32 {
    host.text_width(t).map_or(0.0, |w| w as f32)
}

/// drawScaledTextJustifiedRight.
fn right(host: &dyn ClientHost, d: &mut dyn DrawContext, t: Text, x: f32, y: f32, scale: f32, shadow: bool) {
    let w = width(host, &t) * scale;
    text(d, t, x - w, y, scale, 1.0, shadow, None);
}

fn sound(host: &dyn ClientHost, id: &str) {
    host.play_local_sound(&SoundPlay::ui(id), 0);
}

fn move_name(mv: &str) -> Text {
    Text::translate(format!("cobblemon.move.{mv}"), vec![])
}

fn category_v(mv: &str) -> f32 {
    match crate::party::move_data(mv).map(|d| d.category.as_str()) {
        Some("physical") => 0.0,
        Some("special") => 16.0,
        _ => 32.0,
    }
}

/// TechnicalMachine.filterTms + setMoveList: by type, by what the party member learns from TMs, by the search
/// (the move's name), and only the TMs the player has (unless all are unlocked); sorted by type name with no type.
fn filter(sort: Option<&str>, mon: Option<&Value>, search: &str, name: &dyn Fn(&Tm) -> String, learned: &[String], unlock: bool) -> Vec<usize> {
    let search = search.to_lowercase();
    let mut l: Vec<usize> = tm::all()
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            sort.is_none_or(|k| t.kind == k)
                && mon.is_none_or(|m| tm::tm_learnable(m["species"].as_str().unwrap_or(""), &tm::view_aspects(m), t.mv))
                && (search.is_empty() || name(t).to_lowercase().contains(&search))
                && (unlock || may_pick(t, learned))
        })
        .map(|(i, _)| i)
        .collect();
    if sort.is_none() {
        l.sort_by_key(|&i| tm::all()[i].kind);
    }
    l
}

fn set_move_list(host: &dyn ClientHost, u: &mut Ui, mons: &[Value]) {
    let mon = u.pokemon.and_then(|i| mons.get(i)).filter(|p| !p.is_null());
    let search = u.search.as_ref().map_or("", |s| s.value.as_str());
    let name = |t: &Tm| host.translate(&format!("cobblemon.move.{}", t.mv)).unwrap_or_else(|| t.mv.to_owned());
    u.list = filter(u.sort, mon, search, &name, &u.learned, u.unlock_all);
}

/// updateMoveInformation: the info panel's move, its description scrolled back, the list's highlight.
fn set_info(u: &mut Ui, tm: Option<usize>) {
    u.info = tm;
    u.scroll[2] = 0.0;
}

fn tm_index(mv: &str) -> Option<usize> {
    tm::all().iter().position(|t| t.mv == mv)
}

/// updateHeldStackMove.
fn update_held(u: &mut Ui) {
    if let Some(mv) = u.carried_move.clone() {
        u.held = Some(mv.clone());
        if u.mode == MOVE_MODE {
            let pos = tm_index(&mv).and_then(|t| u.list.iter().position(|&i| i == t));
            set_info(u, pos.map(|p| u.list[p]));
            if let Some(p) = pos {
                let n = u.list.len();
                let f = if p == n - 1 { 1.0 } else { p as f32 / n as f32 };
                u.scroll[1] = MOVE_LIST.max_scroll(n) * f;
            }
        }
    } else if u.held.take().is_some() && u.mode == MOVE_MODE {
        set_info(u, None);
    }
}

/// setScreenFromMode with toggleTypeSelect, toggleMoveSelect and toggleTMBurn.
fn set_mode(u: &mut Ui, mode: u8) {
    u.mode = mode;
    if mode == TYPE_MODE {
        if let Some(s) = &mut u.search {
            s.value.clear();
        }
        u.pokemon = None;
        u.sort = None;
    }
    u.scroll[0] = 0.0;
    u.scroll[1] = 0.0;
    u.held = None;
    update_held(u);
}

/// canLearnTMMove for a client view.
fn teachable(m: &Value, mv: &str) -> u8 {
    let has = |k: &str| m[k].as_array().into_iter().flatten().any(|x| x["id"].as_str() == Some(mv));
    if has("moves") || has("relearnable") {
        LEARNED_MOVE
    } else if tm::tm_learnable(m["species"].as_str().unwrap_or(""), &tm::view_aspects(m), mv) {
        CAN_LEARN
    } else {
        CANNOT_LEARN
    }
}

fn post_craft(data: &[i32]) -> i32 {
    let p = data.get(PROGRESS).copied().unwrap_or(0);
    if p >= BURN_TOTAL_TIME { p - BURN_TOTAL_TIME } else { 0 }
}

fn burning(data: &[i32]) -> bool {
    data.get(ACTIVE) == Some(&1)
}

fn party_rect(i: usize) -> [f32; 4] {
    [-60.0, 9.0 + 34.0 * i as f32, 57.0, 31.0]
}

/// AbstractWidget.isMouseOver.
fn over(m: [f32; 2], r: [f32; 4]) -> bool {
    m[0] >= r[0] && m[1] >= r[1] && m[0] < r[0] + r[2] && m[1] < r[1] + r[3]
}

/// The start button's disabled state (containerTick).
fn start_disabled(host: &dyn Host, u: &Ui, data: &[i32]) -> bool {
    let ok = selected(data).is_some_and(|t| u.slots.len() >= SLOTS && can_craft(host, &u.slots, t));
    !burning(data) && (post_craft(data) > CRAFT_TICKS || !ok)
}

pub fn client_tick(host: &mut dyn ClientHost) {
    let menu = host.local_player().and_then(|p| p.container_menu(&*host));
    let carried = menu.and_then(|m| m.carried(&*host)).flatten();
    let carried_move = carried.as_ref().and_then(|s| tm::stack_move(&*host, s));
    let slots: Vec<Option<ItemStack>> = (0..SLOTS).map(|i| menu.and_then(|m| m.slot(&*host, i)).flatten()).collect();
    let cursor = host.cursor();
    let mons = crate::party::client::slot_mons();
    let mut sounds: Vec<&str> = vec![];
    with(|u| {
        let drawn = std::mem::take(&mut u.drawn);
        if !drawn {
            if u.open {
                *u = Ui { learned: std::mem::take(&mut u.learned), unlock_all: u.unlock_all, ..Ui::default() };
            }
            return;
        }
        u.open = true;
        u.tick += 1;
        let ids: Vec<Option<String>> = slots.iter().map(|s| s.as_ref().map(|s| s.item().id(&*host))).collect();
        // checkForSlotChanges after a click, then updateSlotItemMemory.
        if std::mem::take(&mut u.pressed) && u.memory.len() == SLOTS {
            if ids[BLANK] != u.memory[BLANK] {
                sounds.push(if ids[BLANK].is_none() { "cobblemon:block.tm_machine.tm_retrieve" } else { "cobblemon:block.tm_machine.tm_insert" });
            }
            for i in INGREDIENTS {
                if ids[i] != u.memory[i] {
                    sounds.push(if ids[i].is_none() { "cobblemon:block.tm_machine.item_retrieve" } else { "cobblemon:block.tm_machine.item_insert" });
                }
            }
            if ids[RESULT] != u.memory[RESULT] && ids[RESULT].is_none() {
                sounds.push("cobblemon:block.tm_machine.tm_retrieve");
            }
        }
        u.memory = ids;
        u.slots = slots;
        if u.carried_move != carried_move {
            u.carried_move = carried_move;
            update_held(u);
        }
        // mouseMoved.
        if cursor != u.mouse {
            u.mouse = cursor;
            u.ticks = 0;
        }
        // updateSelectedTM, when the menu's data first comes and when the selected TM changes.
        let sel = u.data.get(SELECTED).copied().unwrap_or(0);
        if u.mode == 0 && u.data.len() >= DATA {
            match selected(&u.data) {
                Some(t) => {
                    u.mode = BURN_MODE;
                    u.sort = Some(t.kind);
                    set_move_list(&*host, u, &mons);
                }
                None => u.mode = TYPE_MODE,
            }
            let m = u.mode;
            set_mode(u, m);
            u.last_selected = -1;
        }
        if sel != u.last_selected {
            u.last_selected = sel;
            if u.mode == BURN_MODE {
                set_info(u, (sel > 0).then(|| sel as usize - 1));
            }
        }
        // containerTick.
        let [left, top] = u.origin;
        if !u.saver_init {
            u.saver_init = true;
            u.logo = [left + 1.0, top + 1.0];
            u.slide = [true, true];
            u.scan_y = top + 1.0;
            u.logo_tint = SECONDARY[(crate::molang::random() * 18.0) as usize % 18];
        }
        u.ticks += 1;
        u.scan_y += 1.0;
        u.scan_offset = (u.scan_offset + 0.5) % 6.0;
        if u.scan_y + 1.0 >= (top + 110.0) * 2.0 {
            u.scan_y = 0.0;
        }
        if u.mode == BURN_MODE && burning(&u.data) && selected(&u.data).is_some() {
            let ratio = u.data[PROGRESS] as f32 / BURN_TOTAL_TIME as f32;
            if ratio > 0.0 && ratio < 1.0 {
                u.frames = [(u.frames[0] + 1) % 4, (u.frames[1] + 1) % 8];
            }
        }
        if u.ticks > SCREEN_SAVER_TIMEOUT_TICKS {
            u.logo[0] += if u.slide[0] { 1.0 } else { -1.0 };
            u.logo[1] += if u.slide[1] { 1.0 } else { -1.0 };
            let mut hit = false;
            if u.slide[0] && u.logo[0] + 43.0 >= left + 119.0 {
                u.slide[0] = false;
                hit = true;
            }
            if !u.slide[0] && u.logo[0] <= left + 1.0 {
                u.slide[0] = true;
                hit = true;
            }
            if u.slide[1] && u.logo[1] + 32.0 >= top + 111.0 {
                u.slide[1] = false;
                hit = true;
            }
            if !u.slide[1] && u.logo[1] <= top + 1.0 {
                u.slide[1] = true;
                hit = true;
            }
            if hit {
                u.logo_tint = SECONDARY[(crate::molang::random() * 18.0) as usize % 18];
            }
        }
    });
    for s in sounds {
        sound(&*host, s);
    }
}

fn screen_saver_active(u: &Ui) -> bool {
    u.ticks > SCREEN_SAVER_TIMEOUT_TICKS
}

/// The search box's text: the value with the "_" caret when focused, else the placeholder when empty.
fn search_shown(u: &Ui) -> Text {
    let s = u.search.as_ref();
    let value = s.map_or("", |s| s.value.as_str());
    if u.focused {
        let caret = s.is_some_and(|s| s.cursor() == value.chars().count() && s.blink());
        Text::literal(format!("{value}{}", if caret { "_" } else { "" }))
    } else if value.is_empty() {
        Text::translate("cobblemon.ui.pokedex.search", vec![])
    } else {
        Text::literal(value)
    }
}

fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext, origin: [f32; 2], data: &[i32]) {
    let mons = crate::party::client::slot_mons();
    let cursor = host.cursor();
    with(|u| {
        u.drawn = true;
        u.origin = origin;
        u.data = data.to_vec();
        if u.mode == 0 {
            return;
        }
        draw_ui(host, d, u, &mons, origin, cursor);
    });
}

fn draw_ui(host: &dyn ClientHost, d: &mut dyn DrawContext, u: &mut Ui, mons: &[Value], [ox, oy]: [f32; 2], cursor: [f32; 2]) {
    let data = u.data.clone();
    let m = [cursor[0] - ox, cursor[1] - oy];
    let o = |x: f32, y: f32| [ox + x, oy + y];
    let at = |x: f32, y: f32, w: f32, h: f32| [ox + x, oy + y, w, h];
    let white = 0xFFFFFFFF;
    let sel = selected(&data);
    blit(d, "tmmachine/base", [0.0, 0.0, WIDTH, HEIGHT], at(0.0, 0.0, WIDTH, HEIGHT), white);
    d.sprite("cobblemon:item/tms/blank_disc_empty_slot", [0.0, 0.0, 16.0, 16.0], at(105.0, 116.0, 16.0, 16.0), None);
    let title = if u.mode == MOVE_MODE {
        match (u.pokemon.and_then(|i| mons.get(i)).filter(|p| !p.is_null()), u.sort) {
            (Some(p), _) => crate::party::client::display_name(p),
            (None, Some(k)) => Text::translate("cobblemon.type.suffix", vec![Text::translate(format!("cobblemon.type.{k}"), vec![])]),
            _ => Text::translate("cobblemon.ui.moves", vec![]),
        }
    } else {
        Text::translate("block.cobblemon.tm_machine", vec![])
    };
    let p = o(5.0, 1.0);
    text(d, big(title), p[0], p[1], 1.0, 1.0, true, None);

    if u.mode == BURN_MODE {
        blit(d, "tmmachine/tm_tray", [0.0, 0.0, 120.0, 112.0], at(0.0, 0.0, 120.0, 112.0), white);
        let progress = data[PROGRESS];
        let ratio = if progress == 0 { 0.0 } else { (progress as f32 / BURN_TOTAL_TIME as f32).clamp(0.0, 1.0) };
        d.fill(at(33.0, 36.0, (ratio * 81.0).ceil(), 2.0), white);
        if u.slots.get(BLANK).is_some_and(|s| s.is_some()) {
            let pct = post_craft(&data);
            let base_alpha = match pct {
                11..=14 => (pct - 11) as f32 * 0.25,
                10 => 0.0,
                _ => 1.0,
            };
            let overlay_alpha = if pct < 10 { ratio } else { 0.0 };
            let rotating = ratio < 1.0 && burning(&data);
            let disc = at(32.0, 50.0, 56.0, 56.0);
            let layers = |d: &mut dyn DrawContext, tint: u32| {
                if rotating {
                    blit(d, "tmmachine/tm_overlay_reflective_rotating", [0.0, 56.0 * u.frames[0] as f32, 56.0, 56.0], disc, tint);
                    blit(d, "tmmachine/tm_overlay_rotating", [0.0, 56.0 * u.frames[1] as f32, 56.0, 56.0], disc, tint);
                } else {
                    blit(d, "tmmachine/tm_overlay_reflective", [0.0, 0.0, 56.0, 56.0], disc, tint);
                }
            };
            blit(d, "tmmachine/tm_base", [0.0, 0.0, 56.0, 56.0], disc, argb(0xFFFFFF, base_alpha));
            layers(d, argb(0xFFFFFF, base_alpha));
            if pct < 10 {
                if let Some(t) = sel {
                    let ti = type_index(t.kind);
                    blit(d, "tmmachine/tm_base", [0.0, 0.0, 56.0, 56.0], disc, argb(TYPES[ti].1, overlay_alpha));
                    layers(d, argb(SECONDARY[ti], overlay_alpha));
                    if pct > 0 && pct < 8 {
                        let a = if pct <= 5 { pct as f32 * 0.25 } else { (CRAFT_TICKS - pct) as f32 * 0.25 };
                        blit(d, "tmmachine/tm_base_overlay", [0.0, 0.0, 56.0, 56.0], disc, argb(0xFFFFFF, a));
                    }
                }
            }
            blit(d, "tmmachine/tm_border", [0.0, 0.0, 56.0, 56.0], disc, argb(0xFFFFFF, base_alpha));
        }
    }

    // TMPartySlotWidget x 6.
    let teach = u.held.clone().or_else(|| sel.map(|t| t.mv.to_owned()));
    let clickable = u.mode == TYPE_MODE || u.held.is_some();
    for i in 0..6 {
        let [x, y, w, h] = party_rect(i);
        let Some(p) = mons.get(i).filter(|p| !p.is_null()) else {
            blit(d, "tmmachine/party_slot_disabled", [0.0, 0.0, 5.0, 31.0], at(x + 55.0, y, 5.0, 31.0), white);
            continue;
        };
        let state = teach.as_deref().map(|mv| teachable(p, mv));
        let tex = match state {
            Some(CAN_LEARN) if clickable => "party_slot_learnable",
            Some(CAN_LEARN) => "party_slot_learnable_disabled",
            Some(CANNOT_LEARN) => "party_slot_disabled",
            Some(_) => "party_slot_learned",
            None => "party_slot",
        };
        let v = if clickable && over(m, [x, y, w, h]) { h } else { 0.0 };
        blit(d, &format!("tmmachine/{tex}"), [0.0, v, w, h], at(x, y, w, h), white);
        blit(d, &crate::party::client::ball_tex(p), [0.0, 0.0, 18.0, 22.0], at(x - 2.0, y - 3.0, 9.0, 11.0), white);
        let [ax, ay] = o(x, y);
        crate::party::client::mon_model(d, p, crate::render::GuiPlace {
            clip: [ax - 6.0, ay - 24.0, ax + 32.0, ay + 31.0],
            at: [ax + 13.0, ay - 1.0],
            frame: crate::party::client::slot_frame(2.5 * 4.5),
            animate: true,
        });
        let level = p["level"].as_u64().unwrap_or(1);
        right(host, d, Text::translate("cobblemon.ui.lv.number", vec![Text::literal(level.to_string())]), ax + 54.0, ay + 13.0, 0.5, true);
        let gender = match p["gender"].as_str() {
            Some("M") => Some("pc/gender_icon_male"),
            Some("F") => Some("pc/gender_icon_female"),
            _ => None,
        };
        if let Some(g) = gender {
            blit(d, g, [0.0, 0.0, 6.0, 8.0], at(x + 51.0, y + 19.0, 3.0, 4.0), white);
        }
        let nx = if gender.is_some() { 50.0 } else { 54.0 };
        right(host, d, crate::party::client::display_name(p), ax + nx, ay + 19.0, 0.5, true);
        let label = match state {
            Some(CAN_LEARN) => Some("can_learn"),
            Some(CANNOT_LEARN) => Some("cannot_learn"),
            Some(_) => Some("learned"),
            None => None,
        };
        if let Some(l) = label {
            let t = Text::translate(format!("cobblemon.ui.tm_machine.{l}"), vec![]);
            let w = width(host, &t);
            text(d, t, ax + w_half(57.0), ay + 26.0, 0.5, 1.0, false, Some(w));
        }
        crate::items::client::item_icon(host, d, p["heldItem"].as_str().unwrap_or(""), [ax + 15.0, ay + 13.5], 8.0);
    }

    // The description list (MoveDescriptionScrollList).
    if let Some(t) = u.info.and_then(|i| tm::all().get(i)) {
        let desc = Text::translate(format!("cobblemon.move.{}.desc", t.mv), vec![]);
        let lines = host.text_split(&desc, 106).unwrap_or_default();
        let l = DESC_LIST;
        let n = lines.len();
        u.scroll[2] = u.scroll[2].min(l.max_scroll(n));
        let _ = d.push_clip(at(l.x, l.y, l.w, l.h));
        for (i, line) in lines.into_iter().enumerate() {
            let top = l.row_top(i, u.scroll[2]);
            if top + l.row >= l.y && top <= l.y + l.h {
                text(d, line, ox + 127.5, oy + top + 2.5, 0.5, 1.0, true, None);
            }
        }
        let _ = d.pop_clip();
        let max = l.max_scroll(n);
        if max > 0.0 {
            blit(d, "tmmachine/scrollbar_track", [0.0, 0.0, 2.0, 34.0], at(183.0, 42.0, 2.0, 34.0), white);
            let th = mclamp(34.0 * 34.0 / (n as f32 * 6.0), 16.0, 28.0);
            let top = (u.scroll[2] * (l.h - th) / max + l.y).max(l.y);
            blit(d, "tmmachine/scrollbar_slide", [0.0, 0.0, 2.0, th], at(183.0, top, 2.0, th), white);
        }
    }

    let held_kind = u.held.as_deref().and_then(tm::by_move).map(|t| t.kind);
    if u.mode == TYPE_MODE {
        let l = TYPE_LIST;
        let rows = 19usize.div_ceil(4);
        let _ = d.push_clip(at(l.x, l.y, l.w, l.h));
        for r in 0..rows {
            let top = l.row_top(r, u.scroll[0]);
            if top + l.row < l.y || top > l.y + l.h {
                continue;
            }
            for c in 0..4 {
                let k = r * 4 + c;
                if k > 18 {
                    break;
                }
                let kind = (k > 0).then(|| TYPES[k - 1].0);
                let disabled = u.held.is_some() && kind.is_some() && kind != held_kind;
                let (sx, sy) = (6.0 + 27.0 * c as f32, top + 4.0);
                let hov = m[0] >= sx && m[0] <= sx + 24.0 && m[1] >= sy && m[1] <= sy + 24.0 && l.over(m);
                let tex = if disabled { "tmmachine/type_slot_disabled" } else { "tmmachine/type_slot" };
                blit(d, tex, [0.0, if hov { 24.0 } else { 0.0 }, 24.0, 24.0], at(sx, sy, 24.0, 24.0), white);
                match kind {
                    Some(kind) => blit(d, "types", [36.0 * type_index(kind) as f32, 0.0, 36.0, 36.0], at(sx + 3.0, sy + 3.0, 18.0, 18.0), white),
                    None => blit(d, "tmmachine/type_slot_icon_all", [0.0, 0.0, 11.0, 11.0], at(sx + 7.0, sy + 7.0, 11.0, 11.0), white),
                }
            }
        }
        let _ = d.pop_clip();
        l.scrollbar(d, [ox, oy], u.scroll[0], rows);
    }

    if u.mode == MOVE_MODE {
        blit(d, "tmmachine/search_bar", [0.0, 0.0, 120.0, 19.0], at(0.0, 10.0, 120.0, 19.0), white);
        let l = MOVE_LIST;
        let n = u.list.len();
        u.scroll[1] = u.scroll[1].min(l.max_scroll(n));
        let focus = if l.over(m) { l.hit(m, u.scroll[1], n) } else { None };
        let _ = d.push_clip(at(l.x, l.y, l.w, l.h));
        let list = u.list.clone();
        for (i, &ti) in list.iter().enumerate() {
            let top = l.row_top(i, u.scroll[1]);
            if top + l.row < l.y || top > l.y + l.h {
                continue;
            }
            let t = &tm::all()[ti];
            let disabled = u.held.as_deref().is_some_and(|h| h != t.mv);
            let hov = focus == Some(i) && m[0] < l.x + 108.0;
            if hov && !disabled && u.info != Some(ti) {
                set_info(u, Some(ti));
            }
            let (x, y) = (l.x, top + 4.0);
            move_tile(host, d, t, at(x, y, 108.0, 22.0), hov, disabled, 1.0, true);
            if u.info == Some(ti) || (!disabled && hov) {
                blit(d, "summary/summary_move_selected_overlay", [0.0, 0.0, 110.0, 24.0], at(x - 1.0, y - 1.0, 110.0, 24.0), white);
            }
        }
        let _ = d.pop_clip();
        l.scrollbar(d, [ox, oy], u.scroll[1], n);

        // MoveSearchWidget.
        let icon_hov = m[0] >= 5.5 && m[1] >= 15.5 && m[0] <= 13.5 && m[1] <= 23.5;
        let empty = u.search.as_ref().is_none_or(|s| s.value.is_empty());
        let v = if u.focused || !empty || icon_hov { 16.0 } else { 0.0 };
        blit(d, "tmmachine/icon_search", [0.0, v, 16.0, 16.0], at(5.5, 15.5, 8.0, 8.0), white);
        let shown = search_shown(u);
        let p = o(16.0, 15.0);
        text(d, big(shown), p[0], p[1], 1.0, 1.0, true, None);
        if let Some(s) = u.search.as_ref().filter(|s| u.focused && s.blink() && !s.value.is_empty() && s.cursor() != s.value.chars().count()) {
            let prefix: String = s.value.chars().take(s.cursor()).collect();
            let w = width(host, &big(Text::literal(prefix)));
            d.fill(at(16.0 + w - 1.0, 15.0, 1.0, 9.0), 0xFFD0D0D0);
        }
        // The back button.
        let hov = over(m, [106.0, 1.0, 20.0, 9.0]);
        blit(d, "tmmachine/icon_back", [0.0, if hov { 18.0 } else { 0.0 }, 20.0, 18.0], at(106.0, 1.0, 10.0, 9.0), white);
    }

    if u.mode == BURN_MODE {
        if let Some(t) = sel {
            let enabled = u.held.as_deref().is_none_or(|h| h == t.mv);
            let hov = over(m, [6.0, 6.0, 108.0, 22.0]) && enabled;
            move_tile(host, d, t, at(6.0, 6.0, 108.0, 22.0), hov, false, if enabled { 1.0 } else { 0.7 }, !hov);
            if hov {
                blit(d, "tmmachine/summary_move_overlay_bar", [0.0, 0.0, 22.0, 8.0], at(91.0, 19.0, 22.0, 8.0), white);
                blit(d, "tmmachine/icon_back", [0.0, 18.0, 20.0, 18.0], at(98.0, 19.0, 10.0, 9.0), white);
            }
        }
        let disabled = start_disabled(host, u, &data);
        let tex = if disabled { "button_start_disabled" } else if burning(&data) { "button_stop" } else { "button_start" };
        let hov = over(m, [5.0, 35.0, 22.0, 12.0]);
        blit(d, &format!("tmmachine/{tex}"), [0.0, if hov { 12.0 } else { 0.0 }, 22.0, 12.0], at(5.0, 35.0, 22.0, 12.0), white);
        let icon = if burning(&data) { "button_icon_stop" } else { "button_icon_start" };
        blit(d, &format!("tmmachine/{icon}"), [0.0, 0.0, 44.0, 24.0], at(5.0, 35.0, 22.0, 12.0), white);
    }

    // renderScreenSaver.
    if screen_saver_active(u) {
        let op = ((u.ticks - SCREEN_SAVER_TIMEOUT_TICKS) as f32 * 0.2).clamp(0.0, 1.0);
        blit(d, "tmmachine/screen_saver_background", [0.0, 0.0, 118.0, 110.0], at(1.0, 1.0, 118.0, 110.0), argb(0xFFFFFF, op));
        let lang = host.client_session().client_language().unwrap_or_default();
        let logo = match lang.get(..2) {
            Some("fr") => "logo_ct",
            Some("es" | "it" | "pt") => "logo_mt",
            _ => "logo_tm",
        };
        blit(d, &format!("tmmachine/{logo}"), [0.0, 0.0, 86.0, 64.0], [u.logo[0], u.logo[1], 43.0, 32.0], argb(u.logo_tint, 0.8 * op));
        d.fill([ox + 1.0, u.scan_y * 0.5, 118.0, 1.0], argb(0x000000, 0.1 * op));
        let _ = d.push_clip(at(1.0, 1.0, 118.0, 110.0));
        blit(d, "tmmachine/scan_lines", [0.0, 0.0, 118.0, 114.0], at(1.0, 1.0 - u.scan_offset, 118.0, 114.0), argb(0xFFFFFF, op));
        let _ = d.pop_clip();
        blit(d, "tmmachine/screen_overlay", [0.0, 0.0, 118.0, 110.0], at(1.0, 1.0, 118.0, 110.0), argb(0xFFFFFF, 0.5 * op));
    }

    // renderMoveInfo.
    let info = u.info.and_then(|i| tm::all().get(i));
    let md = info.and_then(|t| crate::party::move_data(t.mv));
    let dash = || "—".to_owned();
    let values = [
        md.filter(|m| m.power > 0).map_or_else(dash, |m| m.power.to_string()),
        md.map_or_else(dash, |m| crate::party::summary_tabs::effect_chance(m.accuracy as f64)),
        md.map_or_else(dash, |m| crate::party::summary_tabs::effect_chance(m.effect_chances.first().copied().unwrap_or(0.0))),
    ];
    stat_rows(host, d, o(127.5, 7.5), o(134.5, 8.0), ox + 183.0, values);
    if let Some(t) = info {
        let stack_at = |i: usize| [129.0 + 18.0 * i as f32, 90.0];
        for (i, stack) in recipe_stacks(host, t, u.tick).into_iter().enumerate() {
            if let Some(s) = stack {
                let [x, y] = stack_at(i);
                let count = s.count().to_string();
                d.gui_draw_item_with(&s, o(x, y), (s.count() > 1).then_some(count.as_str()));
            }
        }
    }
}

fn w_half(w: f32) -> f32 {
    w / 2.0
}

/// The power, accuracy and effect rows: icons at `icon`, labels at `label` (12 px apart), values right-aligned at `rx`.
fn stat_rows(host: &dyn ClientHost, d: &mut dyn DrawContext, icon: [f32; 2], label: [f32; 2], rx: f32, values: [String; 3]) {
    for (i, ((tex, key), v)) in [("power", "power"), ("accuracy", "accuracy"), ("effect", "effect")].into_iter().zip(values).enumerate() {
        let dy = 12.0 * i as f32;
        blit(d, &format!("summary/summary_moves_icon_{tex}"), [0.0, 0.0, 5.0, 5.0], [icon[0], icon[1] + dy, 5.0, 5.0], 0xFFFFFFFF);
        text(d, Text::translate(format!("cobblemon.ui.{key}"), vec![]), label[0], label[1] + dy, 0.5, 1.0, true, None);
        right(host, d, Text::literal(v), rx, label[1] + dy, 0.5, true);
    }
}

/// The recipe's stacks as the screen cycles them: each ingredient's items one a second, with the count.
fn recipe_stacks(host: &dyn ClientHost, t: &Tm, tick: u64) -> Vec<Option<ItemStack>> {
    t.clamped_recipe()
        .into_iter()
        .map(|(cond, count)| {
            let items: Vec<mod_api::ItemKey> = match cond.strip_prefix('#') {
                Some(tag) => {
                    let tags = host.tags();
                    Identifier::parse(tag).ok().and_then(|id| tags.key(&id)).and_then(|k| tags.items(k)).unwrap_or_default()
                }
                None => Identifier::parse(cond).ok().and_then(|id| host.item_key(&id)).into_iter().collect(),
            };
            let key = *items.get((tick / 20) as usize % items.len().max(1))?;
            let mut s = ItemStack::of(key);
            s.set_count(count).ok()?;
            Some(s)
        })
        .collect()
}

/// MovesScrollingWidget.MoveSlot / SelectedMoveButton: the move's tile, `bar` adds the PP bar, PP and category.
#[allow(clippy::too_many_arguments)]
fn move_tile(host: &dyn ClientHost, d: &mut dyn DrawContext, t: &Tm, r: [f32; 4], hov: bool, disabled: bool, alpha: f32, bar: bool) {
    let [x, y, ..] = r;
    let ti = type_index(t.kind);
    let base = if disabled { "summary/summary_move_disabled" } else { "summary/summary_move" };
    blit(d, base, [0.0, if hov { 22.0 } else { 0.0 }, 108.0, 22.0], r, argb(TYPES[ti].1, alpha));
    blit(d, "summary/summary_move_overlay", [0.0, 0.0, 108.0, 22.0], r, argb(0xFFFFFF, alpha));
    if bar {
        blit(d, "summary/summary_move_overlay_bar", [0.0, 0.0, 47.0, 8.0], [x + 60.0, y + 13.0, 47.0, 8.0], argb(0xFFFFFF, alpha));
        let pp = crate::party::move_data(t.mv).map_or(0, |m| m.pp);
        let s = big(Text::translate("cobblemon.ui.moves.pp", vec![Text::literal(pp.to_string())]));
        let w = width(host, &s);
        text(d, s, x + 93.0, y + 13.0, 1.0, alpha, false, Some(w));
        blit(d, "categories", [0.0, category_v(t.mv), 24.0, 16.0], [x + 66.0, y + 13.5, 12.0, 8.0], argb(0xFFFFFF, alpha));
    }
    blit(d, "types", [36.0 * ti as f32, 0.0, 36.0, 36.0], [x + 2.0, y + 2.0, 18.0, 18.0], argb(0xFFFFFF, alpha));
    text(d, big(move_name(t.mv)), x + 28.0, y + 2.0, 1.0, alpha, true, None);
}

/// After the screen: the held TM's tooltip and the recipe item's.
pub fn draw_post(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    with(|u| {
        if u.mode == 0 {
            return;
        }
        if let Some(t) = u.held.as_deref().and_then(tm::by_move) {
            held_tooltip(host, d, t, mouse);
        } else if let Some(t) = u.info.and_then(|i| tm::all().get(i)) {
            let m = [mouse[0] - u.origin[0], mouse[1] - u.origin[1]];
            for (i, s) in recipe_stacks(host, t, u.tick).into_iter().enumerate() {
                let x = 129.0 + 18.0 * i as f32;
                if let Some(s) = s.filter(|_| m[0] >= x && m[0] < x + 16.0 && m[1] >= 90.0 && m[1] < 106.0) {
                    // renderTooltip(font, stack): getTooltipFromItem's lines.
                    let creative = host.local_player().and_then(|p| p.is_creative(host)) == Some(true);
                    let lines: Vec<Text> = mod_api::ItemResource::of(&s)
                        .tooltip(host, host.gui_options().advanced_item_tooltips, creative)
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|e| match e { mod_api::TooltipElement::Text(t, _) => Some(t), _ => None })
                        .collect();
                    let _ = d.gui_tooltip(&lines, mouse);
                }
            }
        }
    });
}

/// renderHeldMoveInfoTooltip.
fn held_tooltip(host: &dyn ClientHost, d: &mut dyn DrawContext, t: &Tm, mouse: [f32; 2]) {
    let (x, y) = (mouse[0] + 10.0, mouse[1] - 49.0);
    let md = crate::party::move_data(t.mv);
    blit(d, "tmmachine/tooltip_move_info", [0.0, 0.0, 96.0, 98.0], [x, y, 96.0, 98.0], argb(0xFFFFFF, 0.96));
    text(d, move_name(t.mv).with_style(style(true, false, None)), x + 6.0, y + 6.0, 0.5, 1.0, true, None);
    blit(d, "types_small", [18.0 * type_index(t.kind) as f32, 0.0, 18.0, 18.0], [x + 81.0, y + 3.5, 9.0, 9.0], 0xFFFFFFFF);
    let values = [
        md.filter(|m| m.power > 0).map_or_else(|| "—".to_owned(), |m| m.power.to_string()),
        crate::party::summary_tabs::effect_chance(md.map_or(0.0, |m| m.accuracy as f64)),
        crate::party::summary_tabs::effect_chance(md.and_then(|m| m.effect_chances.first().copied()).unwrap_or(0.0)),
    ];
    stat_rows(host, d, [x + 8.5, y + 15.5], [x + 15.5, y + 16.0], x + 88.0, values);
    let desc = Text::translate(format!("cobblemon.move.{}.desc", t.mv), vec![]);
    for (i, line) in host.text_split(&desc, 158).unwrap_or_default().into_iter().take(5).enumerate() {
        text(d, line, x + 8.5, y + 52.5 + 6.0 * i as f32, 0.5, 1.0, true, None);
    }
    let pp = md.map_or(0, |m| m.pp);
    let pp = Text::translate("cobblemon.ui.moves.pp", vec![Text::literal(pp.to_string())]).with_style(style(true, false, None));
    text(d, pp, x + 6.0, y + 88.0, 0.5, 1.0, true, None);
    blit(d, "categories", [0.0, category_v(t.mv), 24.0, 16.0], [x + 78.0, y + 86.0, 12.0, 8.0], 0xFFFFFFFF);
}

/// Any press on the screen: resets the screen saver (a press that ends it goes no further), unfocuses the search
/// box when it is elsewhere, and marks the slots to be compared for their sounds. True to cancel it.
pub fn press(mouse: [f32; 2]) -> bool {
    with(|u| {
        let was = screen_saver_active(u);
        u.ticks = 0;
        u.pressed = true;
        u.dragging = None;
        let m = [mouse[0] - u.origin[0], mouse[1] - u.origin[1]];
        if u.focused && !over(m, [16.0, 13.0, 91.0, 14.0]) {
            u.focused = false;
        }
        was
    })
}

/// A left press over no slot: Some(button id) for the server.
fn click(host: &dyn ClientHost, m: [f32; 2], data: &[i32]) -> Option<i32> {
    let mons = crate::party::client::slot_mons();
    with(|u| {
        if u.mode == 0 {
            return None;
        }
        let click = || sound(host, "cobblemon:gui.click");
        // Party slots.
        if let Some(i) = (0..6).find(|&i| over(m, party_rect(i))) {
            let clickable = u.mode == TYPE_MODE || u.held.is_some();
            if let Some(p) = mons.get(i).filter(|p| clickable && !p.is_null()) {
                if u.held.as_deref().is_some_and(|mv| teachable(p, mv) == CAN_LEARN) {
                    return Some(2000 + i as i32);
                }
                if u.mode != BURN_MODE {
                    u.pokemon = Some(i);
                    set_move_list(host, u, &mons);
                    click();
                    set_mode(u, MOVE_MODE);
                }
            }
            return Some(9999);
        }
        match u.mode {
            TYPE_MODE => {
                let l = TYPE_LIST;
                if !l.over(m) {
                    return None;
                }
                if m[0] >= l.bar && m[0] < l.bar + 6.0 {
                    u.dragging = Some(0);
                    return None;
                }
                let r = l.hit(m, u.scroll[0], 19usize.div_ceil(4))?;
                let top = l.row_top(r, u.scroll[0]) + 4.0;
                let c = (0..4).find(|&c| {
                    let sx = 6.0 + 27.0 * c as f32;
                    m[0] >= sx && m[0] <= sx + 24.0 && m[1] >= top && m[1] <= top + 24.0
                })?;
                let k = r * 4 + c;
                if k > 18 {
                    return None;
                }
                let kind = (k > 0).then(|| TYPES[k - 1].0);
                let held_kind = u.held.as_deref().and_then(tm::by_move).map(|t| t.kind);
                if u.held.is_some() && kind.is_some() && kind != held_kind {
                    return None;
                }
                u.sort = kind;
                set_move_list(host, u, &mons);
                set_mode(u, MOVE_MODE);
                click();
                None
            }
            MOVE_MODE => {
                // The search box: its icon, then its text.
                if m[0] >= 5.5 && m[1] >= 15.5 && m[0] <= 13.5 && m[1] <= 23.5 {
                    host.play_local_sound(&SoundPlay::ui("cobblemon:gui.click").with_volume(0.25), 0);
                    focus(u);
                    return None;
                }
                if over(m, [16.0, 13.0, 91.0, 14.0]) {
                    focus(u);
                    let w = |s: &str| width(host, &big(Text::literal(s)));
                    let s = u.search.as_mut()?;
                    let dx = m[0] - 16.0;
                    let i = if dx > w(&s.value) {
                        s.value.chars().count()
                    } else {
                        let mut sub = String::new();
                        for ch in s.value.chars() {
                            sub.push(ch);
                            if dx <= w(&sub) {
                                break;
                            }
                        }
                        sub.chars().count().saturating_sub(1)
                    };
                    s.move_to(&w, i, false);
                    return None;
                }
                if over(m, [106.0, 1.0, 20.0, 9.0]) {
                    click();
                    set_mode(u, TYPE_MODE);
                    return None;
                }
                let l = MOVE_LIST;
                if !l.over(m) {
                    return None;
                }
                if m[0] >= l.bar && m[0] < l.bar + 6.0 {
                    u.dragging = Some(1);
                    return None;
                }
                let i = l.hit(m, u.scroll[1], u.list.len())?;
                let ti = u.list[i];
                let disabled = u.held.as_deref().is_some_and(|h| h != tm::all()[ti].mv);
                if disabled || m[0] >= 112.0 {
                    return None;
                }
                click();
                set_mode(u, BURN_MODE);
                Some(1000 + ti as i32)
            }
            _ => {
                if DESC_LIST.over(m) && m[0] >= DESC_LIST.bar && m[0] < DESC_LIST.bar + 6.0 {
                    u.dragging = Some(2);
                    return None;
                }
                let sel = selected(data);
                if over(m, [5.0, 35.0, 22.0, 12.0]) {
                    if start_disabled(host, u, data) {
                        return None;
                    }
                    click();
                    if !burning(data) {
                        sound(host, "cobblemon:block.tm_machine.start");
                    }
                    return Some(0);
                }
                if let Some(t) = sel {
                    let enabled = u.held.as_deref().is_none_or(|h| h == t.mv);
                    if enabled && over(m, [6.0, 6.0, 108.0, 22.0]) {
                        if u.list.is_empty() {
                            set_move_list(host, u, &mons);
                        }
                        click();
                        set_mode(u, MOVE_MODE);
                    }
                }
                None
            }
        }
    })
}

fn focus(u: &mut Ui) {
    let s = u.search.get_or_insert_with(|| EditBox::new("", 19, false, 91.0));
    s.focus();
    u.focused = true;
}

fn desc_len(host: &dyn ClientHost, u: &Ui) -> usize {
    u.info.and_then(|i| tm::all().get(i)).map_or(0, |t| {
        host.text_split(&Text::translate(format!("cobblemon.move.{}.desc", t.mv), vec![]), 106).map_or(0, |l| l.len())
    })
}

/// mouseDragged: the grabbed scrollbar follows. True to cancel.
pub fn drag(host: &dyn ClientHost, mouse: [f32; 2], delta: [f32; 2]) -> bool {
    let n_desc = with(|u| u.dragging.filter(|&k| k == 2).map(|_| desc_len(host, u)));
    with(|u| {
        let Some(k) = u.dragging else { return false };
        let my = mouse[1] - u.origin[1];
        let (l, n) = match k {
            0 => (TYPE_LIST, 19usize.div_ceil(4)),
            1 => (MOVE_LIST, u.list.len()),
            _ => (DESC_LIST, n_desc.unwrap_or(0)),
        };
        l.drag(&mut u.scroll[k], n, my, delta[1]);
        true
    })
}

/// mouseScrolled: the list under the pointer. True to cancel.
pub fn scroll(host: &dyn ClientHost, mouse: [f32; 2], dy: f64) -> bool {
    let n_desc = with(|u| desc_len(host, u));
    with(|u| {
        if u.mode == 0 {
            return false;
        }
        let was = screen_saver_active(u);
        u.ticks = 0;
        if was {
            return true;
        }
        let m = [mouse[0] - u.origin[0], mouse[1] - u.origin[1]];
        if u.mode == TYPE_MODE && TYPE_LIST.over(m) {
            TYPE_LIST.wheel(&mut u.scroll[0], 19usize.div_ceil(4), dy);
        } else if u.mode == MOVE_MODE && MOVE_LIST.over(m) {
            let n = u.list.len();
            MOVE_LIST.wheel(&mut u.scroll[1], n, dy);
        } else if DESC_LIST.over(m) {
            DESC_LIST.wheel(&mut u.scroll[2], n_desc, dy);
        }
        true
    })
}

/// keyPressed: Escape and Enter leave the search box, which takes every other key while focused. True to cancel.
pub fn key(host: &dyn ClientHost, key: &str, mods: u32) -> bool {
    let mons = crate::party::client::slot_mons();
    with(|u| {
        if u.mode == 0 {
            return false;
        }
        let was = screen_saver_active(u);
        u.ticks = 0;
        if was {
            return true;
        }
        if !u.focused {
            return false;
        }
        match key {
            "key.keyboard.escape" | "key.keyboard.enter" | "key.keyboard.keypad.enter" => u.focused = false,
            _ => {
                let before = u.search.as_ref().map(|s| s.value.clone());
                if let Some(s) = u.search.as_mut() {
                    s.key(host, key, mods);
                }
                if u.search.as_ref().map(|s| s.value.clone()) != before {
                    set_move_list(host, u, &mons);
                }
            }
        }
        true
    })
}

/// charTyped into the focused search box. True to cancel.
pub fn char_typed(host: &dyn ClientHost, c: char) -> bool {
    let mons = crate::party::client::slot_mons();
    with(|u| {
        if !u.focused {
            return false;
        }
        if let Some(s) = u.search.as_mut() {
            s.typed(host, c);
        }
        set_move_list(host, u, &mons);
        true
    })
}

#[test]
fn tint_blends_toward_white() {
    // fire 0xFF6E21 at 0.8: (255, 110*0.8+51, 33*0.8+51) truncated.
    assert_eq!(tint(0xFF6E21, 0.8), 0xFF8B4D);
}

#[test]
fn scroll_math() {
    // 5 type rows of 27 in a 100 high list: 135 - 96 = 39 to scroll; the wheel moves half a row.
    assert_eq!(TYPE_LIST.max_scroll(5), 39.0);
    let mut s = 0.0;
    TYPE_LIST.wheel(&mut s, 5, -1.0);
    assert_eq!(s, 13.5);
    TYPE_LIST.wheel(&mut s, 5, -5.0);
    assert_eq!(s, 39.0);
    // Row hits: 4 px down is the first row's top, 27 rows lower the second.
    assert_eq!(MOVE_LIST.hit([10.0, 33.0], 0.0, 3), Some(0));
    assert_eq!(MOVE_LIST.hit([10.0, 59.0], 0.0, 3), Some(1));
    assert_eq!(MOVE_LIST.hit([10.0, 32.0], 0.0, 3), None);
    assert_eq!(MOVE_LIST.hit([117.0, 40.0], 0.0, 3), None);
    // Mth.clamp keeps the minimum when it is above the maximum (the description list's 34 px).
    assert_eq!(DESC_LIST.thumb(20), 32.0);
}

#[test]
fn filter_and_sort() {
    let name = |t: &Tm| t.mv.to_owned();
    let all = filter(None, None, "", &name, &[], true);
    assert_eq!(all.len(), tm::all().len());
    // With no type, sorted by type name.
    assert!(all.windows(2).all(|w| tm::all()[w[0]].kind <= tm::all()[w[1]].kind));
    let fire = filter(Some("fire"), None, "", &name, &[], true);
    assert!(!fire.is_empty() && fire.iter().all(|&i| tm::all()[i].kind == "fire"));
    // Search is a case-insensitive contains on the name.
    let t = &tm::all()[fire[0]];
    let hits = filter(None, None, &t.mv[..3].to_uppercase(), &name, &[], true);
    assert!(hits.contains(&fire[0]) && hits.iter().all(|&i| tm::all()[i].mv.contains(&t.mv[..3])));
    // Locked: only the passive ones and the learned.
    let locked = filter(None, None, "", &name, &[format!("cobblemon:{}", t.id)], false);
    assert!(locked.iter().all(|&i| tm::all()[i].passive || i == fire[0]) && locked.contains(&fire[0]));
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("items::tm_machine::SIGNALS", SIGNALS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("items::tm_machine::TINTS", TINTS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
}
