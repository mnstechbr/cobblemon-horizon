//! The machine's blocks (FossilAnalyzerBlock, MonitorBlock, RestorationTankBlock, MultiblockBlock), their items'
//! placement (setPlacedBy validates the multiblock), and the block entities of the analyzer and the tank, which keep
//! the machine for a restart and draw it on clients (FossilAnalyzerRenderer, RestorationTankRenderer).
use mod_api::{
    AnalogOutputEvent, BlockEntityOnLoadEvent, BlockEntityPart, BlockEntitySubmitEvent, BlockEntityUpdateTagEvent,
    BlockPart, BlockPos, BlockState, BlockUpdateFlags, ClientHost, Compound, Direction, HasAnalogOutputEvent, HostSide,
    Identifier, InteractionResult, ItemDisplayContext, ItemPart, ItemStack, LevelHost, LevelTicksHost, LevelWriteHost,
    NeighborChangedEvent, OnBlockPlacedByEvent, PistonPushReactionEvent, PushReaction, Registrar, ServerHost,
    StandaloneModelsEvent, StateForPlacementEvent, Tag, UpdateShapeEvent, UseWithoutItemEvent,
};
use serde_json::Value;

use super::{ANALYZER, KEY, MONITOR, TANK};

/// Models the tank's renderer draws besides its blockstate (CobblemonBakingOverrides): the connector, then the fluid
/// at fill stages 1 to 8, then bubbling while it runs.
const MODELS: [&str; 10] = [
    "restoration_tank_connector",
    "restoration_tank_fluid_chunked_1",
    "restoration_tank_fluid_chunked_2",
    "restoration_tank_fluid_chunked_3",
    "restoration_tank_fluid_chunked_4",
    "restoration_tank_fluid_chunked_5",
    "restoration_tank_fluid_chunked_6",
    "restoration_tank_fluid_chunked_7",
    "restoration_tank_fluid_chunked_8",
    "restoration_tank_fluid_bubbling",
];

pub(crate) fn register(r: &mut dyn Registrar) {
    let (analyzer, monitor, tank) = (r.block_key(ANALYZER), r.block_key(MONITOR), r.block_key(TANK));
    r.block_part(analyzer, AnalyzerBlock);
    r.block_part(monitor, MonitorBlock);
    r.block_part(tank, TankBlock);
    for id in [ANALYZER, MONITOR, TANK] {
        let item = r.item_key(id);
        r.item_part(item, MachineItem);
    }
    // CobblemonBlockEntities.FOSSIL_ANALYZER and RESTORATION_TANK (both halves; only the base holds the machine).
    // The tank top carries no block entity: its part in a machine is known from the analyzer's. The monitor's
    // (FOSSIL_MULTIBLOCK) keeps its disk.
    super::monitor::register(r);
    let analyzer_type = r.block_entity_type("fossil_analyzer").blocks(&["fossil_analyzer"]).build();
    let tank_type = r.block_entity_type("restoration_tank").blocks(&["restoration_tank"]).build();
    for t in [analyzer_type, tank_type] {
        if let Err(e) = r.block_entity_part(&t, Machine) {
            eprintln!("[cobblemon] fossil machine block entity part refused: {e:?}");
        }
    }
}

/// Hooks::standalone_models: what the tank's renderer draws.
pub fn standalone_models(ev: &mut StandaloneModelsEvent<'_>) {
    ev.models.extend(MODELS.iter().map(|m| format!("cobblemon:block/{m}")));
}

/// horizontalDirection: the way the placer looks.
fn facing(yaw: f32) -> &'static str {
    match ((yaw / 90.0 + 0.5).floor() as i32) & 3 {
        0 => "south",
        1 => "west",
        2 => "north",
        _ => "east",
    }
}

fn prop(text: &str, name: &str) -> Option<String> {
    let (_, props) = text.trim_end_matches(']').split_once('[')?;
    props.split(',').find_map(|kv| kv.strip_prefix(name)?.strip_prefix('=').map(str::to_owned))
}

fn arr(p: BlockPos) -> [i32; 3] {
    [p.x, p.y, p.z]
}

/// MultiblockBlock.useWithoutItem: the machine's, when the block is in one.
fn use_machine(host: &mut dyn ServerHost, ev: &UseWithoutItemEvent<'_>, pos: [i32; 3]) -> Option<InteractionResult> {
    let level = host.level(ev.click.dimension.key().id())?;
    super::use_on(host, level, pos, ev.click.player)
}

struct AnalyzerBlock;

#[mod_api::horizon_part]
impl BlockPart for AnalyzerBlock {
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        Some(level.block_state_id(&format!("{ANALYZER}[facing={},on=false]", facing(crate::blocks::placement_yaw(ev.context.source)))))
    }

    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        use_machine(host, ev, ev.click.pos)
    }

    fn piston_push_reaction(&self, _: &mut PistonPushReactionEvent) -> Option<PushReaction> {
        Some(PushReaction::Immoveable)
    }
}

struct MonitorBlock;

#[mod_api::horizon_part]
impl BlockPart for MonitorBlock {
    /// useItemOn: a disk, an Up-Grade or a Dubious Disc; anything else tries useWithoutItem.
    fn use_item_on(&self, host: &mut dyn ServerHost, ev: &mut mod_api::UseItemOnEvent<'_>) -> Option<InteractionResult> {
        super::monitor::use_item(host, ev)
    }

    /// useWithoutItem: the disk comes out.
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        super::monitor::use_empty(host, ev)
    }

    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        Some(level.block_state_id(&format!("{MONITOR}[facing={},screen=off]", facing(crate::blocks::placement_yaw(ev.context.source)))))
    }

    fn has_analog_output(&self, _: &dyn LevelHost, ev: &mut HasAnalogOutputEvent) {
        ev.output = true;
    }

    fn analog_output(&self, _: &dyn LevelHost, ev: &mut AnalogOutputEvent) {
        ev.output = super::analog(ev.dimension.key().id(), arr(ev.pos));
    }

    fn piston_push_reaction(&self, _: &mut PistonPushReactionEvent) -> Option<PushReaction> {
        Some(PushReaction::Immoveable)
    }
}

struct TankBlock;

#[mod_api::horizon_part]
impl BlockPart for TankBlock {
    /// getStateForPlacement: the bottom half, when the top one has room.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let BlockPos { x, y, z } = ev.context.pos;
        if y + 1 >= level.min_y() + level.height() || !crate::blocks::replaceable(level, [x, y + 1, z]) {
            return Some(None);
        }
        Some(level.block_state_id(&format!("{TANK}[facing={},part=bottom,on=false,triggered=false]", facing(crate::blocks::placement_yaw(ev.context.source)))))
    }

    /// updateShape: each half goes when the other one does.
    fn update_shape(&self, level: &mut dyn LevelTicksHost, ev: &mut UpdateShapeEvent) -> Option<BlockState> {
        let part = prop(&level.state_string(ev.state)?, "part")?;
        let other = match (part.as_str(), ev.direction) {
            ("top", Direction::Down) | ("bottom", Direction::Up) => ev.neighbour,
            _ => return None,
        };
        if level.state_block(other) == Some(TANK) {
            return None;
        }
        level.block_state_id("minecraft:air")
    }

    /// useWithoutItem: the top half answers as the bottom one.
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let [x, y, z] = ev.click.pos;
        let level = host.level(ev.click.dimension.key().id())?;
        let top = level.block_property(&*host, ev.click.pos, "part").as_deref() == Some("top");
        let below_is_base = level.block_property(&*host, [x, y - 1, z], "part").as_deref() == Some("bottom");
        let pos = if top && below_is_base { [x, y - 1, z] } else { ev.click.pos };
        use_machine(host, ev, pos)
    }

    /// neighborChanged: a rising signal on either half lets a finished Pokémon out (onTriggerEvent).
    fn neighbor_changed(&self, level: &mut dyn LevelWriteHost, ev: &mut NeighborChangedEvent) {
        let p = arr(ev.pos);
        let powered = level.has_neighbor_signal(p) || level.has_neighbor_signal([p[0], p[1] + 1, p[2]]);
        super::tank_signal(ev.dimension.key().id(), p, powered);
    }

    fn has_analog_output(&self, _: &dyn LevelHost, ev: &mut HasAnalogOutputEvent) {
        ev.output = true;
    }

    fn analog_output(&self, _: &dyn LevelHost, ev: &mut AnalogOutputEvent) {
        ev.output = super::analog(ev.dimension.key().id(), arr(ev.pos));
    }

    fn piston_push_reaction(&self, _: &mut PistonPushReactionEvent) -> Option<PushReaction> {
        Some(PushReaction::Immoveable)
    }
}

struct MachineItem;

#[mod_api::horizon_part]
impl ItemPart for MachineItem {
    /// setPlacedBy: the tank's top half first, then MultiblockBlock's validate.
    fn on_block_placed_by(&self, host: &mut dyn ServerHost, ev: &mut OnBlockPlacedByEvent<'_>) {
        let Some(level) = ev.placer.and_then(|p| p.level(&*host)) else { return };
        let [x, y, z] = ev.pos;
        let text = host.block_state_string(ev.state).unwrap_or_default();
        if text.starts_with(TANK) {
            if let Some(top) = host.block_state_id(&text.replace("part=bottom", "part=top")) {
                let _ = level.set_block(host, [x, y + 1, z], top, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
            }
        }
        super::validate(host, level, ev.pos);
    }
}

/// RestorationTankRenderer's EMBRYO_CURVE_n: parabolaFunction(peak, period 1) reranged to [min, max] (0 outside,
/// where the parabola is 0) and time-dilated by 2.5.
fn embryo_curve(peak: f32, min: f32, max: f32, t: f32) -> f32 {
    let t = t * 2.5;
    let x = if (min..=max).contains(&t) { (t - min) / (max - min) } else { 0.0 };
    -4.0 * peak * (x - 0.5).powi(2) + peak
}

/// FOSSIL_CURVE.
fn fossil_curve(t: f32) -> f32 {
    -0.4 * (t * 2.5 - 2.5).powi(2) + 1.0
}

/// The scale of each tank model at `completion` (0..1): the three embryo stages, then the fetus.
fn growth(completion: f32) -> [f32; 4] {
    [embryo_curve(0.5, 0.0, 0.8, completion), embryo_curve(0.9, 0.2, 1.2, completion), embryo_curve(1.0, 0.6, 1.4, completion), fossil_curve(completion)]
}

/// RestorationTankRenderer.renderFetus: each model whose curve is above 0 at the completion, scaled by it (full
/// size once done), in the tank's middle turned toward the connector, grown from its yGrowthPoint.
fn draw_fetus(d: &mut dyn mod_api::BlockEntityDrawContext, v: &Value, facing: &str, connector: Option<&str>) {
    let Some(fossil) = v["InsertedFossil"].as_str() else { return };
    let time_remaining = v["TimeLeft"].as_i64().unwrap_or(0) as i32;
    let completion = (1.0 - time_remaining as f32 / super::TIME_TO_TAKE as f32).clamp(0.0, 1.0);
    let path = fossil.rsplit(':').next().unwrap_or(fossil);
    let mut fetus = format!("{path}_fetus");
    let Some(fetus_dims) = crate::render::fossil_dims(&fetus).or_else(|| {
        fetus = "substitute_fetus".into();
        crate::render::fossil_dims(&fetus)
    }) else {
        return;
    };
    let ccw = match facing {
        "north" => "west",
        "west" => "south",
        "south" => "east",
        _ => "north",
    };
    let opposite = match facing {
        "north" => "south",
        "south" => "north",
        "west" => "east",
        _ => "west",
    };
    let turn = if connector == Some(ccw) {
        Some(-90.0)
    } else if connector == Some(facing) {
        Some(180.0)
    } else if connector != Some(opposite) {
        Some(90.0)
    } else {
        None
    };
    let age = d.game_time() as f32 + d.partial();
    let names = ["embryo_stage1", "embryo_stage2", "embryo_stage3", fetus.as_str()];
    for (name, curve) in names.iter().zip(growth(completion)) {
        if curve <= 0.0 {
            continue;
        }
        let Some([max_scale, _, growth_point]) = crate::render::fossil_dims(name) else { continue };
        let scale = if time_remaining == 0 { max_scale } else { curve * max_scale };
        d.push();
        d.translate([0.5, 1.0 + fetus_dims[1], 0.5]);
        d.rotate_about([0.0, 0.0, 1.0], 180.0, [0.0; 3]);
        if let Some(t) = turn {
            d.rotate_about([0.0, 1.0, 0.0], t, [0.0; 3]);
        }
        d.scale([scale; 3]);
        d.translate([0.0, growth_point, 0.0]);
        crate::render::draw_fossil(d, name, &[], age);
        d.pop();
    }
}

/// The machine as a block entity's compound holds it.
fn machine_of(c: &Compound) -> Option<Value> {
    match c.get(&KEY.into()) {
        Some(Tag::String(s)) => serde_json::from_str(&s.to_string_lossy()).ok(),
        _ => None,
    }
}

struct Machine;

#[mod_api::horizon_part]
impl BlockPart for Machine {}

#[mod_api::horizon_part]
impl BlockEntityPart for Machine {
    /// Clients get the whole compound: the analyzer draws its fossils, the tank its fluid, from it.
    fn block_entity_update_tag(&self, ev: &mut BlockEntityUpdateTagEvent<'_>) -> Option<Compound> {
        Some(ev.entity.nbt.clone())
    }

    /// A saved analyzer brings its machine back.
    fn block_entity_on_load(&self, side: HostSide, ev: &mut BlockEntityOnLoadEvent) {
        let HostSide::Server(host) = side else { return };
        let Some(v) = ev.entity.data(&*host).as_ref().and_then(machine_of) else { return };
        let (Some(level), Some(pos)) = (ev.entity.level(&*host), ev.entity.position(&*host)) else { return };
        if let Some(dim) = level.dimension().id(&*host) {
            super::loaded(dim, pos, &v);
        }
    }

    fn block_entity_client_ticks(&self, _: &dyn ClientHost, ev: &mut mod_api::BlockEntityClientTicksEvent<'_>) {
        ev.ticks |= ev.block == TANK;
    }

    /// FossilMultiblockStructure.tick on the client: the active loop at the tank base, (re)started each 20 ticks
    /// while running and at the client's own startMachine, stopped once it stops (stopMachine).
    fn block_entity_client_tick(&self, host: &mut dyn ClientHost, ev: &mut mod_api::BlockEntityClientTickEvent<'_>) {
        const LOOP: &str = "cobblemon:block.fossil_machine.active_loop";
        let Some(s) = machine_of(&ev.entity.nbt).as_ref().and_then(super::Structure::from_json).filter(|s| s.tank == ev.pos) else { return };
        crate::sound::block_ticked(ev.pos);
        let starting = s.time_remaining == -1 && s.organic >= super::MATERIAL_TO_START && s.fossil.is_some();
        if s.has_created || !(s.is_running() || starting) {
            crate::sound::block_stop(&*host, ev.pos, LOOP);
            return;
        }
        // machineStartTime isn't synced, so the client's is 0.
        let second = ev.block_entity.level(&*host).and_then(|l| l.game_time(&*host)).is_some_and(|t| t % 20 == 0);
        if (starting || second) && !crate::sound::block_active(&*host, ev.pos, LOOP) {
            crate::sound::block_play(&*host, ev.pos, LOOP, 1.0, 1.0);
        }
    }

    fn block_entity_submit(&self, host: &dyn ClientHost, ev: &mut BlockEntitySubmitEvent<'_>) {
        let Some(v) = machine_of(&ev.entity.nbt) else { return };
        if ev.block == ANALYZER {
            draw_analyzer(host, ev, &v);
        } else if ev.block == TANK {
            draw_tank(host, ev, &v);
        }
    }
}

/// FossilAnalyzerRenderer: the inserted fossils lying stacked in the analyzer.
fn draw_analyzer(host: &dyn ClientHost, ev: &mut BlockEntitySubmitEvent<'_>, v: &Value) {
    let facing = host.block_state_string(ev.state).and_then(|s| prop(&s, "facing")).unwrap_or_else(|| "south".into());
    // Direction.toYRot, plus 180 for west and east; and the small push away from the front.
    let (y_rot, off) = match facing.as_str() {
        "north" => (180.0, [0.0, 0.05]),
        "east" => (270.0 + 180.0, [-0.05, 0.0]),
        "west" => (90.0 + 180.0, [0.05, 0.0]),
        _ => (0.0, [0.0, -0.05]),
    };
    let items = v["InsertedFossilStacks"].as_array().cloned().unwrap_or_default();
    for (i, id) in items.iter().enumerate() {
        let Some(key) = id.as_str().and_then(|s| Identifier::parse(s).ok()).and_then(|id| host.item_key(&id)) else { continue };
        let stack = ItemStack::of(key);
        let d = &mut *ev.draw;
        d.push();
        d.translate([0.5 + off[0], 0.4 + i as f32 * 0.1, 0.5 + off[1]]);
        d.rotate_about([0.0, 1.0, 0.0], y_rot, [0.0; 3]);
        d.rotate_about([0.0, 0.0, 1.0], 180.0, [0.0; 3]);
        d.rotate_about([1.0, 0.0, 0.0], 90.0, [0.0; 3]);
        d.scale([0.7, 0.7, 0.7]);
        d.item(&stack, ItemDisplayContext::None, None, 0);
        d.pop();
    }
}

// RestorationTankRenderer.putBulkData: all faces receive 0.75 RGB,
// including faces with no tint index. The material comes from the model.
const TANK_COLOR: u32 = 0xFFBF_BFBF;

fn tank_stage(running: bool, created: bool, fill: i32) -> usize {
    if running { 9 } else if created { 8 } else { fill.clamp(1, 8) as usize }
}

/// RestorationTankRenderer: the connector toward the analyzer, the embryos and fetus growing while it runs, and the
/// fluid's level.
fn draw_tank(host: &dyn ClientHost, ev: &mut BlockEntitySubmitEvent<'_>, v: &Value) {
    let model = |i: usize| {
        let id = Identifier::parse(&format!("cobblemon:block/{}", MODELS[i])).ok()?;
        // shortcut: resolved each frame rather than once per resource reload; cheap, as nothing is baked here.
        host.render_assets().model(&id).ok()
    };
    let d = &mut *ev.draw;
    let connector = v["ConnectorDirection"].as_str();
    let turn = match connector {
        Some("east") => 270.0,
        Some("south") => 180.0,
        Some("west") => 90.0,
        _ => 0.0,
    };
    d.rotate_about([0.0, 1.0, 0.0], turn, [0.5, 0.0, 0.5]);
    if connector.is_some() {
        if let Some(m) = model(0) {
            let _ = d.terrain_model_colored(m, Default::default(), TANK_COLOR);
        }
    }
    let organic = v["OrganicContent"].as_i64().unwrap_or(0) as i32;
    let fill = organic * 8 / 128;
    let created = v["HasCreatedPokemon"].as_bool().unwrap_or(false);
    let running = v["TimeLeft"].as_i64().unwrap_or(-1) > 0;
    if fill == 0 && !created {
        return;
    }
    if running || created {
        let facing = host.block_state_string(ev.state).and_then(|s| prop(&s, "facing")).unwrap_or_else(|| "south".into());
        draw_fetus(&mut *ev.draw, v, &facing, connector);
    }
    let d = &mut *ev.draw;
    // FLUID_MODELS: bubbling while running, the full tank once done, else the fill stage.
    let index = tank_stage(running, created, fill);
    if let Some(m) = model(index) {
        let _ = d.terrain_model_colored(m, Default::default(), TANK_COLOR);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tank_materials_and_stages() {
        assert_eq!(super::tank_stage(true, true, 0), 9);
        assert_eq!(super::tank_stage(false, true, 1), 8);
        assert_eq!(super::tank_stage(false, false, 9), 8);
        for (i, name) in super::MODELS.iter().enumerate().skip(1) {
            if i <= 8 {
                assert_eq!(super::tank_stage(false, false, i as i32), i);
            }
            let file = format!("{}/assets/cobblemon/models/block/{name}.json", env!("CARGO_MANIFEST_DIR"));
            let v: serde_json::Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
            assert_eq!(v["render_type"], "minecraft:translucent", "{name}");
        }
    }

    #[test]
    fn growth_curves() {
        // early: only the first embryo; at the end: only the fetus, at full size.
        let g = super::growth(0.05);
        assert!(g[0] > 0.1 && g[1] < 1e-6 && g[2] < 1e-6 && g[3] < 0.0);
        let g = super::growth(1.0);
        assert!(g[0] < 1e-6 && g[1] < 1e-6 && g[2] < 1e-6 && (g[3] - 1.0).abs() < 1e-6);
        // the first embryo peaks at 0.5 halfway through its range (t = 0.4 / 2.5)
        assert!((super::embryo_curve(0.5, 0.0, 0.8, 0.16) - 0.5).abs() < 1e-5);
    }
}
