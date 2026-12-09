//! Apricorn and saccharine boats (CobblemonBoatEntity, CobblemonChestBoatEntity, CobblemonBoatItem,
//! CobblemonBoatRenderer). 26.x gives each wood its own boat entity type, so each Cobblemon boat type is its own
//! entity type here (data/cobblemon/horizon/entity_type/<type>_(chest_)boat.json, on the oak boat templates) rather
//! than Kotlin's one type with a synced `boatType`; the template carries the boat's physics, riding and chest.
//! shortcut: engine-blocked: the template's own drop, pick item and fall-break planks are oak; vehicle_destroy + entity_join_level
//! rename the dropped oak items to this type's while the break's drops join. Upgrade when Horizon's entity type
//! files take a drop item.
//! shortcut: engine-blocked: Horizon 26.3 only takes snowball/cat/parrot/villager/wandering_trader/wolf/zombie entity templates, so the
//! four boat entity type files wait in Cobblemon/docs/pending-entity-types and placing a boat fails; move them back
//! when the oak boat templates are allowed.
//! shortcut: engine-blocked: CobblemonBoatType.mountedOffset (the rider's x offset) is the template's; upgrade when an API sets it.
use std::sync::Mutex;
use std::time::{Duration, Instant};

use mod_api::{
    BlockEntityDrawContext, ClipBlock, ClipFluid, Compound, CubeListBuilder, EntityRenderState, EntityRenderer, Hand,
    HostSide, InteractionResult, ItemPart, LayerDefinition, MeshDefinition, ModelPart, PartPose, Registrar, ServerHost,
    Tag, UseItemEvent,
};

/// CobblemonBoatType, as (name, has chest): the item ids and entity type ids are the same.
pub const BOATS: &[(&str, bool)] =
    &[("apricorn_boat", false), ("apricorn_chest_boat", true), ("saccharine_boat", false), ("saccharine_chest_boat", true)];

/// The boat type's name (`apricorn`) from an id path.
fn wood(name: &str) -> &str {
    name.split('_').next().unwrap_or(name)
}

pub fn register(r: &mut dyn Registrar) {
    for &(name, chest) in BOATS {
        let item = r.item_key(&format!("cobblemon:{name}"));
        r.item_part(item, BoatItem { name, chest });
    }
}

// ---- CobblemonBoatItem ----------------------------------------------------------------------------------------

struct BoatItem {
    name: &'static str,
    chest: bool,
}

/// Player.blockInteractionRange's default, getPlayerPOVHitResult's reach.
const REACH: f64 = 4.5;
/// The boat's box (EntityType.OAK_BOAT's sized(1.375, 0.5625)).
const WIDTH: f64 = 1.375;
const HEIGHT: f64 = 0.5625;

#[mod_api::horizon_part]
impl ItemPart for BoatItem {
    /// CobblemonBoatItem.use.
    fn use_item(&self, side: HostSide, ev: &mut UseItemEvent<'_>) -> Option<InteractionResult> {
        let HostSide::Server(host) = side else { return Some(InteractionResult::Success) };
        Some(place(host, ev.player, ev.hand, self.name, self.chest))
    }
}

fn place(host: &mut dyn ServerHost, player: u128, hand: Hand, name: &str, _chest: bool) -> InteractionResult {
    let Some(p) = host.player(player) else { return InteractionResult::Pass };
    let e = p.entity();
    let (Some(eye), Some(dir), Some(level), Some([yaw, _])) = (e.eye_position(&*host), e.view_vector(&*host), e.level(&*host), e.rotation(&*host))
    else {
        return InteractionResult::Pass;
    };
    let Some(hit) = pov_hit(host, level, eye, dir) else { return InteractionResult::Pass };
    // A rider (any pickable entity) whose grown box holds the eye: pass, as Kotlin does.
    let reach: [f64; 3] = std::array::from_fn(|i| eye[i] + dir[i] * 5.0);
    if let Some(hits) = level.ray_trace_entities(&*host, eye, reach, 1.0, Some(e)) {
        for h in hits {
            if let Some([lo, hi]) = h.entity.bounding_box(&*host) {
                if (0..3).all(|i| eye[i] >= lo[i] && eye[i] <= hi[i]) {
                    return InteractionResult::Pass;
                }
            }
        }
    }
    let half = WIDTH / 2.0;
    let aabb = [hit[0] - half, hit[1], hit[2] - half, hit[0] + half, hit[1] + HEIGHT, hit[2] + half];
    // shortcut: engine-blocked: noCollision counts blocks only (entities aren't checked); upgrade with an entity-aware collision read.
    if level.has_collisions(&*host, aabb) != Some(false) {
        return InteractionResult::Fail;
    }
    let mut nbt = Compound::new();
    nbt.insert("Rotation".into(), Tag::List(vec![Tag::Float(yaw.to_bits()), Tag::Float(0f32.to_bits())]));
    let Some(dim) = level.dimension().id(&*host) else { return InteractionResult::Pass };
    // shortcut: engine-blocked: summoned through /summon's path, which may answer None outside a command; upgrade with a plain
    // entity spawn when one exists.
    if host.summon(&format!("cobblemon:{name}"), &dim, hit, nbt).is_none() {
        return InteractionResult::Fail;
    }
    let _ = e.game_event(host, "minecraft:entity_place");
    if p.is_creative(&*host) != Some(true) {
        if let Some(l) = host.living(e) {
            let stack = l.hand_item(&*host, hand);
            let _ = l.set_hand_item(host, hand, stack.and_then(|s| s.shrink(1)));
        }
    }
    InteractionResult::SuccessServer
}

/// getPlayerPOVHitResult with ClipContext.Fluid.ANY: the block ray (fluids not counted by LevelRef::clip), then a
/// walk along it for the first fluid in front of that block. The point where a block hit lands; None on a miss.
fn pov_hit(host: &dyn ServerHost, level: mod_api::LevelRef, eye: [f64; 3], dir: [f64; 3]) -> Option<[f64; 3]> {
    let end: [f64; 3] = std::array::from_fn(|i| eye[i] + dir[i] * REACH);
    let block = level.clip(host, eye, end, ClipBlock::Outline, ClipFluid::None)?;
    let limit = if block.miss { REACH } else { dist(eye, block.location) };
    let in_fluid = |t: f64| {
        let p: [f64; 3] = std::array::from_fn(|i| eye[i] + dir[i] * t);
        let b = p.map(|v| v.floor() as i32);
        level.fluid_state(host, b).is_some_and(|f| f.amount > 0 && p[1] - b[1] as f64 <= fluid_height(f.amount, f.source))
    };
    let step = 0.05;
    let mut t = 0.0;
    while t < limit {
        let next = (t + step).min(limit);
        if in_fluid(next) {
            // Refine to the surface between the last dry point and this one.
            let (mut lo, mut hi) = (t, next);
            for _ in 0..12 {
                let mid = (lo + hi) / 2.0;
                if in_fluid(mid) { hi = mid } else { lo = mid }
            }
            return Some(std::array::from_fn(|i| eye[i] + dir[i] * hi));
        }
        t = next;
    }
    (!block.miss).then_some(block.location)
}

/// FluidState.getOwnHeight: amount / 9 (a fluid under the same fluid is full height; not known here).
fn fluid_height(amount: u8, _source: bool) -> f64 {
    amount as f64 / 9.0
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

// ---- the drops ------------------------------------------------------------------------------------------------

/// Breaks being dropped: where, which boat, until when.
static BREAKS: Mutex<Vec<([f64; 3], &'static str, Instant)>> = Mutex::new(Vec::new());

/// Hooks::vehicle_destroy: one of ours is about to drop its items.
pub fn destroyed(kind: &str, pos: [f64; 3]) {
    let Some(&(name, _)) = BOATS.iter().find(|(n, _)| kind.strip_prefix("cobblemon:") == Some(*n)) else { return };
    let mut b = BREAKS.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    b.retain(|x| x.2 > now);
    b.push((pos, name, now + Duration::from_millis(250)));
}

/// The oak item the template drops → this boat type's (getDropItem; checkFallDamage's planks).
fn replacement(oak: &str, name: &str) -> Option<String> {
    let w = wood(name);
    match oak {
        "minecraft:oak_boat" => Some(format!("cobblemon:{w}_boat")),
        "minecraft:oak_chest_boat" => Some(format!("cobblemon:{w}_chest_boat")),
        "minecraft:oak_planks" => Some(format!("cobblemon:{w}_planks")),
        _ => None,
    }
}

/// Hooks::entity_join_level: a fresh item dropped where one of ours just broke gets its own item id.
pub fn joined(host: &mut dyn ServerHost, kind: &str, entity: u32, pos: [f64; 3], from_disk: bool) {
    if from_disk || kind != "minecraft:item" {
        return;
    }
    let name = {
        let b = BREAKS.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        match b.iter().find(|x| x.2 > now && dist(x.0, pos) < 2.0) {
            Some(x) => x.1,
            None => return,
        }
    };
    let Some(e) = host.entity(entity) else { return };
    let Some(Tag::Compound(item)) = e.nbt(host).and_then(|c| c.get(&"Item".into()).cloned()) else { return };
    let Some(Tag::String(id)) = item.get(&"id".into()) else { return };
    let Some(new) = replacement(&id.to_string_lossy(), name) else { return };
    let mut item = item.clone();
    item.insert("id".into(), Tag::String(new.as_str().into()));
    let mut c = Compound::new();
    c.insert("Item".into(), Tag::Compound(item));
    let _ = e.merge_nbt(host, c);
}

// ---- CobblemonBoatRenderer ------------------------------------------------------------------------------------

use std::f32::consts::PI;

/// BoatModel.createBoatModel / createChestBoatModel (vanilla's geometry, Cobblemon's layer only renames it).
fn model(chest: bool) -> ModelPart {
    let mut mesh = MeshDefinition::new();
    let root = mesh.root();
    let side = |x: i32, y: i32| CubeListBuilder::create().tex_offs(x, y).add_box([-14.0, -7.0, -1.0], [28.0, 6.0, 2.0]);
    mesh.add_or_replace_child(root, "bottom", CubeListBuilder::create().tex_offs(0, 0).add_box([-14.0, -9.0, -3.0], [28.0, 16.0, 3.0]),
        PartPose::offset_and_rotation(0.0, 3.0, 1.0, PI / 2.0, 0.0, 0.0));
    mesh.add_or_replace_child(root, "back", CubeListBuilder::create().tex_offs(0, 19).add_box([-13.0, -7.0, -1.0], [18.0, 6.0, 2.0]),
        PartPose::offset_and_rotation(-15.0, 4.0, 4.0, 0.0, PI * 1.5, 0.0));
    mesh.add_or_replace_child(root, "front", CubeListBuilder::create().tex_offs(0, 27).add_box([-8.0, -7.0, -1.0], [16.0, 6.0, 2.0]),
        PartPose::offset_and_rotation(15.0, 4.0, 0.0, 0.0, PI / 2.0, 0.0));
    mesh.add_or_replace_child(root, "right", side(0, 35), PartPose::offset_and_rotation(0.0, 4.0, -9.0, 0.0, PI, 0.0));
    mesh.add_or_replace_child(root, "left", side(0, 43), PartPose::offset(0.0, 4.0, 9.0));
    let paddle = |y: i32, x2: f32| {
        CubeListBuilder::create().tex_offs(62, y).add_box([-1.0, 0.0, -5.0], [2.0, 2.0, 18.0]).add_box([x2, -3.0, 8.0], [1.0, 6.0, 7.0])
    };
    mesh.add_or_replace_child(root, "left_paddle", paddle(0, -1.001), PartPose::offset_and_rotation(3.0, -5.0, 9.0, 0.0, 0.0, PI / 16.0));
    mesh.add_or_replace_child(root, "right_paddle", paddle(20, 0.001), PartPose::offset_and_rotation(3.0, -5.0, -9.0, 0.0, PI, PI / 16.0));
    if chest {
        let turn = |x: f32, y: f32, z: f32| PartPose::offset_and_rotation(x, y, z, 0.0, -PI / 2.0, 0.0);
        mesh.add_or_replace_child(root, "chest_bottom", CubeListBuilder::create().tex_offs(0, 76).add_box([0.0; 3], [12.0, 8.0, 12.0]), turn(-2.0, -5.0, -6.0));
        mesh.add_or_replace_child(root, "chest_lid", CubeListBuilder::create().tex_offs(0, 59).add_box([0.0; 3], [12.0, 4.0, 12.0]), turn(-2.0, -9.0, -6.0));
        mesh.add_or_replace_child(root, "chest_lock", CubeListBuilder::create().tex_offs(0, 59).add_box([0.0; 3], [2.0, 4.0, 1.0]), turn(-1.0, -6.0, -1.0));
    }
    let mut m = LayerDefinition::create(mesh, 128, if chest { 128 } else { 64 }).bake_root();
    // BoatModel.setupAnim's animatePaddle at rowing time 0.
    // shortcut: engine-blocked: the paddles rest; the render state carries no rowing time. Upgrade when it does.
    for (part, side) in [("left_paddle", 0.0f32), ("right_paddle", 1.0)] {
        if let Some(p) = m.get_child_mut(part) {
            let x = lerp(-PI / 3.0, -PI / 12.0, (side.sin() + 1.0) / 2.0);
            let mut y = lerp(-PI / 4.0, PI / 4.0, ((side + 1.0).sin() + 1.0) / 2.0);
            if side == 1.0 {
                y = PI - y;
            }
            p.x_rot = x;
            p.y_rot = y;
        }
    }
    m
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

pub struct Boat {
    pub name: &'static str,
    pub chest: bool,
    pub model: ModelPart,
}

impl Boat {
    pub fn new(name: &'static str, chest: bool) -> Boat {
        Boat { name, chest, model: model(chest) }
    }
}

impl EntityRenderer for Boat {
    /// CobblemonBoatRenderer.render.
    /// shortcut: engine-blocked: no hurt wobble, bubble column tilt or water mask (the render state carries none of them).
    fn submit(&self, e: &EntityRenderState, draw: &mut dyn BlockEntityDrawContext) -> Result<(), String> {
        let texture = format!("cobblemon:entity/{}/{}", if self.chest { "chest_boat" } else { "boat" }, wood(self.name));
        draw.push();
        draw.translate([0.0, 0.375, 0.0]);
        draw.rotate_about([0.0, 1.0, 0.0], 180.0 - e.yaw, [0.0; 3]);
        draw.scale([-1.0, -1.0, 1.0]);
        draw.rotate_about([0.0, 1.0, 0.0], 90.0, [0.0; 3]);
        let ok = draw.model_part(&self.model, &texture, 0xFFFFFF);
        draw.pop();
        if ok { Ok(()) } else { Err(format!("unknown sprite {texture}")) }
    }
}

#[cfg(test)]
#[test]
fn drops_and_names() {
    assert_eq!(wood("saccharine_chest_boat"), "saccharine");
    assert_eq!(replacement("minecraft:oak_chest_boat", "apricorn_chest_boat").as_deref(), Some("cobblemon:apricorn_chest_boat"));
    assert_eq!(replacement("minecraft:oak_planks", "saccharine_boat").as_deref(), Some("cobblemon:saccharine_planks"));
    assert_eq!(replacement("minecraft:chest", "apricorn_chest_boat"), None);
    assert!((fluid_height(8, true) - 8.0 / 9.0).abs() < 1e-9);
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("boat::BREAKS", BREAKS.lock().map_or(0, |g| g.len())));
}
