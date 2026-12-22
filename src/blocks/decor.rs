//! Placement and behaviour of the decorative blocks: DecorativeItemBlock (23 held-item ornaments), the metronome
//! (ActivatableDecorationBlock), GalaricaWreathBlock and the 16 PlaqueBlocks (SixFaceRotationalBlock), CoinPouchBlock
//! (relic_coin_pouch, relic_coin_sack), RingTargetBlock, the two policies (WallAttachedDirectionalShapeBlock) and the
//! seven real gilded chests (GildedChestBlock; the fake one is crate::gilded's).
//! Shapes per facing are in the block files (tools/convert_blocks.py).
//! Ring targets add waterlogging to the target template. Other waterloggable decor uses heavy_core.
use mod_api::{
    AnalogOutputEvent, BlockPart, BlockState, BlockUpdateFlags, CanSurviveEvent, HasAnalogOutputEvent, HostBlockStates,
    InteractionResult, LevelHost, LevelTicksHost, Registrar, ServerHost, StateForPlacementEvent, UpdateShapeEvent,
    UseWithoutItemEvent,
};
use std::collections::HashMap;
use std::sync::Mutex;

use super::decor_data::{DECORATIVE, PLAQUES};
use super::{add, waterlogged, dir_name, facing_placer, id_at, nearest_looking, offset, opposite, prop, solid, xyz};

const METRONOME: &str = "cobblemon:metronome";
const WREATH: &str = "cobblemon:galarica_wreath";
const POUCH: &str = "cobblemon:relic_coin_pouch";
const SACK: &str = "cobblemon:relic_coin_sack";
const RING_TARGET: &str = "cobblemon:ring_target";
const POLICIES: [&str; 2] = ["cobblemon:blunder_policy", "cobblemon:weakness_policy"];
/// GildedChestBlock's real types (gimmighoul_chest, the FAKE type, is crate::gilded's part).
const GILDED: [&str; 7] = [
    "cobblemon:gilded_chest",
    "cobblemon:blue_gilded_chest",
    "cobblemon:black_gilded_chest",
    "cobblemon:yellow_gilded_chest",
    "cobblemon:white_gilded_chest",
    "cobblemon:green_gilded_chest",
    "cobblemon:pink_gilded_chest",
];
const GILDED_OPEN: &str = "cobblemon:block.gilded_chest.open";
const GILDED_CLOSE: &str = "cobblemon:block.gilded_chest.close";

pub(super) fn register(r: &mut dyn Registrar) {
    for &id in DECORATIVE.iter().chain([METRONOME].iter()) {
        let k = r.block_key(id);
        r.block_part(k, Decorative);
    }
    for &id in PLAQUES.iter().chain([WREATH].iter()) {
        let k = r.block_key(id);
        r.block_part(k, SixFace);
    }
    for id in [POUCH, SACK] {
        let k = r.block_key(id);
        r.block_part(k, Pouch);
    }
    let k = r.block_key(RING_TARGET);
    r.block_part(k, RingTarget);
    for id in POLICIES {
        let k = r.block_key(id);
        r.block_part(k, Policy);
    }
    // GildedChestBlockEntity: 27 slots on every face, ChestMenu.threeRows. The fake chest (crate::gilded's FakeChest
    // answers its use) has no block entity; it shares only the placement.
    let be = r.block_entity_type("cobblemon:gilded_chest").blocks(&GILDED).build();
    if let Err(e) = r.block_entity_part(&be, Gilded) {
        eprintln!("[cobblemon] gilded chest block entity: {e}");
    }
    let fake = r.block_key("cobblemon:gimmighoul_chest");
    r.block_part(fake, Gilded);
    // WorldlyContainer: placed through any face but the bottom, taken through the bottom only.
    super::super::items::hopper::register(r, &be, super::super::items::hopper::Rules {
        slots: GILDED_SLOTS,
        max: 99,
        place: |_, at, _, _, _| at.side != Some(mod_api::Direction::Down),
        take: |_, side| side == Some(mod_api::Direction::Down),
    });
    let all: Vec<usize> = (0..GILDED_SLOTS).collect();
    for id in GILDED {
        let block = r.block_key(id);
        r.block_container(&block, mod_api::ModContainer {
            facing: None,
            slots: GILDED_SLOTS,
            faces: std::array::from_fn(|_| all.clone()),
            inputs: all.clone(),
            outputs: all.clone(),
            menu: Some(GILDED_MENU.to_owned()),
        });
    }
}

fn with(level: &dyn LevelHost, state: BlockState, changes: &[(&str, &str)]) -> Option<BlockState> {
    changes.iter().try_fold(state, |s, (k, v)| level.state_with_property(s, k, v))
}

pub(crate) fn air(level: &dyn LevelHost) -> Option<BlockState> {
    level.block_state_id("minecraft:air")
}

struct Decorative;

#[mod_api::horizon_part]
impl BlockPart for Decorative {
    /// getStateForPlacement: HORIZONTAL_FACING = horizontalDirection.opposite.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        Some(level.state_with_property(ev.state, "facing", facing_placer(crate::blocks::placement_yaw(ev.context.source))).map(|s| waterlogged(level, s, &ev.fluid)))
    }

    /// Block.canSurvive: anywhere (the templates' own rules don't apply).
    fn can_survive(&self, _: &dyn LevelHost, _: &mut CanSurviveEvent) -> Option<bool> {
        Some(true)
    }

    /// ActivatableDecorationBlock.useWithoutItem → push: cycle ACTIVE with UPDATE_ALL.
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let text = host.block_state_string(ev.state)?;
        if !text.starts_with(METRONOME) {
            return None;
        }
        let level = host.level(ev.click.dimension.key().id())?;
        let active = super::prop_of(&text, "active").as_deref() == Some("true");
        let new = text.replace(&format!("active={active}"), &format!("active={}", !active));
        let state = host.block_state_id(&new)?;
        let _ = level.set_block(host, ev.click.pos, state, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
        Some(InteractionResult::Consume)
    }

    fn has_analog_output(&self, level: &dyn LevelHost, ev: &mut HasAnalogOutputEvent) {
        if level.state_block(ev.state) == Some(METRONOME) {
            ev.output = true;
        }
    }

    /// getAnalogOutputSignal: 4 while ACTIVE.
    fn analog_output(&self, level: &dyn LevelHost, ev: &mut AnalogOutputEvent) {
        if level.state_block(ev.state) == Some(METRONOME) {
            ev.output = if prop(level, ev.state, "active").as_deref() == Some("true") { 4 } else { 0 };
        }
    }
}

/// SixFaceRotationalBlock.canSurvive: a ceiling one needs center support above, a wall one a solid block behind,
/// a floor one nothing.
/// The wall check uses the legacy solid approximation.
fn six_face_survives(level: &dyn LevelHost, pos: [i32; 3], state: BlockState) -> bool {
    match prop(level, state, "face").as_deref() {
        Some("ceiling") => level.face_sturdy(add(pos, [0, 1, 0]), mod_api::BlockFace::Down, mod_api::SupportType::Center).unwrap_or(false),
        Some("wall") => {
            let facing = prop(level, state, "facing").unwrap_or_default();
            solid(level, add(pos, offset(opposite(&facing))))
        }
        _ => true,
    }
}

/// getConnectedDirection(state).opposite: the side the block hangs from.
fn six_face_support(level: &dyn LevelHost, state: BlockState) -> &'static str {
    match prop(level, state, "face").as_deref() {
        Some("ceiling") => "up",
        Some("floor") => "down",
        _ => opposite(&prop(level, state, "facing").unwrap_or_default()),
    }
}

struct SixFace;

#[mod_api::horizon_part]
impl BlockPart for SixFace {
    /// getStateForPlacement: the first nearest looking direction it can survive on (up = ceiling, down = floor, each
    /// facing the placer; a side = wall facing back).
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let pos = xyz(ev.context.pos);
        for d in nearest_looking(ev.context.source) {
            let changes = match d {
                "up" => [("face", "ceiling"), ("facing", facing_placer(crate::blocks::placement_yaw(ev.context.source)))],
                "down" => [("face", "floor"), ("facing", facing_placer(crate::blocks::placement_yaw(ev.context.source)))],
                side => [("face", "wall"), ("facing", opposite(side))],
            };
            if let Some(s) = with(level, ev.state, &changes) {
                if six_face_survives(level, pos, s) {
                    return Some(Some(waterlogged(level, s, &ev.fluid)));
                }
            }
        }
        Some(None)
    }

    fn can_survive(&self, level: &dyn LevelHost, ev: &mut CanSurviveEvent) -> Option<bool> {
        Some(six_face_survives(level, xyz(ev.pos), ev.state))
    }

    /// updateShape: air when the block it hangs from changes and it can't survive.
    fn update_shape(&self, level: &mut dyn LevelTicksHost, ev: &mut UpdateShapeEvent) -> Option<BlockState> {
        if dir_name(ev.direction) == six_face_support(level, ev.state) && !six_face_survives(level, xyz(ev.pos), ev.state) {
            return air(level);
        }
        None
    }
}

struct Pouch;

#[mod_api::horizon_part]
impl BlockPart for Pouch {
    /// getStateForPlacement: the first horizontal nearest looking direction, facing back, it can survive with.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let pos = xyz(ev.context.pos);
        let small = level.state_block(ev.state) == Some(POUCH);
        if small && id_at(level, add(pos, [0, -1, 0])).as_deref() == Some(POUCH) {
            return Some(None);
        }
        let d = nearest_looking(ev.context.source).into_iter().find(|d| !matches!(*d, "up" | "down"))?;
        Some(level.state_with_property(ev.state, "facing", opposite(d)).map(|s| waterlogged(level, s, &ev.fluid)))
    }

    /// canSurvive: a pouch not on a pouch; the sack anywhere.
    fn can_survive(&self, level: &dyn LevelHost, ev: &mut CanSurviveEvent) -> Option<bool> {
        let small = level.state_block(ev.state) == Some(POUCH);
        Some(!small || id_at(level, add(xyz(ev.pos), [0, -1, 0])).as_deref() != Some(POUCH))
    }

    /// updateShape: air when the block on its FACING side changes and it can't survive.
    fn update_shape(&self, level: &mut dyn LevelTicksHost, ev: &mut UpdateShapeEvent) -> Option<BlockState> {
        let facing = prop(level, ev.state, "facing").unwrap_or_default();
        let small = level.state_block(ev.state) == Some(POUCH);
        if dir_name(ev.direction) == facing && small && id_at(level, add(xyz(ev.pos), [0, -1, 0])).as_deref() == Some(POUCH) {
            return air(level);
        }
        None
    }
}

/// RingTargetBlock.canSurvive: a solid block behind it.
pub(crate) fn ring_survives(level: &dyn LevelHost, pos: [i32; 3], state: BlockState) -> bool {
    let facing = prop(level, state, "facing").unwrap_or_default();
    solid(level, add(pos, offset(opposite(&facing))))
}

struct RingTarget;

/// RingTargetBlock inherits TargetBlock's projectile pulse and signal on all sides.
/// Its declared boolean waterlogged property adds SimpleWaterloggedBlock to the template.
#[mod_api::horizon_part]
impl BlockPart for RingTarget {
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let pos = xyz(ev.context.pos);
        for d in nearest_looking(ev.context.source) {
            if matches!(d, "up" | "down") {
                continue;
            }
            if let Some(s) = level.state_with_property(ev.state, "facing", opposite(d)) {
                if ring_survives(level, pos, s) {
                    return Some(Some(waterlogged(level, s, &ev.fluid)));
                }
            }
        }
        Some(None)
    }

    fn can_survive(&self, level: &dyn LevelHost, ev: &mut CanSurviveEvent) -> Option<bool> {
        Some(ring_survives(level, xyz(ev.pos), ev.state))
    }

    fn update_shape(&self, level: &mut dyn LevelTicksHost, ev: &mut UpdateShapeEvent) -> Option<BlockState> {
        let facing = prop(level, ev.state, "facing").unwrap_or_default();
        if dir_name(ev.direction) == opposite(&facing) && !ring_survives(level, xyz(ev.pos), ev.state) {
            // Returning a replacement bypasses the template's automatic waterlogged tick.
            if level.state_property(ev.state, "waterlogged") == Some("true") {
                level.schedule_fluid_tick(xyz(ev.pos), "minecraft:water", 5);
            }
            return air(level);
        }
        None
    }
}

/// WallAttachedDirectionalBlock.canAttach checks the supporting face, not the whole block.
pub(crate) fn wall_survives(level: &dyn LevelHost, pos: [i32; 3], state: BlockState) -> bool {
    use mod_api::{BlockFace, SupportType};
    let facing = prop(level, state, "facing").unwrap_or_default();
    let face = match facing.as_str() {
        "north" => BlockFace::North,
        "south" => BlockFace::South,
        "east" => BlockFace::East,
        "west" => BlockFace::West,
        _ => return false,
    };
    level.face_sturdy(add(pos, offset(opposite(&facing))), face, SupportType::Full).unwrap_or(false)
}

struct Policy;

#[mod_api::horizon_part]
impl BlockPart for Policy {
    /// WallAttachedDirectionalBlock.getStateForPlacement: the clicked side when it's a wall, else facing the placer;
    /// none when it can't attach.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let face = dir_name(ev.context.face);
        let facing = if matches!(face, "up" | "down") { facing_placer(crate::blocks::placement_yaw(ev.context.source)) } else { face };
        let s = waterlogged(level, level.state_with_property(ev.state, "facing", facing)?, &ev.fluid);
        Some(wall_survives(level, xyz(ev.context.pos), s).then_some(s))
    }

    /// canAttach: the block behind is sturdy on its face.
    fn can_survive(&self, level: &dyn LevelHost, ev: &mut CanSurviveEvent) -> Option<bool> {
        Some(wall_survives(level, xyz(ev.pos), ev.state))
    }

    fn update_shape(&self, level: &mut dyn LevelTicksHost, ev: &mut UpdateShapeEvent) -> Option<BlockState> {
        let facing = prop(level, ev.state, "facing").unwrap_or_default();
        if dir_name(ev.direction) == opposite(&facing) && !wall_survives(level, xyz(ev.pos), ev.state) {
            return air(level);
        }
        None
    }
}

struct Gilded;

const GILDED_SLOTS: usize = 27;
const GILDED_MENU: &str = "cobblemon:gilded_chest";

/// The comparator signal of each loaded gilded chest (getRedstoneSignalFromBlockEntity), kept by its tick.
static SIGNALS: Mutex<Option<HashMap<(String, [i32; 3]), i32>>> = Mutex::new(None);

/// GildedChestBlock (the real types): a 27-slot container drawn by its block entity (GildedChestBlockRenderer, the
/// bedrock model posed open while `open`, which is true while anyone has it open).
#[mod_api::horizon_part]
impl BlockPart for Gilded {
    /// getStateForPlacement: horizontalDirection.opposite, WATERLOGGED from the fluid there.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        Some(level.state_with_property(ev.state, "facing", facing_placer(crate::blocks::placement_yaw(ev.context.source))).map(|s| waterlogged(level, s, &ev.fluid)))
    }

    /// useWithoutItem: FAIL under a solid-render block; else openMenu and PiglinAi.angerNearbyPiglins(player, true).
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let text = host.block_state_string(ev.state)?;
        if !GILDED.contains(&text.split('[').next().unwrap_or_default()) {
            return None;
        }
        let level = host.level(ev.click.dimension.key().id())?;
        let above = level.block_state(&*host, add(ev.click.pos, [0, 1, 0]))?;
        if host.block_states().is_solid_render(above) == Some(true) {
            return Some(InteractionResult::Fail);
        }
        let player = host.player(ev.click.player)?;
        let entity = host.block_entity(level, ev.click.pos)?;
        let _ = player.open_menu(host, entity);
        anger_piglins(host, level, player.entity());
        Some(InteractionResult::Success)
    }

    fn has_analog_output(&self, level: &dyn LevelHost, ev: &mut HasAnalogOutputEvent) {
        ev.output |= level.state_block(ev.state).is_some_and(|b| GILDED.contains(&b));
    }

    fn analog_output(&self, level: &dyn LevelHost, ev: &mut AnalogOutputEvent) {
        if level.state_block(ev.state).is_some_and(|b| GILDED.contains(&b)) {
            let key = (ev.dimension.key().id().to_owned(), [ev.pos.x, ev.pos.y, ev.pos.z]);
            ev.output = SIGNALS.lock().unwrap().as_ref().and_then(|m| m.get(&key).copied()).unwrap_or(0);
        }
    }
}

/// PiglinAi.angerNearbyPiglins(player, requireVisibility = true): the adult piglins within 16 blocks of the player's
/// box that see the player attack them.
/// shortcut: engine-blocked: no idle-activity check and no ANGRY_AT memory (the anger lasts while the target holds, not 600 ticks,
/// nor spreads to the piglin's allies); upgrade when Horizon exposes Brain activities and memories.
fn anger_piglins(host: &mut dyn ServerHost, level: mod_api::LevelRef, player: mod_api::EntityRef) {
    let Some([lo, hi]) = player.bounding_box(&*host) else { return };
    let Some(target) = host.living(player) else { return };
    let lo = lo.map(|c| c - 16.0);
    let hi = hi.map(|c| c + 16.0);
    for e in level.entities_in(&*host, lo, hi).unwrap_or_default() {
        if !e.kind(&*host).is_some_and(|k| k.id(&*host) == "minecraft:piglin") {
            continue;
        }
        let (Some(living), Some(mob)) = (host.living(e), host.mob(e)) else { continue };
        // PiglinAi.angerNearbyPiglins only recruits idle piglins. An existing attack
        // target rules out idle; never redirect that fight to the chest opener.
        if mob.target(&*host).is_some() || living.baby(&*host) == Some(true) || living.has_line_of_sight(&*host, player) != Some(true) {
            continue;
        }
        let _ = mob.set_brain_target(host, Some(target));
    }
}

/// AbstractContainerMenu.getRedstoneSignalFromContainer: the slots' fill (count / max stack) averaged, as
/// lerpDiscrete(f, 0, 15).
fn signal(fill: &[(u32, u32)]) -> i32 {
    let f = fill.iter().map(|&(n, max)| n as f32 / max.max(1) as f32).sum::<f32>() / GILDED_SLOTS as f32;
    (f * 14.0).floor() as i32 + (f > 0.0) as i32
}

#[test]
fn signal_matches_vanilla() {
    assert_eq!(signal(&[]), 0);
    assert_eq!(signal(&[(1, 64)]), 1);
    assert_eq!(signal(&vec![(64, 64); 27]), 15);
    assert_eq!(signal(&vec![(16, 16); 13]), 7);
}

/// Each drawn gilded chest's `open` and when it last changed (the posable state's transition clock).
static LIDS: Mutex<Option<HashMap<[i32; 3], (bool, std::time::Instant)>>> = Mutex::new(None);

#[mod_api::horizon_part]
impl mod_api::BlockEntityPart for Gilded {
    /// GildedChestBlockRenderer.render: flipped (ZP 180), centred, turned to face its facing, the model posed by how
    /// long ago it opened or closed. The block's own model is INVISIBLE (ENTITYBLOCK_ANIMATED).
    fn block_entity_submit(&self, host: &dyn mod_api::ClientHost, ev: &mut mod_api::BlockEntitySubmitEvent<'_>) {
        if !GILDED.contains(&ev.block) {
            return;
        }
        let text = host.block_state_string(ev.state).unwrap_or_default();
        let open = super::prop_of(&text, "open").as_deref() == Some("true");
        // Direction.toYRot.
        let y_rot = match super::prop_of(&text, "facing").as_deref() { Some("west") => 90.0, Some("north") => 180.0, Some("east") => 270.0, _ => 0.0 };
        let now = std::time::Instant::now();
        let since = {
            let mut lids = LIDS.lock().unwrap();
            let e = lids.get_or_insert_with(HashMap::new).entry(ev.pos).or_insert((open, now - std::time::Duration::from_secs(1)));
            if e.0 != open {
                *e = (open, now);
            }
            now.duration_since(e.1).as_secs_f64()
        };
        let name = ev.block.trim_start_matches("cobblemon:");
        let d = &mut *ev.draw;
        d.push();
        d.rotate_about([0.0, 0.0, 1.0], 180.0, [0.0; 3]);
        d.translate([-0.5, 0.0, 0.5]);
        d.rotate_about([0.0, 1.0, 0.0], y_rot + 180.0, [0.0; 3]);
        crate::render::draw_gilded(d, &format!("cobblemon:textures/block/functional/{name}.png"), open, since);
        d.pop();
    }

    fn block_entity_ticks(&self, _: &dyn mod_api::Host, ev: &mut mod_api::BlockEntityTicksEvent<'_>) {
        ev.ticks |= GILDED.contains(&ev.block);
    }

    /// Keeps the comparator signal; a change answers `Changed`, which tells the comparators.
    fn block_entity_tick(&self, host: &mut dyn ServerHost, ev: &mut mod_api::BlockEntityTickEvent<'_>) {
        let pos = ev.pos;
        let dim = match ev.entity.nbt.get(&"dim".into()) {
            Some(mod_api::Tag::String(d)) => d.to_string_lossy().to_string(),
            _ => {
                let Some(level) = host.levels().list_levels().into_iter().find(|l| {
                    l.block_state(&*host, pos).and_then(|s| host.block_state_string(s)).is_some_and(|s| GILDED.contains(&s.split('[').next().unwrap_or_default()))
                }) else { return };
                let Some(d) = level.dimension().id(&*host) else { return };
                ev.entity.nbt.insert("dim".into(), mod_api::Tag::String(d.as_str().into()));
                d.as_str().to_owned()
            }
        };
        let fill: Vec<(u32, u32)> =
            ev.entity.items.iter().flatten().map(|s| (s.count(), host.max_stack_size(s.item()).unwrap_or(64).min(99))).collect();
        let signal = signal(&fill);
        let mut map = SIGNALS.lock().unwrap();
        if map.get_or_insert_with(HashMap::new).insert((dim, pos), signal) == Some(signal) && ev.entity.nbt.contains_key(&"dim".into()) {
            *ev.reply = mod_api::BlockEntityTickReply::Unchanged;
        }
    }

    /// ChestMenu.threeRows on ContainerScreen (generic_54): 3 rows of 9 at (8, 18), the inventory at (8, 85).
    fn screen(&self, _: &dyn mod_api::Host, ev: &mut mod_api::ScreenEvent<'_>) -> Option<mod_api::Screen> {
        if !GILDED.contains(&ev.block) {
            return None;
        }
        let slots = (0..GILDED_SLOTS).map(|i| crate::blocks::screen_slot([8.0 + 18.0 * (i % 9) as f32, 18.0 + 18.0 * (i / 9) as f32])).collect();
        Some(mod_api::Screen {
            width: 176.0,
            height: 168.0,
            slots,
            inventory_x: 8.0,
            inventory_y: 85.0,
            own_labels: true,
            own_background: true,
            recipe_book: None,
            recipe_book_toggle: None,
            ..Default::default()
        })
    }

    /// ContainerScreen.renderBg (the top 3 rows of generic_54, then its inventory part) and renderLabels: the title
    /// getDefaultName ("Gilded Chest", whatever the colour) at (8, 6), "Inventory" at (8, imageHeight - 94).
    fn screen_draw(&self, host: &dyn mod_api::ClientHost, ev: &mut mod_api::ScreenDrawEvent<'_>) {
        if !GILDED.contains(&ev.block) {
            return;
        }
        let [x, y] = ev.origin.map(|c| c as i32);
        let blit = |dy: i32, v: i32, h: i32| mod_api::GuiDraw::Blit {
            texture: "gui/container/generic_54".into(),
            blend: mod_api::client::hud_layout::Blend::Textured,
            x,
            y: y + dy,
            w: 176,
            h,
            uv: [0.0, v as f32],
            src: [176, h],
            tex: [256, 256],
            color: 0xFFFFFFFF,
        };
        let text = |key: &str, dy: i32| mod_api::GuiDraw::Text { text: mod_api::Text::translate(key, vec![]), x: x + 8, y: y + dy, color: 0xFF404040, shadow: false };
        let _ = ev.draw.gui_paint(&[
            blit(0, 0, 71),
            blit(71, 126, 96),
            text("block.cobblemon.gilded_chest", 6),
            text("container.inventory", 168 - 94),
        ]);
        let _ = host;
    }
}

/// ContainerOpenersCounter: the first viewer opens it (GILDED_CHEST_OPEN), the last one leaving closes it
/// (GILDED_CHEST_CLOSE), each at the chest's front, volume 0.5, pitch 0.9-1.0; `open` follows.
pub(crate) fn gilded_viewers(host: &mut dyn ServerHost, ev: &mut mod_api::ModContainerViewersEvent<'_>) {
    let (now, before) = (ev.viewers > 0, ev.previous > 0);
    if now == before {
        return;
    }
    let Some(level) = host.level(ev.dimension) else { return };
    let Some(state) = level.block_state(&*host, ev.pos) else { return };
    let Some(text) = host.block_state_string(state) else { return };
    if !GILDED.contains(&text.split('[').next().unwrap_or_default()) {
        return;
    }
    let step = offset(&super::prop_of(&text, "facing").unwrap_or_default());
    let at = [ev.pos[0] as f64 + 0.5 + step[0] as f64 * 0.5, ev.pos[1] as f64 + 0.5, ev.pos[2] as f64 + 0.5 + step[2] as f64 * 0.5];
    let sound = if now { GILDED_OPEN } else { GILDED_CLOSE };
    let pitch = crate::molang::random() as f32 * 0.1 + 0.9;
    level.play_sound(host, sound, at, mod_api::SoundSource::Blocks, 0.5, pitch);
    let open = { let meta = host.block_states(); state.with(&meta, "open", if now { "true" } else { "false" }).ok() };
    if let Some(s) = open {
        let _ = level.set_block(host, ev.pos, s, BlockUpdateFlags::CLIENTS);
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("blocks::decor::SIGNALS", SIGNALS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("blocks::decor::LIDS", LIDS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
}
