//! The riding behaviours species use, ported from api/riding/behaviour/types: land/horse, air/bird, air/hover,
//! air/jet, air/rocket, liquid/dolphin, liquid/submarine, liquid/boat. Each RidingBehaviour method is a function
//! here that matches on the settings' key; the per-behaviour states are one flat [State].
//!
//! Cobblemon runs these on the driver's client (it moves the vehicle there); this port runs them on the server
//! with the driver's input sent up every tick, so the client-only `if (vehicle.level().isClientSide)` guards are
//! taken as true and Side.CLIENT states are written.
use super::math::*;
use super::props::{Key, Settings};

/// What a behaviour reads of the world around the ride.
pub trait World {
    /// `!blockState.isAir`.
    fn solid(&self, p: [i32; 3]) -> bool;
    /// `!fluidState.isEmpty`.
    fn fluid(&self, p: [i32; 3]) -> bool;
    /// `isFaceSturdy(level, pos, UP)`.
    fn sturdy_up(&self, p: [i32; 3]) -> bool;
    /// A collider clip from `from` to `to`, fluids ignored, missed everything.
    fn clip_miss(&self, from: V3, to: V3) -> bool;
}

/// The ridden PokemonEntity as the behaviours see it.
pub struct Veh<'a> {
    /// Its OrientationController; `o.yaw`/`o.pitch` are the entity's yRot/xRot.
    pub o: Orient,
    /// deltaMovement.
    pub delta: V3,
    pub pos: V3,
    /// Bounding box min and max corners.
    pub bb: [V3; 2],
    pub height: f64,
    pub eye_y: f64,
    /// PokemonEntity.onGround (false for pure fliers).
    pub on_ground: bool,
    pub in_water: bool,
    pub in_lava: bool,
    /// isUnderWater: eyes in water.
    pub under_water: bool,
    pub eye_in_lava: bool,
    pub h_col: bool,
    pub v_col: bool,
    /// HorseBehaviour.getWalkSpeed: walkSpeed * MOVEMENT_SPEED (0.7, LivingEntity's default) * 1.2 * 0.35.
    pub walk_speed: f64,
    pub world: &'a dyn World,
    /// Set when a behaviour calls resetFallDistance.
    pub reset_fall: bool,
}

impl Veh<'_> {
    pub fn in_liquid(&self) -> bool {
        self.in_water || self.in_lava
    }
    pub fn eye_in_liquid(&self) -> bool {
        self.under_water || self.eye_in_lava
    }
    fn block_pos(&self) -> [i32; 3] {
        self.pos.map(|c| c.floor() as i32)
    }
    /// blockState below is not air and holds no fluid.
    fn ground_at(&self, p: [i32; 3]) -> bool {
        self.world.solid(p) && !self.world.fluid(p)
    }
    /// Shapes.create(boundingBox).blockPositionsAsListRounded().
    fn box_blocks(&self) -> Vec<[i32; 3]> {
        let [lo, hi] = self.bb;
        let mut r = vec![];
        for x in lo[0].floor() as i32..hi[0].ceil() as i32 {
            for y in lo[1].floor() as i32..hi[1].ceil() as i32 {
                for z in lo[2].floor() as i32..hi[2].ceil() as i32 {
                    r.push([x, y, z]);
                }
            }
        }
        r
    }
}

/// The controlling player as the behaviours see it.
#[derive(Clone, Debug, Default)]
pub struct Driver {
    /// zza / xxa: forward and strafe impulse (left positive), as LivingEntity scales them (* 0.98).
    pub zza: f32,
    pub xxa: f32,
    pub jumping: bool,
    pub shift: bool,
    /// options.keyUp / keySprint held.
    pub forward_key: bool,
    pub sprint_key: bool,
    /// isSprinting.
    pub sprinting: bool,
    /// yRot / xRot of the driver's view; behaviours may turn it (`look_set`).
    pub yaw: f32,
    pub pitch: f32,
    pub look_set: bool,
    pub eye_in_water: bool,
    /// shortcut: a passenger's own deltaMovement is read as the vehicle's (they move together); keep a separate one
    /// if a behaviour needs the difference.
    pub delta: V3,
}

/// RidingBehaviourState plus every behaviour's own fields (HorseState, BirdState, ...), flattened.
#[derive(Clone, Debug)]
pub struct State {
    pub ride_velocity: V3,
    pub stamina: f32,
    // horse
    pub sprinting: bool,
    pub walking: bool,
    pub sprint_toggleable: bool,
    pub in_air: bool,
    pub jump_ticks: i32,
    pub sprint_tick_timer: i32,
    pub forward_held_last_tick: bool,
    // bird
    pub gliding: bool,
    pub curr_roll_correction: f64,
    pub curr_pitch_correction: f64,
    pub no_input_time_roll: f64,
    pub no_input_time_pitch: f64,
    pub curr_upside_down: f64,
    // jet, rocket, dolphin
    pub curr_mouse_x: f64,
    pub curr_mouse_y: f64,
    pub boosting: bool,
    pub boost_toggleable: bool,
    pub can_speed_burst: bool,
    pub no_stam_ticks: i32,
    // hover, dolphin, submarine
    pub speed: f64,
    pub too_high: bool,
    // rocket
    pub prev_cam_yrot: f32,
    pub ticks_no_input: i32,
    pub turn_momentum: f32,
    // dolphin, submarine
    pub last_velocity: V3,
    pub no_input_time: f64,
    pub has_breached: bool,
    pub clear_smoothers: bool,
    pub on_surface: bool,
    // boat
    pub delta_rotation: f64,
    pub jump_buffer: i32,
    pub stamina_buffer: i32,
    pub vehicle_sprinting: bool,
}

impl Default for State {
    fn default() -> Self {
        State {
            ride_velocity: [0.0; 3], stamina: 1.0,
            sprinting: false, walking: false, sprint_toggleable: false, in_air: false, jump_ticks: 0, sprint_tick_timer: 0,
            forward_held_last_tick: false,
            gliding: false, curr_roll_correction: 0.0, curr_pitch_correction: 0.0, no_input_time_roll: 0.0,
            no_input_time_pitch: 0.0, curr_upside_down: 0.0,
            curr_mouse_x: 0.0, curr_mouse_y: 0.0, boosting: false, boost_toggleable: false, can_speed_burst: false, no_stam_ticks: 0,
            speed: 0.0, too_high: false,
            prev_cam_yrot: 0.0, ticks_no_input: 0, turn_momentum: 0.0,
            last_velocity: [0.0; 3], no_input_time: 0.0, has_breached: false, clear_smoothers: false, on_surface: false,
            delta_rotation: 0.0, jump_buffer: -1, stamina_buffer: 0, vehicle_sprinting: false,
        }
    }
}

/// The PoseTypes ride poses pick from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pose {
    Stand,
    Walk,
    Hover,
    Fly,
    Float,
    Swim,
}

impl Pose {
    pub fn name(self) -> &'static str {
        match self {
            Pose::Stand => "STAND",
            Pose::Walk => "WALK",
            Pose::Hover => "HOVER",
            Pose::Fly => "FLY",
            Pose::Float => "FLOAT",
            Pose::Swim => "SWIM",
        }
    }
}

/// `coerceIn` that never panics (f64::clamp asserts min <= max, NaN included).
fn co(x: f64, lo: f64, hi: f64) -> f64 {
    x.max(lo).min(hi)
}
fn cof(x: f32, lo: f32, hi: f32) -> f32 {
    x.max(lo).min(hi)
}
fn rad(d: f32) -> f64 {
    (d as f64).to_radians()
}
/// The driver's own OrientationController is never active, so its pitch and roll read 0.
const DRIVER_PITCH: f32 = 0.0;
const DRIVER_ROLL: f32 = 0.0;

// ---- dispatch ---------------------------------------------------------------------------------------------------

pub fn is_active(s: &Settings, st: &State, v: &Veh) -> bool {
    match s.key {
        Key::Horse => v.box_blocks().iter().any(|p| {
            if v.in_water || v.under_water {
                return false;
            }
            if p[1] as f64 == v.pos[1] {
                return v.ground_at([p[0], p[1] - 1, p[2]]);
            }
            true
        }),
        Key::Jet => v.box_blocks().iter().any(|p| {
            if v.in_water || v.under_water {
                return false;
            }
            if p[1] as f64 == v.pos[1] {
                return !v.ground_at([p[0], p[1] - 1, p[2]]);
            }
            true
        }),
        Key::Bird | Key::Hover => !v.under_water,
        Key::Rocket => !((v.in_water || v.under_water) || v.on_ground),
        Key::Dolphin => {
            if v.in_water || v.under_water {
                return true;
            }
            let b = v.block_pos();
            !v.ground_at([b[0], b[1] - 1, b[2]])
        }
        Key::Submarine => v.in_water || !v.on_ground,
        Key::Boat => {
            if st.jump_buffer != -1 {
                return true;
            }
            v.box_blocks().iter().any(|p| v.in_water || v.under_water || v.world.fluid(*p))
        }
    }
}

/// RidingBehaviour.asMoLangValue: the riding state's MoLang functions (q.get_riding_state('<name>'), and in_air,
/// sprinting, gliding, drifting, powered_drifting behind q.in_air, q.is_sprinting...). `jumping`: the driver's.
/// ride_velocity (a vector struct) is left out: no 1.8.4 animation reads it.
pub fn molang(s: &Settings, st: &State, v: &Veh, jumping: bool) -> Vec<(&'static str, f64)> {
    let b = |x: bool| x as u8 as f64;
    let mut q = vec![("stamina", st.stamina as f64)];
    match s.key {
        Key::Horse => {
            let rv = st.ride_velocity;
            let in_air = st.in_air || (rv[1] >= 0.0 && jumping && s.b("canJump")) || rv[1] > 0.0;
            q.extend([("sprinting", b(st.sprinting)), ("walking", b(st.walking)), ("in_air", b(in_air))]);
        }
        // lastGlide is never set from its -100 in 1.8.4
        Key::Bird => q.extend([("gliding", b(st.gliding)), ("last_glide", -100.0)]),
        Key::Jet | Key::Rocket => q.extend([("boosting", b(st.boosting)), ("can_speed_burst", b(st.can_speed_burst))]),
        // HoverState.isBoosting and boostTicks are never raised in 1.8.4
        Key::Hover => q.extend([("boosting", 0.0), ("boost_ticks", 0.0), ("too_high", b(st.too_high))]),
        Key::Dolphin => q.extend([("boosting", b(st.boosting)), ("has_breached", b(st.has_breached))]),
        Key::Submarine => q.push(("on_surface", b(st.on_surface))),
        Key::Boat => {
            let wet = v.box_blocks().iter().any(|p| v.in_water || v.under_water || v.world.fluid(*p));
            q.extend([("sprinting", b(st.vehicle_sprinting)), ("in_air", b(!wet))]);
        }
    }
    q
}

pub fn pose(s: &Settings, st: &State, _v: &Veh) -> Pose {
    let rv = st.ride_velocity;
    match s.key {
        Key::Horse => if st.walking { Pose::Walk } else { Pose::Stand },
        Key::Bird | Key::Jet => if rv[2] > 0.1 { Pose::Fly } else { Pose::Hover },
        Key::Hover => if len(rv).abs() > 0.01 { Pose::Walk } else { Pose::Stand },
        Key::Rocket => if st.boosting { Pose::Fly } else { Pose::Hover },
        Key::Dolphin => if len(rv).abs() > 0.05 { Pose::Swim } else { Pose::Float },
        Key::Submarine => {
            if rv[2] > 0.05 && !st.on_surface {
                Pose::Swim
            } else if rv[2] <= 0.05 && st.on_surface {
                Pose::Stand
            } else if rv[2] > 0.05 && st.on_surface {
                Pose::Swim
            } else {
                Pose::Float
            }
        }
        Key::Boat => if hdist(rv).abs() > 0.2 { Pose::Walk } else { Pose::Stand },
    }
}

/// getRiddenSpeed. The rocket handles its boost and stamina here, as Cobblemon's does.
pub fn speed(s: &Settings, st: &mut State, v: &mut Veh, d: &mut Driver) -> f32 {
    match s.key {
        Key::Hover | Key::Dolphin | Key::Submarine => st.speed as f32,
        Key::Rocket => {
            rocket_boosting(st, d);
            rocket_stamina(s, st, d);
            len(st.ride_velocity) as f32
        }
        _ => {
            let _ = v;
            len(st.ride_velocity) as f32
        }
    }
}

pub fn tick(s: &Settings, st: &mut State, v: &mut Veh, d: &mut Driver) {
    match s.key {
        Key::Horse => {
            horse_sprinting(st, d);
            horse_in_air(st, v);
            horse_stamina(s, st);
            st.walking = hdist(st.ride_velocity) > 0.01 || d.zza != 0.0;
        }
        Key::Bird => {
            bird_stamina(s, st, v, d);
            bird_upside_down(st, v);
        }
        Key::Jet => {
            jet_boosting(st, d);
            jet_stamina(s, st);
        }
        Key::Hover => {
            hover_stamina(s, st);
            hover_too_high(s, st, v);
        }
        Key::Rocket => {}
        Key::Dolphin => {
            dolphin_boosting(st, v, d);
            dolphin_stamina(s, st);
        }
        Key::Submarine => {
            submarine_stamina(s, st, d);
            submarine_surface(s, st, v);
        }
        Key::Boat => boat_tick(s, st, v, d),
    }
}

/// rotation(): the (xRot, yRot) the vehicle takes when its orientation controller is off.
pub fn rotation(s: &Settings, st: &mut State, v: &mut Veh, d: &mut Driver) -> (f32, f32) {
    match s.key {
        Key::Horse => (v.o.pitch, v.o.yaw + horse_rot_amount(s, v, d)),
        Key::Bird => (0.0, 0.0),
        Key::Jet | Key::Dolphin | Key::Submarine => (d.pitch * 0.5, d.yaw),
        Key::Hover => {
            let turn = hover_rot_amount(s, v, d);
            st.ride_velocity = yrot(st.ride_velocity, (turn as f64).to_radians() as f32);
            (d.pitch, v.o.yaw + turn)
        }
        Key::Rocket => rocket_rotation(s, st, v, d),
        Key::Boat => {
            st.delta_rotation *= 0.8;
            (v.o.pitch, v.o.yaw + st.delta_rotation as f32)
        }
    }
}

/// velocity(): ride-space, turned by the entity's yRot in travel.
pub fn velocity(s: &Settings, st: &mut State, v: &mut Veh, d: &mut Driver) -> V3 {
    match s.key {
        Key::Horse => {
            st.ride_velocity = horse_vel(s, st, v, d);
            st.ride_velocity
        }
        Key::Bird => bird_velocity(s, st, v, d),
        Key::Jet => jet_velocity(s, st, v, d),
        Key::Hover => {
            let r = hover_vel(s, st, v, d);
            st.ride_velocity = r;
            r
        }
        Key::Rocket => {
            let r = rocket_vel(s, st, v, d);
            st.ride_velocity = r;
            r
        }
        Key::Dolphin => dolphin_velocity(s, st, v, d),
        Key::Submarine => submarine_velocity(s, st, v, d),
        Key::Boat => boat_velocity(s, st, v, d),
    }
}

pub fn inertia(s: &Settings, _st: &State, v: &Veh) -> f64 {
    match s.key {
        Key::Bird | Key::Boat => 0.5,
        Key::Dolphin => if !v.in_water && !v.under_water { 1.0 } else { 0.1 },
        Key::Submarine => if !v.under_water { 1.0 } else { 0.1 },
        _ => 1.0,
    }
}

/// shouldRoll: the orientation controller drives the vehicle.
pub fn should_roll(key: Key) -> bool {
    matches!(key, Key::Bird | Key::Jet | Key::Dolphin | Key::Submarine)
}

pub fn use_ang_vel_smoothing(key: Key) -> bool {
    key == Key::Jet
}

/// rideFovMultiplier: the driver's field of view scale (AbstractClientPlayerMixin uses it in place of vanilla's).
pub fn fov(s: &Settings, st: &State) -> f32 {
    let speed = len(st.ride_velocity);
    match s.key {
        Key::Horse => if st.sprinting { 1.15 } else { 1.0 },
        Key::Bird => {
            let over = (speed - s.f("speedExpr") / 20.0).max(0.0);
            1.0 + scale_to_range(over, 0.0, 0.3).powi(2) as f32 * 0.2
        }
        Key::Jet if st.no_stam_ticks != 0 => {
            let penalty = s.f("maxDownwardForceSeconds") as f32 * 20.0;
            1.0 - 0.2 * (st.no_stam_ticks as f32 / penalty).clamp(0.0, 1.0)
        }
        Key::Jet | Key::Dolphin => if st.boosting { 1.2 } else { 1.0 },
        Key::Rocket if st.boosting => {
            let top = s.f("speedExpr");
            1.0 + scale_to_range(speed, top, top * s.f("boostSpeedMod")).powi(2) as f32 * 0.2
        }
        Key::Boat if st.vehicle_sprinting => s.f("sprintFovModifier") as f32,
        // Hover's isBoosting is never raised in 1.8.4
        Key::Hover | Key::Rocket | Key::Boat | Key::Submarine => 1.0,
    }
}

/// mouseModifiesDriverRotation: (x, y) of the mouse turn the driver's view instead of the vehicle.
pub fn mouse_modifies_driver(s: &Settings, st: &State) -> (bool, bool) {
    match s.key {
        Key::Submarine => (false, st.on_surface),
        _ => (false, false),
    }
}

pub fn max_up_step(s: &Settings, st: &State) -> Option<f32> {
    match s.key {
        Key::Horse => Some(if st.in_air { 0.0 } else { 1.2 }),
        Key::Boat => Some(0.0),
        _ => None,
    }
}

/// damageOnCollision before causeFallDamage: whether a horizontal impact hurts.
pub fn hurts_on_collision(s: &Settings, st: &State) -> bool {
    match s.key {
        Key::Bird => st.gliding,
        Key::Jet => true,
        Key::Rocket => st.boosting,
        _ => false,
    }
}

/// clampPassengerRotation, which the mouse handler calls for the driver every frame.
pub fn clamp_passenger_rotation(s: &Settings, st: &mut State, v: &Veh, d: &mut Driver) {
    match s.key {
        Key::Rocket => {
            let f = wrap(d.yaw - v.o.yaw);
            let g = cof(f, -90.0, 90.0);
            if st.prev_cam_yrot == d.yaw {
                st.ticks_no_input += 1;
            } else {
                st.ticks_no_input = 0;
            }
            d.yaw += g - f;
            d.look_set |= g != f;
            st.prev_cam_yrot = d.yaw;
        }
        Key::Boat => boat_clamp(v, d),
        _ => {}
    }
}

/// updatePassengerRotation, from positionRider.
pub fn update_passenger_rotation(s: &Settings, st: &mut State, v: &Veh, d: &mut Driver) {
    if s.key == Key::Boat {
        d.yaw += st.delta_rotation as f32 * 0.887;
        d.look_set = true;
        boat_clamp(v, d);
    }
}

/// angRollVel(deltaTime).
pub fn ang_roll_vel(s: &Settings, st: &mut State, v: &mut Veh, d: &Driver, dt: f64) -> V3 {
    match s.key {
        Key::Bird => bird_ang_roll(s, st, v, dt),
        Key::Jet => {
            let cdt = dt.min(0.2);
            let mut handling_yaw = s.f("handlingYawExpr") * cdt;
            handling_yaw *= if st.stamina > 0.0 { 1.0 } else { 0.5 };
            [d.xxa as f64 * handling_yaw * -1.0, 0.0, 0.0]
        }
        Key::Dolphin => dolphin_ang_roll(s, st, v, dt),
        _ => [0.0; 3],
    }
}

/// rotationOnMouseXY(mouseY, mouseX, ...): the (yaw, pitch, roll) the vehicle turns by.
#[allow(clippy::too_many_arguments)]
pub fn rotation_on_mouse(s: &Settings, st: &mut State, v: &mut Veh, mouse_y: f64, mouse_x: f64, sm_y: &mut Smooth, sm_x: &mut Smooth, dt: f64) -> V3 {
    match s.key {
        Key::Horse | Key::Rocket => {
            let x = sm_x.get(mouse_x * 0.1, dt * 4.0);
            let y = sm_y.get(mouse_y * 0.1, dt * 4.0);
            [0.0, y, x]
        }
        Key::Bird => bird_mouse(s, st, v, mouse_y, mouse_x, sm_y, sm_x, dt),
        Key::Jet => {
            let cdt = dt.min(0.2);
            st.curr_mouse_x = co(st.curr_mouse_x + 0.0015 * mouse_x, -1.0, 1.0);
            st.curr_mouse_y = co(st.curr_mouse_y + 0.0015 * mouse_y, -1.0, 1.0);
            let debuff = if st.stamina == 0.0 { 0.5 } else { 1.0 };
            let handling = s.f("handlingExpr") * debuff * cdt;
            let r = [0.0, handling * st.curr_mouse_y, handling * st.curr_mouse_x];
            if mouse_x.abs() == 0.0 {
                st.curr_mouse_x = lerp(st.curr_mouse_x, 0.0, 0.02);
            }
            if mouse_y == 0.0 {
                st.curr_mouse_y = lerp(st.curr_mouse_y, 0.0, 0.02);
            }
            r
        }
        Key::Hover => [0.0; 3],
        Key::Dolphin => dolphin_mouse(s, st, v, mouse_y, mouse_x, sm_y, sm_x, dt),
        Key::Submarine => submarine_mouse(s, st, v, mouse_y, mouse_x, sm_y, sm_x, dt),
        Key::Boat => [0.0, mouse_y, mouse_x],
    }
}

// ---- land/horse -------------------------------------------------------------------------------------------------

fn horse_in_air(st: &mut State, v: &Veh) {
    let b = v.block_pos();
    let below = [b[0], b[1] - 1, b[2]];
    let air_or_liquid = !v.world.solid(below) || v.world.fluid(below);
    let standing_on_solid = v.world.sturdy_up(below) && !air_or_liquid;
    st.in_air = !(v.delta[1] == 0.0 || standing_on_solid);
}

fn horse_sprinting(st: &mut State, d: &Driver) {
    let timer_len = 7;
    let mut double_tapped = false;
    if !st.forward_held_last_tick && d.forward_key && !st.sprinting && st.sprint_tick_timer == 0 {
        st.sprint_tick_timer = timer_len;
    } else if !st.forward_held_last_tick && d.forward_key && st.sprint_tick_timer != 0 {
        double_tapped = true;
    } else if !st.sprinting && st.sprint_tick_timer > 0 {
        st.sprint_tick_timer -= 1;
    } else {
        st.sprint_tick_timer = 0;
    }
    let trying = (d.sprint_key && d.forward_key) || double_tapped;
    if st.stamina <= 0.0 || !d.forward_key {
        st.sprinting = false;
        if st.stamina <= 0.0 {
            st.sprint_toggleable = false;
        }
    } else if !st.sprinting && !st.sprint_toggleable && st.stamina > 0.33 {
        st.sprint_toggleable = true;
    } else if trying && st.sprint_toggleable {
        st.sprinting = true;
    }
    st.forward_held_last_tick = d.forward_key;
}

fn horse_stamina(s: &Settings, st: &mut State) {
    if s.b("infiniteStamina") {
        return;
    }
    let rate = (1.0 / s.f("staminaExpr")) as f32 / 20.0;
    let stam = st.stamina;
    let new = if st.sprinting { (stam - rate).max(0.0) } else { (stam + rate * 8.0).min(1.0) };
    st.stamina = cof(new, 0.0, 1.0);
}

fn horse_rot_amount(s: &Settings, v: &Veh, d: &Driver) -> f32 {
    let top = s.f("speedExpr");
    let handling = s.f("handlingExpr");
    let max_yaw = s.f("lookYawLimit") as f32;
    let rot_diff = cof(wrap(d.yaw - v.o.yaw), -max_yaw, max_yaw);
    let norm_diff = rot_diff / max_yaw;
    let min_rot_mod = 0.4f32;
    let rot_diff_mod = ((norm_diff.abs().sqrt() * (1.0 - min_rot_mod)) + min_rot_mod) * sgnf(norm_diff);
    let walk = v.walk_speed;
    let w = walk.max(hdist(v.delta));
    let inv_rel = (scale_to_range(w, walk, top) - 1.0) * -1.0;
    let turn_rate = ((handling as f32 / 20.0) as f64 * (5.0 * inv_rel.abs().sqrt()).max(1.0)) as f32;
    cof(turn_rate * rot_diff_mod, -rot_diff.abs(), rot_diff.abs())
}

fn horse_vel(s: &Settings, st: &mut State, v: &Veh, d: &Driver) -> V3 {
    let can_sprint = s.b("canSprint");
    let can_jump = s.b("canJump");
    let jump_force = s.f("jumpExpr") * 0.75;
    let ride_top = s.f("speedExpr");
    let walk = v.walk_speed;
    let top = if can_sprint && st.sprinting { ride_top } else { walk };
    let accel_time = if st.sprinting { s.f("accelerationExpr") * 20.0 } else { 0.5 * 20.0 };
    let accel = top / accel_time;
    let mut active = false;
    let mut nv = st.ride_velocity;
    if v.h_col {
        let mut h = [nv[0], 0.0, nv[2]];
        h = scale(norm(h), len(h).min(0.3));
        nv = [h[0], nv[1], h[2]];
    }
    if d.zza != 0.0 {
        let limit = s.f("lookYawLimit") as f32;
        let perc = (wrap(d.yaw - v.o.yaw) / limit).abs() * 100.0;
        let thresh = 0.0f32;
        let sv = ((perc - thresh) / (100.0 - thresh)).min(1.0);
        let eff_top = if perc > thresh { top / (2.0 * sv).max(1.0) as f64 } else { top };
        let turning_slow = sv as f64 * 0.1;
        let fwd = if d.zza > 0.0 && nv[2] > eff_top {
            0.0
        } else if d.zza < 0.0 && nv[2] < -eff_top / 3.0 {
            0.0
        } else {
            sgnf(d.zza) as f64
        };
        if nv[2] > eff_top {
            nv[2] -= (turning_slow * sgn(nv[2])).min(nv[2]);
        }
        nv[2] += accel * fwd;
        active = true;
    }
    if !v.on_ground && st.jump_ticks <= 0 {
        let gravity = (9.8 / 20.0) * 0.2 * 0.6;
        nv[1] = (nv[1] - gravity).max(-2.0);
    } else if v.on_ground {
        nv[1] = 0.0;
    }
    if (hdist(nv) > 0.0 && v.on_ground && !active) || hdist(nv) > top {
        nv[2] -= (0.03 * sgn(nv[2])).min(nv[2]);
    }
    if st.jump_ticks > 0 || (st.jump_ticks >= 0 && d.jumping && v.on_ground && can_jump && d.delta[1] <= 0.1) {
        let jump_input_ticks = 6;
        if d.jumping && st.jump_ticks >= 0 && st.jump_ticks < jump_input_ticks {
            nv[1] += (jump_force * 1.5) / jump_input_ticks as f64;
            st.jump_ticks += 1;
        } else {
            st.jump_ticks = -3;
        }
    } else if v.on_ground && st.jump_ticks < 0 {
        st.jump_ticks += 1;
    }
    [0.0, nv[1], nv[2]]
}

// ---- air/bird ---------------------------------------------------------------------------------------------------

const FLY_GLIDE_ENTRY: f64 = 0.19;
const FLY_GLIDE_EXIT: f64 = 0.13;

fn bird_upside_down(st: &mut State, v: &Veh) {
    let roll = rad(v.o.roll());
    if roll.cos() < 0.0 {
        st.curr_upside_down = (st.curr_upside_down + 1.0 / 40.0 * roll.cos().abs()).min(1.0);
    } else if st.stamina == 0.0 {
        st.curr_upside_down = (st.curr_upside_down + 1.0 / 40.0).min(1.0);
    } else {
        st.curr_upside_down = 0.0;
    }
}

fn bird_stamina(s: &Settings, st: &mut State, v: &Veh, d: &Driver) {
    let stam = st.stamina;
    if s.b("infiniteStamina") {
        return;
    }
    let total = s.f("staminaExpr") * 20.0;
    let horz_mod = s.f("stamDrainHorzMod");
    let glide_mod = s.f("stamDrainPercRateGlide") as f32;
    let dive_rate = co(s.f("stamDrainPerRateDive"), 0.0, 1.0);
    let hd = hdist(v.delta);
    let drain_horz = if hd < 1e-6 { horz_mod } else { (1.0 + (horz_mod - 1.0) * (v.delta[1] / hd).atan()).max(1.0) };
    let dive = cof(DRIVER_PITCH.to_radians().sin(), 0.0, 1.0) as f64;
    let dive_mod = ((1.0 - dive) * (1.0 - dive_rate) + dive_rate) as f32;
    let rate = (1.0 / total) as f32 * drain_horz as f32;
    st.stamina = if len(d.delta) > 0.1 {
        (stam - rate).max(0.0)
    } else if st.gliding {
        (stam - rate * glide_mod * dive_mod).min(1.0)
    } else {
        (stam - rate * 0.5).max(0.0)
    };
}

fn bird_velocity(s: &Settings, st: &mut State, v: &mut Veh, d: &Driver) -> V3 {
    if !v.o.active || v.o.m.is_none() {
        return [0.0; 3];
    }
    bird_ride_space(s, st, v, d);
    let extra_down = st.curr_upside_down.powi(2) * -0.3;
    let rv = st.ride_velocity;
    let world = v.o.apply([rv[0], rv[1], rv[2] * -1.0]).unwrap_or_default();
    add(yrot(world, rad(v.o.yaw) as f32), [0.0, extra_down, 0.0])
}

fn bird_ride_space(s: &Settings, st: &mut State, v: &Veh, d: &Driver) {
    let top = s.f("speedExpr") / 20.0;
    let accel = top / (s.f("accelerationExpr") * 20.0);
    let glide_top = top * s.f("glideSpeedExpr");
    let mut active = false;
    let mut nv = st.ride_velocity;
    if v.v_col || v.h_col {
        nv = scale(norm(nv), len(v.delta));
    }
    if d.zza != 0.0 && st.stamina > 0.0 {
        active = true;
        if len(nv) < glide_top {
            let fwd = if st.stamina == 0.0 {
                0.0
            } else if d.zza > 0.0 && nv[2] > top {
                0.0
            } else if d.zza < 0.0 && nv[2] < -top / 3.0 {
                0.0
            } else {
                sgnf(d.zza) as f64
            };
            nv[2] += accel * fwd;
        }
    }
    let glide_change = rad(v.o.pitch).sin() * 0.25;
    if glide_change <= 0.0 {
        if d.zza <= 0.0 {
            nv[2] = lerp(nv[2], 0.0, glide_change * -0.0166 * 2.0);
        }
    } else {
        nv[2] = (nv[2] + (0.0166 * 2.0) * glide_change).min(glide_top);
    }
    let vert_top = top / 2.0;
    let old = len(st.ride_velocity);
    let vert = if st.stamina == 0.0 {
        0.0
    } else if d.jumping && old < 0.3 {
        1.0
    } else if d.shift && old < 0.3 {
        -1.0
    } else {
        0.0
    };
    if vert != 0.0 && st.stamina > 0.0 {
        nv[1] = co(nv[1] + accel * vert, -vert_top, vert_top);
        active = true;
    } else {
        nv[1] = lerp(nv[1], 0.0, vert_top / 20.0);
    }
    let powered = active && st.stamina > 0.0;
    let required = if st.gliding { FLY_GLIDE_EXIT } else { FLY_GLIDE_ENTRY };
    st.gliding = !powered && nv[2] >= required;
    if nv[2].abs() > 0.0 {
        nv[2] -= (0.0015 * sgn(nv[2])).min(nv[2]);
    }
    st.ride_velocity = nv;
}

/// Shared roll/pitch auto-levelling of bird (35°/45 rates) and dolphin.
#[allow(clippy::too_many_arguments)]
fn correct_roll(st: &mut State, o: &Orient, timer: f64, idle: f64, base: f32, slow_rate: f32, arrival: f32) {
    let roll = rad(o.roll());
    let pitch = rad(o.pitch);
    let rolled = ((roll.cos() - 1.0) * 0.5).abs().sqrt() as f32;
    let max_rate = if len(st.ride_velocity) < 0.2 {
        slow_rate
    } else {
        base * (pitch.cos() as f32).powi(2) * (rolled + (co(idle - timer, 0.0, 1.0).powi(2) as f32) * 0.5)
    };
    let max_force = max_rate / 40.0;
    let err = wrap(angle_difference(0.0, o.roll()));
    let influence = arrival.min(err.abs()) / arrival;
    let desired = max_rate * influence * -sgnf(err);
    let mut steer = desired - st.curr_roll_correction as f32;
    if steer.abs() > max_force {
        steer = sgnf(steer) * max_force;
    }
    st.curr_roll_correction += steer as f64;
}

fn bird_correct(s: &Settings, st: &mut State, o: &Orient, dt: f64) {
    let timer = s.f("timeToRollCorrect");
    correct_roll(st, o, timer, st.no_input_time_roll, 45.0, 45.0, 35.0);
    let max_rate = if st.curr_upside_down != 0.0 { 15.0 * st.curr_upside_down as f32 } else { 30.0 };
    let max_force = max_rate / 40.0;
    let arrival = 35.0f32;
    let desired_pitch = if st.curr_upside_down != 0.0 { 90.0 } else { 0.0 };
    if len(st.ride_velocity) < 0.1 || st.curr_upside_down != 0.0 {
        let err = wrap(angle_difference(desired_pitch, o.pitch));
        let infl = arrival.min(err.abs()) / arrival;
        let desired = max_rate * infl * -sgnf(err);
        let mut steer = desired - st.curr_pitch_correction as f32;
        if steer.abs() > max_force {
            steer = sgnf(steer) * max_force;
        }
        st.curr_pitch_correction += steer as f64;
    } else {
        st.curr_pitch_correction = lerp(st.curr_pitch_correction, 0.0, dt * 0.98);
    }
}

fn bird_ang_roll(s: &Settings, st: &mut State, v: &mut Veh, dt: f64) -> V3 {
    let handling = s.f("handlingExpr");
    let (roll, pitch) = (rad(v.o.roll()), rad(v.o.pitch));
    let yaw_delta = dt * handling * roll.sin();
    let true_yaw = yaw_delta * co(pitch.cos().abs(), -1.0, 1.0);
    let dampen = 1.0 - roll.cos().min(0.0).abs();
    v.o.apply_global_yaw((true_yaw * dampen) as f32);
    let o = v.o.clone();
    bird_correct(s, st, &o, dt);
    v.o.apply_global_pitch((st.curr_pitch_correction * dt) as f32);
    v.o.rotate_roll((st.curr_roll_correction * dt) as f32);
    [0.0; 3]
}

#[allow(clippy::too_many_arguments)]
fn bird_mouse(s: &Settings, st: &mut State, v: &mut Veh, mouse_y: f64, mouse_x: f64, sm_y: &mut Smooth, sm_x: &mut Smooth, dt: f64) -> V3 {
    if mouse_x < 1.0 && mouse_y.abs() < 1.0 {
        st.no_input_time_roll += dt;
    } else if rad(DRIVER_ROLL).cos() < 0.1 {
        st.no_input_time_roll += dt * 0.5;
    } else {
        st.no_input_time_roll = 0.0;
    }
    if mouse_y.abs() < 1.0 {
        st.no_input_time_pitch += dt;
    } else {
        st.no_input_time_pitch = 0.0;
    }
    // rollRotation
    let o = &mut v.o;
    let top = s.f("speedExpr") / 20.0;
    let mult = s.f("mouseInputMult");
    let (roll_d, pitch_d) = (o.roll(), o.pitch);
    let (roll, pitch) = (rad(roll_d), rad(pitch_d));
    // `cos(controller.pitch)` takes the degrees as radians in Cobblemon; kept.
    let debuff = if sgn(mouse_x) as f32 == sgnf(roll_d) { 1.0 - 0.9 * roll.sin().abs().sqrt() * (pitch_d as f64).cos().abs().sqrt() } else { 1.0 };
    let mxc = co(mouse_x, -45.0, 45.0) * mult * debuff;
    let rolled_over = -8.0 * roll.cos().min(0.0).abs().sqrt() * pitch.cos().powi(2);
    let myc = co(mouse_y, -45.0, 45.0) * mult + rolled_over;
    let x = sm_x.get(mxc * 0.1, dt * 2.0);
    let y = sm_y.get(myc * 0.1, dt * 2.0);
    let speed = len(st.ride_velocity);
    let hspeed = hdist(st.ride_velocity);
    let hover = 0.1;
    let pitch_damp = pitch.cos().abs().powi(2);
    let global_yaw = x * co(1.0 - scale_to_range(hspeed, hover, top).sqrt(), 0.0, 1.0);
    o.apply_global_yaw(global_yaw as f32);
    let (roll, fwd) = (rad(o.roll()), o.forward());
    let p = 1.0 - s.f("horizontalPitchExpr");
    let mut local_pitch = y * (1.0 - roll.sin().abs().powi(2) * p * (fwd[0] as f64).hypot(fwd[2] as f64));
    local_pitch *= if speed > hover || y > 0.0 { co(scale_to_range(speed, 0.0, top), 0.2, 1.0) } else { 0.0 };
    let rolled_amt = co(roll.cos() - 1.0, -1.0, 0.0) * -2.0;
    let towards = if sgn(x) == sgn(o.roll() as f64) { 1.0 } else { 0.0 };
    let in_rolled = if towards == 1.0 { 1.0 } else { -co(roll.cos(), -1.0, 0.0) };
    let roll_dampen = 1.0 - co(rolled_amt, 0.0, 0.7) * pitch_damp * in_rolled;
    let roll_force = if hspeed > hover { x * co(scale_to_range(hspeed, hover, top).abs(), 0.0, 1.0).sqrt() * roll_dampen } else { 0.0 };
    let local_yaw = roll_force * roll.sin().abs().powi(2) * pitch_damp * towards;
    [local_yaw, local_pitch, roll_force]
}

// ---- air/jet ----------------------------------------------------------------------------------------------------

fn jet_boosting(st: &mut State, d: &Driver) {
    if st.stamina != 0.0 && d.sprint_key {
        if st.stamina >= 0.0 {
            if st.boost_toggleable {
                st.boosting = !st.boosting;
            }
            st.boost_toggleable = false;
        }
    } else {
        st.boost_toggleable = true;
        st.boosting = false;
        st.can_speed_burst = true;
    }
}

fn jet_stamina(s: &Settings, st: &mut State) {
    let stam = st.stamina;
    let rate = (1.0 / s.f("staminaExpr")) as f32 / 20.0;
    let new = if st.boosting { (stam - rate * 1.5).max(0.0) } else { (stam - rate).max(0.0) };
    if new == 0.0 {
        st.no_stam_ticks += 1;
    }
    st.stamina = new;
}

fn jet_velocity(s: &Settings, st: &mut State, v: &mut Veh, d: &Driver) -> V3 {
    if !v.o.active || v.o.m.is_none() {
        return [0.0; 3];
    }
    jet_ride_space(s, st, d);
    let penalty = s.f("maxDownwardForceSeconds") as f32 * 20.0;
    let frac = cof(st.no_stam_ticks as f32 / penalty, 0.0, 1.0) as f64;
    let extra = if st.stamina == 0.0 { -0.3 * frac } else { 0.0 };
    let rv = st.ride_velocity;
    let w = yrot(v.o.apply([rv[0], rv[1], rv[2] * -1.0]).unwrap_or_default(), rad(v.o.yaw) as f32);
    [w[0], w[1] * (1.0 - frac) + extra, w[2]]
}

fn jet_ride_space(s: &Settings, st: &mut State, d: &Driver) {
    let top = s.f("speedExpr") / 20.0;
    let accel = top / (s.f("accelerationExpr") * 20.0);
    let deccel = s.f("deccelRate");
    let min_speed = top * s.f("minSpeedFactor");
    let speed = st.ride_velocity[2];
    let boost_mult = s.f("jumpExpr");
    let max_no_stam = s.f("maxDownwardForceSeconds") as f32 * 20.0;
    let (boost_top, boost_accel) = (top * boost_mult, accel * boost_mult);
    let rv = &mut st.ride_velocity;
    if st.stamina == 0.0 {
        let pen = deccel * cof(st.no_stam_ticks as f32 / max_no_stam, 0.0, 1.0) as f64;
        rv[2] = (rv[2] - pen).max(min_speed);
    } else if st.boosting && speed < boost_top {
        rv[2] = (rv[2] + boost_accel).min(boost_top);
    } else if speed < min_speed || (d.zza > 0.0 && speed < top) {
        let accel_mod = (-scale_to_range(speed, min_speed, top) + 1.0).max(0.0);
        rv[2] = (rv[2] + accel * accel_mod).min(top);
    } else if d.zza < 0.0 && speed > min_speed {
        rv[2] = (rv[2] - deccel).max(min_speed);
    } else if speed > top {
        *rv = scale(*rv, 0.98);
    }
    rv[0] = lerp(rv[0], 0.0, 0.03);
    rv[1] = lerp(rv[1], 0.0, 0.03);
}

// ---- air/hover --------------------------------------------------------------------------------------------------

fn hover_too_high(s: &Settings, st: &mut State, v: &Veh) {
    let limit = s.f("jumpExpr");
    st.too_high = v.world.clip_miss(v.pos, sub(v.pos, [0.0, limit, 0.0]));
}

fn hover_stamina(s: &Settings, st: &mut State) {
    if s.b("infiniteStamina") {
        return;
    }
    let drain = (1.0 / s.f("staminaExpr")) as f32 / 20.0;
    let replenish = (1.0 / s.f("stamReplenishTimeSeconds")) as f32 / 20.0;
    st.stamina = if st.too_high { (st.stamina - drain).max(0.0) } else { (st.stamina + replenish).min(1.0) };
}

fn hover_rot_amount(s: &Settings, v: &Veh, d: &Driver) -> f32 {
    let top = s.f("speedExpr") / 20.0;
    let handling = s.f("handlingExpr") / 20.0;
    let max_yaw = 90.0f32;
    let diff = cof(wrap(d.yaw - v.o.yaw), -max_yaw, max_yaw);
    let infl = (diff / max_yaw).abs().sqrt() * sgnf(diff);
    let mut rate = handling as f32 * infl;
    rate -= (rate * 0.5) * (co(scale_to_range(len(v.delta), 0.0, top), 0.0, 1.0).powi(2)) as f32;
    cof(rate, -diff.abs(), diff.abs())
}

fn hover_vel(s: &Settings, st: &mut State, v: &Veh, d: &Driver) -> V3 {
    let top = s.f("speedExpr") / 20.0;
    let accel = top / (s.f("accelerationExpr") * 20.0);
    let mut nv = st.ride_velocity;
    if v.h_col {
        let wall = hdist(v.delta).max(0.2);
        nv = add(scale(norm([nv[0], 0.0, nv[2]]), wall), [0.0, nv[1], 0.0]);
    }
    if v.v_col {
        nv[1] = 0.0;
    }
    let vert = if st.stamina == 0.0 {
        -1.0
    } else if d.jumping {
        1.0
    } else if d.shift {
        -1.0
    } else {
        0.0
    };
    let mut input = norm([sgnf(d.xxa) as f64, vert, sgnf(d.zza) as f64]);
    let mut friction = scale(scale(nv, -1.0), 0.02);
    let applied = if dot(input, input) != 0.0 { 1.0 - 0.5 * (1.0 - dot(norm(input), norm(friction))) } else { 1.0 };
    friction = scale(friction, applied);
    nv = add(nv, friction);
    let strafe_debuff = 0.5;
    let strength = accel - accel * strafe_debuff * (1.0 - co(dot([0.0, 0.0, 1.0], input), 0.0, 1.0));
    input = scale(input, strength);
    nv = add(nv, input);
    st.speed = top.min(len(nv));
    if len(nv) > top { scale(norm(nv), top) } else { nv }
}

// ---- air/rocket -------------------------------------------------------------------------------------------------

fn rocket_boosting(st: &mut State, d: &Driver) {
    if d.forward_key && st.stamina != 0.0 {
        let key = d.sprint_key;
        if st.boost_toggleable && key {
            st.boosting = !st.boosting;
        }
        st.boost_toggleable = !key;
    } else {
        st.boost_toggleable = true;
        st.boosting = false;
        st.can_speed_burst = true;
    }
}

fn rocket_stamina(s: &Settings, st: &mut State, d: &Driver) {
    if s.b("infiniteStamina") {
        return;
    }
    let rate = (1.0 / (s.f("staminaExpr") * 20.0)) as f32;
    if st.boosting || d.jumping {
        st.stamina = (st.stamina - rate).max(0.0);
    }
}

fn rocket_rotation(s: &Settings, st: &mut State, v: &Veh, d: &mut Driver) -> (f32, f32) {
    let mut m = st.turn_momentum as f64;
    let max_m = s.f("maxTurnRate") / 20.0;
    let turn_accel = max_m / (s.f("handlingExpr") * 20.0);
    let turn = (d.xxa * -1.0) as f64 * turn_accel;
    let boost_mod = s.f("boostHandlingMod");
    let (boost_max, boost_turn) = (max_m * boost_mod, turn * boost_mod);
    if st.boosting {
        if d.xxa != 0.0 && (m + turn).abs() < boost_max {
            m += boost_turn;
        } else {
            m = co(lerp(m, 0.0, 0.05), -boost_max, boost_max);
        }
    } else if d.xxa == 0.0 {
        m = lerp(m, 0.0, 0.05);
    } else if (m + turn).abs() < max_m {
        m += turn;
    }
    st.turn_momentum = m as f32;
    d.yaw += m as f32;
    d.look_set |= m != 0.0;
    (d.pitch, v.o.yaw + m as f32)
}

fn rocket_vel(s: &Settings, st: &mut State, v: &mut Veh, d: &Driver) -> V3 {
    let top = s.f("speedExpr");
    let accel = s.f("accelerationExpr");
    let jump = s.f("jumpExpr");
    let mut nv = yrot(v.delta, rad(v.o.yaw) as f32);
    if d.zza != 0.0 && !st.boosting {
        let fwd = if hdist(v.delta) > top && sgnf(d.zza) == sgn(nv[2]) as f32 { 0.0 } else { sgnf(d.zza) as f64 };
        nv[2] += accel * fwd;
    } else if st.boosting {
        let boost_mod = s.f("boostSpeedMod");
        let boost_speed = top * boost_mod;
        let boost_accel = if len(nv) < boost_speed { accel * (boost_mod / 1.5) } else { 0.0 };
        let mut burst = 0.0;
        if st.can_speed_burst {
            burst = 0.5;
            st.stamina = (st.stamina - 0.05).max(0.0);
            st.can_speed_burst = false;
        }
        nv[2] += boost_accel + burst;
    }
    let max_vert = jump;
    let boost_max_vert = 0.5 * 0.25;
    if st.boosting && !d.jumping && v.delta[1] > -boost_max_vert {
        nv[1] += accel * -0.7;
    } else if st.boosting && v.delta[1] < max_vert {
        nv[1] += accel * if d.jumping { 1.0 } else { 0.0 };
    } else if d.jumping && !(v.delta[1] > max_vert && sgn(nv[1]) > 0.0) {
        let vert = if st.stamina == 0.0 { -1.0 } else if nv[1] < 0.0 { jump * 3.0 } else { jump };
        v.reset_fall = true;
        nv[1] += accel * vert;
    } else {
        let gravity = (9.8 / 20.0) * 0.2 * 0.6;
        nv[1] = (nv[1] - gravity).max(-2.0);
    }
    nv
}

// ---- liquid/dolphin ---------------------------------------------------------------------------------------------

fn dolphin_boosting(st: &mut State, v: &Veh, d: &Driver) {
    if d.forward_key && st.stamina != 0.0 && (v.in_water || v.under_water) {
        let key = d.sprint_key;
        if st.stamina >= 0.25 {
            if st.boost_toggleable && key {
                st.boosting = !st.boosting;
            }
            st.boost_toggleable = !key;
        }
    } else {
        st.boost_toggleable = true;
        st.boosting = false;
    }
}

fn dolphin_stamina(s: &Settings, st: &mut State) {
    if s.b("infiniteStamina") {
        return;
    }
    let rate = (1.0 / (s.f("staminaExpr") * 20.0)) as f32;
    st.stamina = if st.boosting { (st.stamina - rate).max(0.0) } else { cof(st.stamina + rate * 2.0, 0.0, 1.0) };
}

fn dolphin_velocity(s: &Settings, st: &mut State, v: &mut Veh, d: &Driver) -> V3 {
    if v.o.m.is_none() || !v.o.active {
        return [0.0; 3];
    }
    let boost_mod = if st.boosting { s.f("jumpExpr") } else { 1.0 };
    let top = (s.f("speedExpr") / 20.0) * boost_mod;
    let accel = (top / (s.f("accelerationExpr") * 20.0)) * boost_mod;
    let reverse = s.f("reverseDriveFactor");
    let mut cur = st.ride_velocity;
    if !v.in_water && !v.under_water {
        let mut prev = st.last_velocity;
        st.clear_smoothers = false;
        if !st.has_breached {
            if st.boosting {
                let p = co(rad(-v.o.pitch).sin(), 0.0, 0.5) * 2.0;
                prev[1] += 0.3 * p.powi(2);
            }
            st.has_breached = true;
        } else {
            let gravity = (9.8 / 20.0) * 0.2 * 0.4;
            prev[1] = (prev[1] - gravity).max(-2.0);
        }
        st.last_velocity = prev;
        return yrot(prev, rad(v.o.yaw) as f32);
    }
    if st.has_breached {
        st.clear_smoothers = true;
    }
    st.has_breached = false;
    cur[1] = 0.0;
    if v.h_col || v.v_col {
        st.speed = len(st.ride_velocity).max(0.1).min(st.speed);
    }
    let z = st.ride_velocity[2];
    let nz = if d.zza > 0.0 {
        top.min(z + accel)
    } else if d.zza < 0.0 {
        (-top * reverse).max(z - accel)
    } else {
        lerp(z, 0.0, 0.05)
    };
    st.ride_velocity = [cur[0], cur[1], nz];
    let rv = st.ride_velocity;
    let world = v.o.apply([rv[0], rv[1], rv[2] * -1.0]).unwrap_or_default();
    st.last_velocity = world;
    yrot(world, rad(v.o.yaw) as f32)
}

fn dolphin_ang_roll(s: &Settings, st: &mut State, v: &mut Veh, dt: f64) -> V3 {
    let speed = len(v.delta);
    let handling = s.f("handlingExpr");
    let top = s.f("speedExpr") / 20.0;
    let (roll, pitch) = (rad(v.o.roll()), rad(v.o.pitch));
    let yaw_delta = dt * handling * roll.sin().powi(2) * sgn(roll.sin());
    let true_yaw = yaw_delta * co((pitch.cos() * 2.0).abs(), -1.0, 1.0) * scale_to_range(speed, 0.0, top).sqrt();
    let dampen = 1.0 - roll.cos().min(0.0).abs();
    v.o.apply_global_yaw((true_yaw * dampen) as f32);
    let o = v.o.clone();
    dolphin_correct(s, st, &o, dt);
    [0.0, st.curr_pitch_correction, st.curr_roll_correction]
}

fn dolphin_correct(s: &Settings, st: &mut State, o: &Orient, dt: f64) {
    if st.has_breached {
        st.curr_roll_correction = lerp(st.curr_roll_correction, 0.0, dt * 0.98);
        st.curr_pitch_correction = lerp(st.curr_pitch_correction, 0.0, dt * 0.98);
        return;
    }
    let timer = s.f("timeToRollCorrect");
    let slow = 10.0 * (rad(o.pitch).cos().abs() as f32);
    correct_roll(st, o, timer, st.no_input_time, 10.0, slow, 60.0);
    let max_rate = 5.0 * (co(st.no_input_time - timer, 0.0, 1.0).powi(2) as f32) * 0.5;
    let max_force = max_rate / 40.0;
    let arrival = 45.0f32;
    if len(st.ride_velocity) < 0.1 && st.no_input_time > timer {
        let err = wrap(angle_difference(0.0, o.pitch));
        let infl = arrival.min(err.abs()) / arrival;
        let desired = max_rate * infl * -sgnf(err);
        let mut steer = desired - st.curr_pitch_correction as f32;
        if steer.abs() > max_force {
            steer = sgnf(steer) * max_force;
        }
        st.curr_pitch_correction += steer as f64;
    } else {
        st.curr_pitch_correction = lerp(st.curr_pitch_correction, 0.0, dt * 0.98);
    }
}

#[allow(clippy::too_many_arguments)]
fn dolphin_mouse(s: &Settings, st: &mut State, v: &mut Veh, mouse_y: f64, mouse_x: f64, sm_y: &mut Smooth, sm_x: &mut Smooth, dt: f64) -> V3 {
    if mouse_x.abs() < 1.0 && mouse_y.abs() < 1.0 && (v.in_water || v.under_water) {
        st.no_input_time += dt;
    } else {
        st.no_input_time = 0.0;
    }
    let o = &mut v.o;
    let top = s.f("speedExpr") / 20.0;
    let boost_debuff = if st.boosting { 0.5 } else { 1.0 };
    let mult = s.f("mouseInputMult") * boost_debuff;
    let (roll_d, pitch_d) = (o.roll(), o.pitch);
    let (roll, pitch) = (rad(roll_d), rad(pitch_d));
    let debuff = if sgn(mouse_x) as f32 == sgnf(roll_d) { 1.0 - 0.9 * roll.sin().abs().sqrt() * (pitch_d as f64).cos().abs().sqrt() } else { 1.0 };
    let smoothing = if st.has_breached { 1.0 } else { 2.0 };
    let rolled_over = -8.0 * roll.cos().min(0.0).abs().sqrt() * pitch.cos().powi(2);
    let mxc = co(mouse_x, -45.0, 45.0) * mult * debuff;
    let myc = co(mouse_y, -45.0, 45.0) * mult + rolled_over;
    let force = if st.has_breached { 0.15 } else { 0.1 };
    if st.clear_smoothers {
        sm_x.reset();
        sm_y.reset();
        st.clear_smoothers = false;
    }
    let x = sm_x.get(mxc * force, dt * smoothing);
    let y = sm_y.get(myc * force, dt * smoothing);
    let speed = len(st.ride_velocity);
    let hspeed = hdist(st.ride_velocity);
    let pitch_damp = pitch.cos().abs().powi(2);
    let global_yaw = x * co(1.0 - scale_to_range(speed, 0.0, top).sqrt(), 0.0, 1.0);
    o.rotate_yaw((pitch_damp * global_yaw) as f32);
    o.rotate_roll(((1.0 - pitch_damp) * global_yaw) as f32);
    let (roll, fwd) = (rad(o.roll()), o.forward());
    let p = 1.0 - s.f("horizontalPitchExpr");
    let local_pitch = y * (1.0 - roll.sin().abs().powi(2) * p * (fwd[0] as f64).hypot(fwd[2] as f64));
    let (local_yaw, roll_force) = if st.has_breached {
        (x, 0.0)
    } else {
        let rolled_amt = co(roll.cos() - 1.0, -1.0, 0.0) * -2.0;
        let towards = if sgn(x) == sgn(o.roll() as f64) { 1.0 } else { 0.0 };
        let in_rolled = if towards == 1.0 { 1.0 } else { -co(roll.cos(), -1.0, 0.0) };
        let dampen = 1.0 - co(rolled_amt, 0.0, 0.5) * pitch_damp * in_rolled;
        let rf = x * co(scale_to_range(hspeed, 0.0, top).abs(), 0.0, 1.0).sqrt() * dampen;
        (rf * roll.sin().abs().powi(2) * pitch_damp * towards, rf)
    };
    [local_yaw, local_pitch, roll_force]
}

// ---- liquid/submarine -------------------------------------------------------------------------------------------

fn submarine_stamina(s: &Settings, st: &mut State, d: &Driver) {
    if s.b("infiniteStamina") {
        return;
    }
    let breath = s.f("staminaExpr") * 20.0;
    let regen = 1.0 / (s.f("staminaRegenTime") as f32 * 20.0);
    let drain = (1.0 / breath) as f32;
    st.stamina = if d.eye_in_water { (st.stamina - drain).max(0.0) } else { (st.stamina + regen).min(1.0) };
}

fn submarine_surface(s: &Settings, st: &mut State, v: &Veh) {
    if !v.in_water {
        st.on_surface = false;
        return;
    }
    let breach = add(v.pos, [0.0, v.height * s.f("hitboxBreachPercentage"), 0.0]);
    let c = breach.map(|x| x.floor() as i32);
    let center = v.world.fluid(c);
    let above = v.world.fluid([c[0], c[1] + 1, c[2]]);
    st.on_surface = !center && !above;
}

fn submarine_velocity(s: &Settings, st: &mut State, v: &mut Veh, d: &Driver) -> V3 {
    if v.o.m.is_none() || !v.o.active {
        return [0.0; 3];
    }
    let top = s.f("speedExpr") / 20.0;
    let accel = top / (s.f("accelerationExpr") * 20.0);
    let strafe = s.f("jumpExpr") / 20.0;
    let strafe_accel = strafe / (s.f("accelerationExpr") * 20.0);
    let mut cur = st.ride_velocity;
    if v.h_col || v.v_col {
        st.speed = len(st.ride_velocity).max(0.1).min(st.speed);
    }
    if v.v_col {
        st.ride_velocity[1] = 0.0;
    }
    let z = st.ride_velocity[2];
    let mut nz = if d.zza > 0.0 {
        top.min(z + accel)
    } else if d.zza < 0.0 {
        (-strafe).max(z - strafe_accel)
    } else {
        lerp(z, 0.0, 0.02)
    };
    if d.zza != 0.0 && sgnf(d.zza) as f64 != sgn(nz) {
        nz = lerp(nz, 0.0, 0.02);
    }
    cur[2] = nz;
    let y = st.ride_velocity[1];
    let gravity = (9.8 / 20.0) * 0.2 * 0.4;
    let yin = if d.jumping { 1.0 } else if d.shift { -1.0 } else { 0.0 };
    let mut ny = if !v.in_water {
        (y - gravity).max(-2.0)
    } else if yin > 0.0 {
        strafe.min(y + strafe_accel)
    } else if yin < 0.0 {
        (-strafe).max(y - strafe_accel)
    } else {
        lerp(y, 0.0, 0.02)
    };
    if yin != 0.0 && yin != sgn(ny) {
        ny = lerp(ny, 0.0, 0.02);
    }
    cur[1] = ny;
    let x = st.ride_velocity[0];
    let mut nx = if d.xxa > 0.0 {
        strafe.min(x + strafe_accel)
    } else if d.xxa < 0.0 {
        (-strafe).max(x - strafe_accel)
    } else {
        lerp(x, 0.0, 0.02)
    };
    // Cobblemon compares the strafe input against the forward velocity's sign here; kept.
    if d.xxa != 0.0 && sgnf(d.xxa) as f64 != sgn(nz) {
        nx = lerp(nx, 0.0, 0.02);
    }
    cur[0] = nx;
    st.ride_velocity = cur;
    if st.on_surface {
        [cur[0], cur[1].min(0.0), cur[2]]
    } else {
        let w = yrot(v.o.apply([0.0, 0.0, cur[2] * -1.0]).unwrap_or_default(), rad(v.o.yaw) as f32);
        add(add(w, [0.0, cur[1], 0.0]), [cur[0], 0.0, 0.0])
    }
}

// shortcut: applyRenderRotation (the submarine's visual strafe and turn roll) is render-time only and render.rs has
// no PokemonRenderer.renderRiding (no ride orientation is sent to clients or drawn, for any style); add both together.
#[allow(clippy::too_many_arguments)]
fn submarine_mouse(s: &Settings, st: &mut State, v: &mut Veh, mouse_y: f64, mouse_x: f64, sm_y: &mut Smooth, sm_x: &mut Smooth, dt: f64) -> V3 {
    let o = &mut v.o;
    let r = o.roll();
    o.rotate_roll(r * -1.0);
    let handling = s.f("handlingExpr");
    let eff = if st.on_surface { 1000.0 * dt } else { handling * dt };
    let smoothing = if st.on_surface { 10.0 } else { 2.0 };
    let mxc = co(mouse_x * 0.1, -eff, eff);
    let myc = co(mouse_y * 0.1, -eff, eff);
    let x = sm_x.get(mxc, dt * smoothing);
    let y = sm_y.get(myc, dt * smoothing);
    o.apply_global_yaw(x as f32);
    if (o.pitch as f64 + y).abs() >= 45.0 {
        sm_y.reset();
    } else {
        o.apply_global_pitch(y as f32);
    }
    if st.on_surface {
        let corr = co(-o.pitch as f64 / 30.0, -1.0, 1.0) * 30.0 * dt;
        o.apply_global_pitch(corr as f32);
    }
    [0.0; 3]
}

// ---- liquid/boat ------------------------------------------------------------------------------------------------

fn boat_tick(s: &Settings, st: &mut State, v: &Veh, d: &mut Driver) {
    if st.jump_buffer > 5 {
        if v.in_water || v.under_water || v.on_ground {
            st.jump_buffer = -1;
        }
    } else if st.jump_buffer > -1 {
        st.jump_buffer += 1;
    }
    if d.sprinting && !st.vehicle_sprinting {
        st.vehicle_sprinting = st.stamina > 0.33;
    } else if !d.sprinting {
        st.vehicle_sprinting = false;
    }
    if !st.vehicle_sprinting {
        if st.stamina_buffer >= 20 {
            let inc = (1.0 / s.f("stamReplenishTimeSeconds")) as f32 / 20.0;
            st.stamina = (st.stamina + inc).min(1.0);
        }
    } else if st.ride_velocity[2].abs() > 0.1 && st.vehicle_sprinting {
        if !s.b("infiniteStamina") {
            let rate = (1.0 / s.f("staminaExpr")) as f32 / 20.0;
            st.stamina = (st.stamina - rate).max(0.0);
            if st.stamina == 0.0 {
                st.vehicle_sprinting = false;
                d.sprinting = false;
            }
            st.stamina_buffer = 0;
        }
    }
    st.stamina_buffer += 1;
}

fn boat_velocity(s: &Settings, st: &mut State, v: &Veh, d: &Driver) -> V3 {
    // applyStrafeRotation
    let skill = s.f("rotationSpeedModifierExpr");
    if d.xxa.abs() > 0.0 {
        st.delta_rotation += if d.xxa > 0.0 { -1.0 } else { 1.0 } * skill;
    }
    let mut vel = st.ride_velocity;
    // applyVelocityFromInput
    let speed = s.f("speedExpr");
    let accel = speed / (s.f("accelerationExpr") * 20.0);
    if !(st.jump_buffer != -1 || !(v.in_water || v.under_water)) {
        let sprint_mod = s.f("sprintSpeedModifier");
        let active = if st.vehicle_sprinting && st.stamina != 0.0 { sprint_mod } else { 1.0 };
        let fwd = d.zza as f64;
        let delta = if fwd == 0.0 {
            -vel[2] * 0.04
        } else if fwd < 0.0 {
            if vel[2] < 0.0 { fwd * accel * 0.5 } else { (fwd * accel * 0.5).min(-vel[2] * 0.04) }
        } else {
            fwd * accel * active
        };
        vel[2] = co(vel[2] + delta, -speed * 0.25, speed * active);
    }
    // applyGravity
    if st.jump_buffer == -1 && (v.in_water || v.under_water) {
        let p = [v.pos[0], v.eye_y + s.f("surfaceLevelOffset") as f32 as f64, v.pos[2]].map(|c| c.floor() as i32);
        vel[1] = if v.world.fluid(p) { 0.5 } else { 0.0 };
    } else {
        let terminal = s.f("terminalVelocity");
        vel[1] = (vel[1] - (9.8 / 20.0) * 0.2).max(terminal);
    }
    // applyJump
    if d.jumping && st.jump_buffer == -1 {
        st.jump_buffer = 0;
        vel[1] += s.f("jumpStrengthExpr");
    }
    st.ride_velocity = vel;
    vel
}

fn boat_clamp(v: &Veh, d: &mut Driver) {
    let f = wrap(d.yaw - v.o.yaw);
    let g = cof(f, -105.0, 105.0);
    d.yaw += g - f;
    d.look_set |= g != f;
}
