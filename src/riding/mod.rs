//! Pokémon riding (api/riding): a player rides their own sent-out Pokémon, mounted from the interaction wheel's ride
//! button; the species' riding behaviours (land/horse, air/bird, hover, jet, rocket, liquid/dolphin, submarine, boat)
//! drive it, switching style as RidingController does; stamina shows in the jump bar; the send key dismounts.
//!
//! Cobblemon moves the ride on the driver's client. Here the server runs the controller every tick from the input
//! the driver's client sends up (`INPUT`), moves the Pokémon (its AI paused, its own gravity off, as every
//! behaviour's gravity() is 0), and sends the driver the stamina bar and the view the ride wants (`STATE`). Every
//! player in the level gets the ride's pose type, riding style and MoLang riding state (`POSE`) for the renderer.
//! The owner drives (seat 1); once they are aboard, other players crouch-click the Pokémon to take the next free seat
//! (Seat, occupiedSeats). The ride's stats read the Pokémon's ride boosts ([boost]).
//! shortcut: engine-blocked: no passenger attachment or rider position hook, so every rider, the driver too, sits on an
//! invisible `minecraft:interaction` (tagged SEAT_TAG). The driver supplies animated seat locators; seat_pos
//! also applies the orientation spring, falling back to rest locators. Vanilla's started_riding sees an interaction, so
//! riding fires cobblemon:ride_pokemon for the ride_pokemon advancement. Seat them on the Pokémon itself (positionRider)
//! when entity types can carry several passengers at chosen points.
pub mod behaviour;
pub mod boost;
pub mod client;
pub mod controller;
pub mod debug;
pub mod debug_client;
mod data;
pub mod math;
pub mod props;

use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::{
    BlockFace, ClipBlock, ClipFluid, EntityInteractEvent, EntityMountEvent, EntityRef, Flow, Hand, Host,
    HostSide, IPayloadContext, IPayloadHandler, InteractionResult, LevelRef, PayloadBytes, PayloadHandleError, PayloadId,
    PlayerRef, ServerHost, SupportType,
};
use serde_json::json;

use self::controller::{Controller, Input, Sense};
use self::math::V3;
use crate::party::{self, sendout};

/// C→S, every client tick while riding: the driver's input (see [client]).
pub const INPUT: &str = "cobblemon:ride_input";
/// S→C to the driver: `{"vehicle", "slot", "stamina", "look"}`, or `{"vehicle": null}` when the ride ends.
pub const STATE: &str = "cobblemon:ride_state";
/// S→C to the level: `{"entity", "pose", "style", "q": {name: value}}`, pose null when the ride ends.
pub const POSE: &str = "cobblemon:ride_pose";
/// The tag of the interaction entities that stand in for the extra seats.
const SEAT_TAG: &str = "cobblemon_seat";

/// LivingEntity's default step height, restored after a ride changed it.
const STEP: f64 = 0.6;

struct Ride {
    player: u128,
    entity: u32,
    uuid: String,
    slot: usize,
    ctl: Controller,
    input: Input,
    /// Position and the movement set last tick: the axes that fell short were blocked.
    last_pos: V3,
    last_delta: V3,
    /// The last POSE payload sent, to send only changes.
    sent: String,
    /// The model's scale (baseScale), for the seat locators.
    scale: f64,
    /// The driver's seat entity.
    seat: u32,
    /// The players in the other seats (occupiedSeats without the driver's seat 0).
    passengers: Vec<Passenger>,
    /// OrientationController's render orientation (the spring that smooths the drawn rotation), while active.
    spring: Option<math::QSpring>,
}

struct Passenger {
    player: u128,
    /// The interaction entity they sit on.
    seat: u32,
    /// Index into the form's seats.
    index: usize,
}

enum Job {
    Mount(u128, u32),
    Board(u128, u32),
    Dismount(u128, usize),
    Input(u128, Input),
    Discard(u32),
    /// A riding debug screen's packet ([debug]).
    Debug(u128, serde_json::Value),
    /// A seat a rider was tagged with, looked for this many more ticks (its chunk's entities load after login).
    Stale(u128, u32),
}

static RIDES: Mutex<Vec<Ride>> = Mutex::new(vec![]);
static JOBS: Mutex<Vec<Job>> = Mutex::new(vec![]);
/// Set while this module mounts or dismounts, so [entity_mount] lets it through.
static OURS: Mutex<bool> = Mutex::new(false);
/// The player logging out: their seat tags stay on for their next login (see [drop_seats]).
static LEAVING: Mutex<Option<u128>> = Mutex::new(None);

/// The interaction wheel's ride button (InteractPokemonPacket RIDE).
pub fn request_mount(player: u128, entity: u32) {
    JOBS.lock().unwrap().push(Job::Mount(player, entity));
}

pub struct InputHandler;

impl IPayloadHandler for InputHandler {
    fn handle(&self, payload: PayloadBytes, ctx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(player) = ctx.player() else { return Ok(()) };
        let text = String::from_utf8_lossy(&payload.0);
        let job = match text.split_once(' ') {
            Some(("dismount", slot)) => slot.trim().parse().ok().map(|s| Job::Dismount(player.uuid(), s)),
            Some(("input", rest)) => client::parse_input(rest).map(|i| Job::Input(player.uuid(), i)),
            _ => None,
        };
        JOBS.lock().unwrap().extend(job);
        Ok(())
    }
}

/// The world as the behaviours read it, from one level.
struct LevelWorld<'a> {
    host: &'a dyn Host,
    level: LevelRef,
}

impl behaviour::World for LevelWorld<'_> {
    fn solid(&self, p: [i32; 3]) -> bool {
        self.level.block(self.host, p).is_some_and(|b| !b.id(self.host).ends_with("air"))
    }
    fn fluid(&self, p: [i32; 3]) -> bool {
        self.level.fluid_state(self.host, p).is_some_and(|f| f.amount > 0)
    }
    fn sturdy_up(&self, p: [i32; 3]) -> bool {
        self.level.block_face_sturdy(self.host, p, BlockFace::Up, SupportType::Full) == Some(true)
    }
    fn clip_miss(&self, from: V3, to: V3) -> bool {
        self.level.clip(self.host, from, to, ClipBlock::Collider, ClipFluid::None).is_none_or(|h| h.miss)
    }
}

/// The RidingProperties of a party Pokémon: its form's own riding, else the species', with its ride boosts.
pub(crate) fn props_of(mon: &party::Pokemon) -> Option<props::Props> {
    let aspects = mon.all_aspects();
    let form = crate::aspects::form(&mon.species, &aspects).map(|f| f.aspects.join(",")).unwrap_or_default();
    let key = format!("{}/{form}", mon.species);
    props::props(&mon.species, &form).map(|p| crate::commands::dev::ride_overrides(&key, &mon.uuid, p.with_boosts(boost::boosts(mon))))
}

/// The model scale render.rs draws the Pokémon at (the form's baseScale, or /changescale's).
fn model_scale(mon: &party::Pokemon) -> f64 {
    let aspects = mon.all_aspects();
    crate::commands::dev::size(&mon.species)
        .map(|d| d.scale)
        .or(crate::aspects::form(&mon.species, &aspects).map(|f| f.base_scale))
        .unwrap_or(1.0) as f64
}

/// The ride of a Pokémon whose boosts changed reads them from now on (PokemonEntity.RIDE_BOOSTS), its settings
/// evaluated again (Cobblemon evaluates the stat expressions every tick).
pub(crate) fn refresh_boosts(uuid: &str, boosts: HashMap<String, f32>) {
    for r in RIDES.lock().unwrap().iter_mut().filter(|r| r.uuid == uuid) {
        r.ctl.props.boosts = boosts.clone();
        let props = &r.ctl.props;
        if let Some(c) = r.ctl.ctx.as_mut() {
            if let Some(s) = props.settings(c.style) {
                c.settings = s;
            }
        }
    }
}

/// LivingEntity.aiStep zeroes a velocity axis smaller than this.
const MIN_AXIS: f64 = 0.003;

fn sense(host: &dyn Host, e: EntityRef, last: Option<(V3, V3)>) -> Option<Sense> {
    let pos = e.position(host)?;
    let bb = e.bounding_box(host)?;
    let water = |f: Option<Option<String>>| f.flatten();
    let eye = water(e.eye_fluid(host));
    let mut s = Sense {
        pos,
        bb,
        height: e.dimensions(host).map_or(bb[1][1] - bb[0][1], |d| d[1]),
        eye_y: pos[1] + e.eye_height(host).unwrap_or(0.0),
        on_ground: e.on_ground(host).unwrap_or(false),
        in_water: e.is_in_water(host).unwrap_or(false),
        in_lava: e.is_in_lava(host).unwrap_or(false),
        under_water: eye.as_deref() == Some("minecraft:water"),
        eye_in_lava: eye.as_deref() == Some("minecraft:lava"),
        ..Default::default()
    };
    if let Some((last_pos, tried)) = last {
        // Entity.move zeroes the axes it couldn't move along; we see that as the move falling short
        for i in 0..3 {
            let moved = pos[i] - last_pos[i];
            // LivingEntity.aiStep drops an axis under 0.003 before the move; that is no collision
            s.blocked[i] = tried[i].abs() >= MIN_AXIS && moved.abs() + 1e-4 < tried[i].abs();
        }
        s.h_col = s.blocked[0] || s.blocked[2];
        s.v_col = s.blocked[1];
    }
    Some(s)
}

/// isRideableFor: the player's own sent-out Pokémon in reach, not in battle, big enough, with seats and a behaviour
/// active where it is.
pub fn can_ride(host: &mut dyn ServerHost, player: u128, entity: u32) -> bool {
    prepare(host, player, entity).is_some()
}

fn prepare(host: &mut dyn ServerHost, player: u128, entity: u32) -> Option<(Controller, String, usize, f64)> {
    let uuid = sendout::owner_of(player, entity)?;
    if crate::battle::wild::in_battle(player) || RIDES.lock().unwrap().iter().any(|r| r.entity == entity || r.player == player) {
        return None;
    }
    let party = party::load(host, player);
    let slot = party.iter().position(|p| p.uuid == uuid)?;
    let props = props_of(&party[slot]).filter(|p| p.rideable())?;
    if (party[slot].effective_scale() as f64) < crate::config::get().minimumRidingScale {
        return None;
    }
    let scale = model_scale(&party[slot]);
    let host: &dyn Host = host;
    let e = host.entity(entity)?;
    // canInteractWithEntity(this, entityInteractionRange()): the box within twice the range of the eyes, as upstream.
    let pe = host.player(player)?.entity();
    let range = 2.0 * host.living(pe).and_then(|l| l.attribute_value(host, "minecraft:entity_interaction_range")).unwrap_or(3.0);
    let (Some(eye), Some([lo, hi])) = (pe.eye_position(host), e.bounding_box(host)) else { return None };
    if (0..3).map(|i| (eye[i] - eye[i].clamp(lo[i], hi[i])).powi(2)).sum::<f64>() >= range * range {
        return None;
    }
    let yaw = e.rotation(host).map_or(0.0, |r| r[0]);
    let mut ctl = Controller::new(props, yaw);
    let s = sense(host, e, None)?;
    let world = LevelWorld { host, level: e.level(host)? };
    let stamina = party[slot].ride_stamina;
    ctl.mount(&s, &world, stamina).then_some((ctl, uuid, slot, scale))
}

/// tryRidingPokemon.
fn mount(host: &mut dyn ServerHost, player: u128, entity: u32) {
    let Some((ctl, uuid, slot, scale)) = prepare(host, player, entity) else { return };
    let (Some(p), Some(e)) = (host.player(player), host.entity(entity)) else { return };
    // addPassenger: the rest of the player's party goes back
    for other in sendout::out_uuids(player).into_iter().filter(|u| *u != uuid) {
        sendout::recall(host, player, &other);
    }
    let Some(seat) = seat_on(host, p, e, &ctl.props, scale, 0) else {
        eprintln!("[cobblemon] riding: no seat for entity {entity}");
        return;
    };
    if let Some(m) = host.mob(e) {
        m.stop(host);
        if let Err(err) = m.set_ai_paused(host, true) {
            eprintln!("[cobblemon] riding: AI pause refused: {err:?}");
        }
    }
    e.set_no_gravity(host, true);
    let last_pos = e.position(&*host).unwrap_or_default();
    let props = ctl.props.clone();
    RIDES.lock().unwrap().push(Ride {
        player, entity, uuid, slot, ctl, input: Input::default(), last_pos, last_delta: [0.0; 3], sent: String::new(), scale,
        seat, passengers: vec![], spring: None,
    });
    crate::advancements::fire(host, player, "cobblemon:ride_pokemon", |_| true);
    // RidePokemonEvent.Post -> AdvancementHandler.startRiding
    crate::advancements::fire(host, player, "cobblemon:riding_stat_boost", move |c| boost::criterion(c, &props, true));
}

/// Where seat `index`'s rider goes (PokemonClientDelegate.positionRider: the locator turned by the body's yaw, the
/// rider's feet 0.35 under it), as the seat entity's position: a player sits 0.6 below its vehicle's riding point
/// (Player's vehicle attachment), and an interaction of height 0 carries riders at its feet. A seat whose model
/// has no locator keeps the rider on top of the Pokémon. With an active orientation the locator turns with the drawn
/// model (PokemonRenderer.renderRiding): by `rot.0` about the middle of its height `rot.1`.
/// `posed` is the locator as the driver's client drew the animated model; used when near the rest one, or near the
/// Pokémon for a model whose rest locator wasn't read (it comes from a client).
fn seat_pos(props: &props::Props, scale: f64, index: usize, pos: V3, yaw: f32, top: f64, rot: Option<(math::Q, f64)>, posed: Option<V3>) -> V3 {
    let rest = props.locs.get(index).copied().flatten();
    let d2 = |p: &V3, r: V3| (0..3).map(|i| (p[i] - r[i]).powi(2)).sum::<f64>();
    let near = |p: &V3| rest.map_or(d2(p, [0.0; 3]) < 36.0, |r| d2(p, r) < 4.0);
    let Some(l) = posed.filter(near).or(rest) else { return [pos[0], top - 0.35 + 0.6, pos[2]] };
    let at = turned(l.map(|c| c * scale), yaw, rot);
    [pos[0] + at[0], pos[1] + at[1] - 0.35 + 0.6, pos[2] + at[2]]
}

/// A scaled locator turned by the body's yaw, or by the render orientation about half the height.
fn turned([x, y, z]: V3, yaw: f32, rot: Option<(math::Q, f64)>) -> V3 {
    match rot {
        Some((q, h)) => {
            let r = math::qrot(q, [-x, y - h, -z]);
            [r[0], r[1] + h, r[2]]
        }
        None => {
            let (sin, cos) = (yaw.to_radians().sin() as f64, yaw.to_radians().cos() as f64);
            [x * cos - z * sin, y, x * sin + z * cos]
        }
    }
}

/// The Pokémon `player` rides, driving or as a passenger (their vehicle is a seat entity).
pub fn ridden_by(player: u128) -> Option<u32> {
    RIDES.lock().unwrap().iter().find(|r| r.player == player || r.passengers.iter().any(|p| p.player == player)).map(|r| r.entity)
}

/// Whether someone rides `entity`.
pub fn ridden(entity: u32) -> bool {
    RIDES.lock().unwrap().iter().any(|r| r.entity == entity)
}

/// isRideableFor for a player who isn't the owner: the owner rides it already, and a seat is free.
fn free_seat(player: u128, entity: u32) -> Option<usize> {
    let rides = RIDES.lock().unwrap();
    if rides.iter().any(|r| r.player == player || r.passengers.iter().any(|p| p.player == player)) {
        return None;
    }
    let r = rides.iter().find(|r| r.entity == entity)?;
    (1..r.ctl.props.seats).find(|i| !r.passengers.iter().any(|p| p.index == *i))
}

/// tryRidingPokemon for a passenger: addPassenger into the first free seat.
fn board(host: &mut dyn ServerHost, player: u128, entity: u32) {
    let (Some(p), Some(e)) = (host.player(player), host.entity(entity)) else { return };
    if p.entity().vehicle(&*host).is_some() {
        return;
    }
    let Some(index) = free_seat(player, entity) else { return };
    let Some((props, scale)) = RIDES.lock().unwrap().iter().find(|r| r.entity == entity).map(|r| (r.ctl.props.clone(), r.scale)) else { return };
    let Some(seat) = seat_on(host, p, e, &props, scale, index) else { return };
    let owner = RIDES.lock().unwrap().iter_mut().find(|r| r.entity == entity).map(|r| {
        r.passengers.push(Passenger { player, seat, index });
        // Send a full pose even for a stationary mount the passenger only just started tracking.
        r.sent.clear();
        r.ctl.props.clone()
    });
    // the ride ended while the seat was made
    let Some(owner) = owner else { return leave(host, Passenger { player, seat, index }) };
    send(host, p, STATE, json!({"vehicle": entity, "passenger": true, "seat": index}));
    crate::advancements::fire(host, player, "cobblemon:ride_pokemon", |_| true);
    crate::advancements::fire(host, player, "cobblemon:riding_stat_boost", move |c| boost::criterion(c, &owner, false));
}

/// A seat entity for seat `index` of `e`, with `p` on it.
fn seat_on(host: &mut dyn ServerHost, p: PlayerRef, e: EntityRef, props: &props::Props, scale: f64, index: usize) -> Option<u32> {
    let pos = e.position(&*host)?;
    let yaw = e.rotation(&*host).map_or(0.0, |r| r[0]);
    let top = e.bounding_box(&*host).map_or(pos[1], |b| b[1][1]);
    // host.summon answers None from a server tick; the command, run silently as the Pokémon, doesn't, and the UUID
    // finds what it made
    let uuid = (0..4).fold(0u128, |a, _| a << 32 | party::rand(u32::MAX) as u128);
    let [a, b, c, d] = [96, 64, 32, 0].map(|s| (uuid >> s) as u32 as i32);
    let [x, y, z] = seat_pos(props, scale, index, pos, yaw, top, None, None);
    let nbt = format!("{{UUID:[I;{a},{b},{c},{d}],width:0f,height:0f,Tags:[\"{SEAT_TAG}\"]}}");
    e.run_command(host, &format!("summon minecraft:interaction {x:?} {y:?} {z:?} {nbt}"), mod_api::PermissionLevel::Gamemasters);
    let Some(seat_e) = host.entity_by_uuid(mod_api::EntityUuid(uuid)) else {
        eprintln!("[cobblemon] riding: seat entity not summoned");
        return None;
    };
    let seat = seat_e.id();
    *OURS.lock().unwrap() = true;
    let ok = p.entity().start_riding(host, seat_e, true);
    *OURS.lock().unwrap() = false;
    if !ok {
        seat_e.discard(host);
        return None;
    }
    // the rider remembers its seat: a world saved mid-ride keeps it (in the player file's RootVehicle or its chunk),
    // and logged_in drops it
    p.entity().add_tag(host, &format!("{SEAT_TAG}:{uuid:x}"));
    Some(seat)
}

/// A passenger gets off: off the seat, the seat gone, their client told.
fn leave(host: &mut dyn ServerHost, ps: Passenger) {
    if let Some(p) = host.player(ps.player) {
        if p.entity().vehicle(&*host).is_some_and(|v| v.id() == ps.seat) {
            *OURS.lock().unwrap() = true;
            p.entity().stop_riding(host);
            *OURS.lock().unwrap() = false;
        }
        send(host, p, STATE, json!({"vehicle": null}));
    }
    if let Some(s) = host.entity(ps.seat) {
        s.discard(host);
    }
    drop_seats(host, ps.player);
}

/// Forgets the seats a player is tagged with (see seat_on); the next ticks discard any still in the world.
fn drop_seats(host: &mut dyn ServerHost, player: u128) {
    // a seat discarded at logout can still be saved (with the player or its chunk)
    if *LEAVING.lock().unwrap() == Some(player) {
        return;
    }
    let Some(p) = host.player(player) else { return };
    let prefix = format!("{SEAT_TAG}:");
    for t in p.entity().tags(&*host).unwrap_or_default().into_iter().filter(|t| t.starts_with(&prefix)) {
        if let Ok(u) = u128::from_str_radix(&t[prefix.len()..], 16) {
            JOBS.lock().unwrap().push(Job::Stale(u, 200));
        }
        p.entity().remove_tag(host, &t);
    }
}

/// At login: a seat saved with a ride that ended at logout goes.
pub fn logged_in(host: &mut dyn ServerHost, player: u128) {
    drop_seats(host, player);
}

/// Hooks::entity_interact: a boosted aprijuice ([boost]), or showInteractionWheel's ride for someone else's Pokémon:
/// crouch-clicking it takes a free seat while its owner rides it.
pub fn entity_interact(mut side: HostSide, ev: &mut EntityInteractEvent<'_>) -> Option<InteractionResult> {
    if let Some(r) = boost::entity_interact(side.reborrow(), ev) {
        return Some(r);
    }
    let HostSide::Server(host) = side else { return None };
    if ev.hand != Hand::Main || !ev.kind.starts_with("cobblemon:") {
        return None;
    }
    let player = host.players().acting_player()?;
    if player.is_secondary_use_active(&*host) != Some(true) {
        return None;
    }
    let entity = u32::try_from(ev.entity).ok()?;
    let (owner, _) = sendout::owner_by_entity(entity)?;
    if owner == player.uuid() || free_seat(player.uuid(), entity).is_none() {
        return None;
    }
    JOBS.lock().unwrap().push(Job::Board(player.uuid(), entity));
    Some(InteractionResult::Success)
}

/// Ends a ride: the stamina kept, the Pokémon's own AI and gravity back, the passengers off (the driver's
/// DismountPokemonPacket takes everyone off), the driver and every renderer told.
fn end(host: &mut dyn ServerHost, mut r: Ride) {
    for ps in std::mem::take(&mut r.passengers) {
        leave(host, ps);
    }
    let in_air = r.ctl.ctx.as_ref().is_some_and(|c| c.style == props::Style::Air);
    let stamina = r.ctl.dismount();
    crate::party::set_ride_stamina(host, r.player, &r.uuid, stamina);
    if let Some(s) = host.entity(r.seat) {
        *OURS.lock().unwrap() = true;
        s.eject_passengers(host);
        *OURS.lock().unwrap() = false;
        s.discard(host);
    }
    drop_seats(host, r.player);
    if let Some(e) = host.entity(r.entity) {
        // DismountPokemonPacket: an air ride is left flying (the brain lands it when it has nowhere to fly)
        e.set_no_gravity(host, in_air);
        if in_air {
            crate::ai::set_flying(r.entity);
        }
        if let Some(m) = host.mob(e) {
            let _ = m.set_ai_paused(host, false);
            m.living().set_attribute_base(host, "minecraft:step_height", STEP);
        }
        crate::render::riding_eye_pose(r.entity, None);
        broadcast_pose(host, e, None);
    }
    if let Some(p) = host.player(r.player) {
        send(host, p, STATE, json!({"vehicle": null}));
    }
}

fn send(host: &mut dyn ServerHost, p: PlayerRef, channel: &str, v: serde_json::Value) {
    let _ = p.send_payload(host, &PayloadId(channel.into()), PayloadBytes(v.to_string().into_bytes()));
}

fn broadcast_pose(host: &mut dyn ServerHost, e: EntityRef, pose: Option<serde_json::Value>) {
    let msg = pose.unwrap_or_else(|| json!({"entity": e.id(), "pose": null}));
    let players = e.level(&*host).and_then(|l| l.online_players(&*host)).unwrap_or_default();
    for p in players {
        send(host, p, POSE, msg.clone());
    }
}

/// DismountPokemonPacketHandler with PartySendBinding.canAttemptDismount: the send key with the ridden Pokémon
/// selected; not in flight on a ride that can land (Cobblemon's enableInFlightDismounting is off by default).
fn dismount(host: &mut dyn ServerHost, player: u128, slot: usize) {
    // a passenger gets off on its own (canAttemptDismount is true for anyone but the driver)
    let ps = {
        let mut rides = RIDES.lock().unwrap();
        rides.iter_mut().find_map(|r| r.passengers.iter().position(|p| p.player == player).map(|i| r.passengers.remove(i)))
    };
    if let Some(ps) = ps {
        return leave(host, ps);
    }
    let r = {
        let mut rides = RIDES.lock().unwrap();
        let Some(i) = rides.iter().position(|r| r.player == player && r.slot == slot) else { return };
        let air = rides[i].ctl.ctx.as_ref().is_some_and(|c| c.style == props::Style::Air);
        if air && rides[i].ctl.props.styles.contains_key(&props::Style::Land) {
            return;
        }
        rides.remove(i)
    };
    end(host, r);
}

/// Every server tick: queued jobs, then each ride's controller.
pub fn tick(host: &mut dyn ServerHost) {
    // taken first: a `for` keeps its expression's temporaries (the lock) for the whole loop, and jobs push jobs
    let jobs = std::mem::take(&mut *JOBS.lock().unwrap());
    for job in jobs {
        match job {
            Job::Mount(p, e) => mount(host, p, e),
            Job::Board(p, e) => board(host, p, e),
            Job::Discard(seat) => {
                let gone = host.entity(seat).is_some_and(|s| s.passengers(&*host).is_none_or(|p| p.is_empty()));
                if let Some(s) = host.entity(seat).filter(|_| gone) {
                    s.discard(host);
                }
            }
            Job::Stale(u, left) => match host.entity_by_uuid(mod_api::EntityUuid(u)) {
                Some(s) => {
                    *OURS.lock().unwrap() = true;
                    s.eject_passengers(host);
                    *OURS.lock().unwrap() = false;
                    s.discard(host);
                }
                None if left > 0 => JOBS.lock().unwrap().push(Job::Stale(u, left - 1)),
                None => {}
            },
            Job::Dismount(p, s) => dismount(host, p, s),
            Job::Debug(p, v) => debug::handle(host, p, &v),
            Job::Input(p, i) => {
                if let Some(r) = RIDES.lock().unwrap().iter_mut().find(|r| r.player == p) {
                    // a double jump counts once even if two packets land in one tick
                    let dj = r.input.double_jump && !i.double_jump;
                    r.input = Input { double_jump: i.double_jump || dj, ..i };
                }
            }
        }
    }
    let (mut keep, mut ended) = (vec![], vec![]);
    for mut r in std::mem::take(&mut *RIDES.lock().unwrap()) {
        if ride_tick(host, &mut r) { keep.push(r) } else { ended.push(r) }
    }
    RIDES.lock().unwrap().extend(keep);
    for r in ended {
        end(host, r);
    }
}

/// One ride's tick; false when it ends.
fn ride_tick(host: &mut dyn ServerHost, r: &mut Ride) -> bool {
    let (Some(p), Some(e)) = (host.player(r.player), host.entity(r.entity)) else { return false };
    let riding = p.entity().vehicle(&*host).is_some_and(|v| v.id() == r.seat);
    if !riding || sendout::owner_of(r.player, r.entity).is_none() || crate::battle::wild::in_battle(r.player) {
        return false;
    }
    let Some(level) = e.level(&*host) else { return false };
    let Some(s) = sense(&*host, e, Some((r.last_pos, r.last_delta))) else { return false };
    let out = {
        let world = LevelWorld { host: &*host, level };
        r.ctl.tick(&s, &r.input, &world)
    };
    r.input.double_jump = false;
    r.last_pos = s.pos;
    if let Some(dmg) = out.hurt {
        e.hurt(host, "minecraft:fly_into_wall", dmg, None, None);
        return false;
    }
    if out.eject {
        return false;
    }
    let mut v = out.delta;
    // PokemonEntity.handleRelativeFrictionAndCalculateMovement nudges a grounded ride 0.0001 down so it stays on the
    // ground; aiStep would drop that, so the nudge is the smallest that survives
    if s.on_ground && v[1] == 0.0 {
        v[1] = -MIN_AXIS;
    }
    r.last_delta = v;
    e.set_velocity(host, v);
    e.set_rotation(host, out.yaw, out.pitch);
    e.set_head_yaw(host, out.yaw);
    if let Some(l) = host.mob(e).map(|m| m.living()) {
        l.set_attribute_base(host, "minecraft:step_height", out.step.map_or(STEP, |s| s as f64));
    }
    if out.reset_fall {
        e.set_fall_distance(host, 1.0);
    }
    // the pose, style and riding state every renderer reads (q.riding_style, q.in_air, isRideStyle...)
    let style = r.ctl.ctx.as_ref().map(|c| c.style.name());
    let q: serde_json::Map<String, serde_json::Value> =
        out.q.iter().map(|(k, v)| (k.to_string(), json!((v * 100.0).round() / 100.0))).collect();
    // OrientationController.tick: the render orientation springs toward the orientation, snapping to it at first
    let h = e.bounding_box(&*host).map_or(0.0, |b| (b[1][1] - b[0][1]) / 2.0);
    let rot = match r.ctl.o.m.filter(|_| r.ctl.o.active) {
        Some(m) => {
            let goal = math::quat(&m);
            let sp = r.spring.get_or_insert(math::QSpring { q: goal, vel: [0.0; 3] });
            math::spring(sp, goal, 0.15, 0.05);
            Some((goal, sp.q))
        }
        None => {
            r.spring = None;
            None
        }
    };
    let round = |q: math::Q| q.map(|c| (c * 1e4).round() / 1e4);
    // the orientation, for the drawn model and the riders' cameras
    crate::render::riding_eye_pose(r.entity, out.pose.map(|p| p.name()));
    let key = r.ctl.ctx.as_ref().map(|c| c.settings.key.name());
    let msg = json!({"entity": r.entity, "key": key, "pose": out.pose.map(|p| p.name()), "style": style, "q": q, "h": h,
        "o": rot.map(|(o, _)| round(o)), "r": rot.map(|(_, s)| round(s))});
    let text = msg.to_string();
    if text != r.sent {
        r.sent = text;
        broadcast_pose(host, e, Some(msg));
    }
    move_seats(host, r, e, out.yaw, out.delta, rot.map(|(_, s)| (s, h)));
    let look = out.look.map(|(y, p)| [y, p]);
    let off = r.ctl.look_off;
    send(host, p, STATE, json!({"vehicle": r.entity, "slot": r.slot, "stamina": out.stamina, "look": look, "key": key, "off": off, "fov": out.fov, "yaw": out.yaw}));
    true
}

/// Each seat follows its locator; a passenger who is no longer on their seat (any way off) leaves.
fn move_seats(host: &mut dyn ServerHost, r: &mut Ride, e: EntityRef, yaw: f32, delta: V3, rot: Option<(math::Q, f64)>) {
    let Some(pos) = e.position(&*host) else { return };
    // where the Pokémon will be once it moves this tick
    let pos = [pos[0] + delta[0], pos[1] + delta[1], pos[2] + delta[2]];
    let top = e.bounding_box(&*host).map_or(pos[1], |b| b[1][1] + delta[1]);
    if let Some(s) = host.entity(r.seat) {
        s.teleport_to(host, seat_pos(&r.ctl.props, r.scale, 0, pos, yaw, top, rot, r.input.seats.first().copied().flatten()), Some([yaw, 0.0]));
    }
    let mut gone = vec![];
    for (i, ps) in r.passengers.iter().enumerate() {
        let seated = host.player(ps.player).is_some_and(|p| p.entity().vehicle(&*host).is_some_and(|v| v.id() == ps.seat));
        if !seated {
            gone.push(i);
            continue;
        }
        let at = seat_pos(&r.ctl.props, r.scale, ps.index, pos, yaw, top, rot, r.input.seats.get(ps.index).copied().flatten());
        if let Some(s) = host.entity(ps.seat) {
            s.teleport_to(host, at, Some([yaw, 0.0]));
        }
    }
    for i in gone.into_iter().rev() {
        let ps = r.passengers.remove(i);
        leave(host, ps);
    }
}

/// Hooks::entity_mount: Cobblemon rides never dismount on shift (dismountOnShift is false for every behaviour);
/// the client already holds shift back, this catches what gets through.
pub fn entity_mount(host: &mut dyn ServerHost, ev: &mut EntityMountEvent<'_>) -> Flow {
    if ev.mounting || *OURS.lock().unwrap() {
        return Flow::Continue;
    }
    let ours = RIDES.lock().unwrap().iter().any(|r| r.seat == ev.vehicle || r.passengers.iter().any(|p| p.seat == ev.vehicle));
    if !ours {
        // a seat left over from before a restart goes once its rider gets off
        let tagged = host.entity(ev.vehicle).and_then(|v| v.tags(&*host)).is_some_and(|t| t.iter().any(|t| t == SEAT_TAG));
        if tagged {
            JOBS.lock().unwrap().push(Job::Discard(ev.vehicle));
        }
        return Flow::Continue;
    }
    let shift = host.entity(ev.entity).and_then(|e| e.is_shift_key_down(&*host)) == Some(true);
    if shift {
        return Flow::Cancel;
    }
    Flow::Continue
}

/// At logout (before the party is recalled): the ride ends and its stamina is kept; a passenger gets off (their
/// seat isn't saved with them).
pub fn logged_out(host: &mut dyn ServerHost, player: u128) {
    *LEAVING.lock().unwrap() = Some(player);
    let ps = {
        let mut rides = RIDES.lock().unwrap();
        rides.iter_mut().find_map(|r| r.passengers.iter().position(|p| p.player == player).map(|i| r.passengers.remove(i)))
    };
    if let Some(ps) = ps {
        leave(host, ps);
    }
    let gone: Vec<Ride> = {
        let mut rides = RIDES.lock().unwrap();
        let (gone, keep) = std::mem::take(&mut *rides).into_iter().partition(|r| r.player == player);
        *rides = keep;
        gone
    };
    for r in gone {
        end(host, r);
    }
    *LEAVING.lock().unwrap() = None;
}

#[cfg(test)]
mod tests {
    #[test]
    fn seat_turns_with_the_orientation() {
        // an orientation that only faces the yaw (rotationYXZ(pi - yaw, 0, 0)) puts the seat where the yaw does
        let l = [0.3, 1.2, -0.8];
        for yaw in [0.0f32, 37.0, 90.0, -140.0] {
            let q = super::math::qyxz((180.0 - yaw).to_radians(), 0.0, 0.0);
            let (a, b) = (super::turned(l, yaw, None), super::turned(l, yaw, Some((q, 0.9))));
            assert!((0..3).all(|i| (a[i] - b[i]).abs() < 1e-5), "{yaw}: {a:?} {b:?}");
        }
        // upside down (rolled half a turn) the seat is mirrored through the middle of the height
        let q = super::math::qyxz(std::f32::consts::PI, 0.0, std::f32::consts::PI);
        let b = super::turned(l, 0.0, Some((q, 0.9)));
        assert!((b[1] - (1.8 - 1.2)).abs() < 1e-5, "{b:?}");
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("riding::RIDES", RIDES.lock().map_or(0, |g| g.len())));
    out.push(("riding::JOBS", JOBS.lock().map_or(0, |g| g.len())));
}
