//! RidingController (style transitions), PokemonEntity's ridden tick (tickRidden, travel, maxUpStep, the collision
//! damage) and MouseHandlerMixin's vehicle turning, run once per server tick for one ridden Pokémon.
use super::behaviour::{self as b, Driver, Pose, State, Veh, World};
use super::math::*;
use super::props::{Props, Settings, Style};

/// ActiveRidingContext.
pub struct Context {
    pub style: Style,
    pub settings: Settings,
    pub state: State,
}

/// What the server reads of the ridden entity each tick.
#[derive(Clone, Debug, Default)]
pub struct Sense {
    pub pos: V3,
    pub bb: [V3; 2],
    pub height: f64,
    pub eye_y: f64,
    pub on_ground: bool,
    pub in_water: bool,
    pub in_lava: bool,
    pub under_water: bool,
    pub eye_in_lava: bool,
    /// The movement last tick was blocked sideways / vertically (and on which axes).
    pub h_col: bool,
    pub v_col: bool,
    pub blocked: [bool; 3],
}

/// The driver's input for one tick, as the client sends it.
#[derive(Clone, Debug, Default)]
pub struct Input {
    pub zza: f32,
    pub xxa: f32,
    pub jumping: bool,
    pub shift: bool,
    pub forward_key: bool,
    pub sprint_key: bool,
    pub yaw: f32,
    pub pitch: f32,
    /// Cursor movement this tick in turnPlayer's units (degrees / 0.15).
    pub mouse_x: f64,
    pub mouse_y: f64,
    pub double_jump: bool,
    pub eye_in_water: bool,
    /// RidingFreelookBinding held: the mouse turns the driver's view, not the vehicle.
    pub freelook: bool,
    /// Each seat's locator as the driver's client last drew the posed model ([super::props::Props::locs]' frame).
    pub seats: Vec<Option<[f64; 3]>>,
}

/// What to apply to the entity and the driver after a tick.
#[derive(Clone, Debug, Default)]
pub struct Out {
    pub delta: V3,
    pub yaw: f32,
    pub pitch: f32,
    pub step: Option<f32>,
    pub reset_fall: bool,
    /// The driver's view as the ride wants it, if it changed it.
    pub look: Option<(f32, f32)>,
    pub pose: Option<Pose>,
    /// The riding state's MoLang values (behaviour::molang), for the client's queries.
    pub q: Vec<(&'static str, f64)>,
    pub stamina: f32,
    /// rideFovMultiplier.
    pub fov: f32,
    /// Fall damage from flying into a wall (then the ride ends), or the ride lost its context.
    pub hurt: Option<f32>,
    pub eject: bool,
}

pub struct Controller {
    pub props: Props,
    pub ctx: Option<Context>,
    last_transition_age: i64,
    age: i64,
    /// The vehicle's OrientationController and deltaMovement, kept between ticks.
    pub o: Orient,
    pub delta: V3,
    /// MouseHandlerMixin's x/y mouse and yaw/pitch/roll smoothers.
    sm: [Smooth; 5],
    /// RidePassenger's rideYRot/rideXRot: the driver's look against the vehicle's, eased back after a freelook.
    pub look_off: [f32; 2],
    /// The driver's isSprinting.
    sprinting: bool,
}

impl Controller {
    pub fn new(props: Props, yaw: f32) -> Self {
        Controller {
            props,
            ctx: None,
            last_transition_age: 0,
            age: 0,
            o: Orient { yaw, ..Default::default() },
            delta: [0.0; 3],
            sm: [Smooth::default(); 5],
            look_off: [0.0; 2],
            sprinting: false,
        }
    }

    pub fn stamina(&self) -> f32 {
        self.ctx.as_ref().map_or(0.0, |c| c.state.stamina)
    }

    fn veh<'a>(&self, s: &Sense, world: &'a dyn World) -> Veh<'a> {
        Veh {
            o: self.o.clone(),
            delta: self.delta,
            pos: s.pos,
            bb: s.bb,
            height: s.height,
            eye_y: s.eye_y,
            on_ground: s.on_ground && !self.props.flier,
            in_water: s.in_water,
            in_lava: s.in_lava,
            under_water: s.under_water,
            eye_in_lava: s.eye_in_lava,
            h_col: s.h_col,
            v_col: s.v_col,
            walk_speed: self.props.walk_speed * 0.7 * 1.2 * 0.35,
            world,
            reset_fall: false,
        }
    }

    /// checkForNewTransition.
    fn transition(&self, v: &Veh, driver: bool, double_jump: bool) -> Option<Style> {
        let style = self.ctx.as_ref().map(|c| c.style);
        let has = |s: Style| self.props.styles.contains_key(&s);
        let land = || {
            if v.under_water || v.eye_in_liquid() {
                return false;
            }
            let stay_in_air = !has(Style::Land) && style == Some(Style::Air);
            v.on_ground && !stay_in_air
        };
        let liquid = || {
            if has(Style::Liquid) && style != Some(Style::Air) { v.in_liquid() || v.under_water } else { v.eye_in_liquid() }
        };
        let air = || {
            if driver {
                if !has(Style::Air) || (style == Some(Style::Liquid) && v.eye_in_liquid()) {
                    return false;
                }
                double_jump
            } else {
                !v.on_ground && !(v.in_liquid() || v.under_water)
            }
        };
        match style {
            Some(Style::Air) => Some(if land() { Style::Land } else if liquid() { Style::Liquid } else { Style::Air }),
            Some(Style::Liquid) => Some(if air() { Style::Air } else if land() { Style::Land } else { Style::Liquid }),
            Some(Style::Land) => Some(if air() { Style::Air } else if liquid() { Style::Liquid } else { Style::Land }),
            None => {
                if air() {
                    Some(Style::Air)
                } else if liquid() {
                    Some(Style::Liquid)
                } else if land() {
                    Some(Style::Land)
                } else {
                    None
                }
            }
        }
    }

    /// RidingController.tick. `force` skips the 10-tick gate, for the first context at mount (the entity's own
    /// tick had already made one by the time a player could mount it). Returns false when no style applies.
    fn tick_transition(&mut self, v: &Veh, driver: bool, double_jump: bool, force: bool) -> bool {
        if !force && self.age - self.last_transition_age < 10 {
            return true;
        }
        let new = self.transition(v, driver, double_jump);
        if let (Some(Style::Air), Some(c)) = (new, self.ctx.as_mut()) {
            if c.style != Style::Air {
                let rv = c.state.ride_velocity;
                c.state.ride_velocity = [rv[0], rv[1].max(0.1), rv[2]];
            }
        }
        if new != self.ctx.as_ref().map(|c| c.style) {
            match new.and_then(|s| Some((s, self.props.settings(s)?))) {
                Some((style, settings)) => {
                    let mut state = State::default();
                    if let Some(c) = &self.ctx {
                        state.stamina = c.state.stamina;
                        state.ride_velocity = c.state.ride_velocity;
                    }
                    self.ctx = Some(Context { style, settings, state });
                    self.last_transition_age = self.age;
                }
                None => self.ctx = None,
            }
        }
        self.ctx.is_some()
    }

    /// The context a player mounts into (stamina from the Pokémon's rideStamina), or None when no style is active
    /// here: isRideableFor's `behaviour.isActive`.
    pub fn mount(&mut self, s: &Sense, world: &dyn World, stamina: f32) -> bool {
        let v = self.veh(s, world);
        if !self.tick_transition(&v, false, false, true) {
            return false;
        }
        let c = self.ctx.as_mut().unwrap();
        c.state.stamina = stamina;
        b::is_active(&c.settings, &c.state, &v)
    }

    /// One server tick with the driver aboard.
    pub fn tick(&mut self, s: &Sense, inp: &Input, world: &dyn World) -> Out {
        self.age += 1;
        // the blocked axes of last tick's move, as Entity.move zeroes them; tried minus performed is the impact
        let tried = self.delta;
        let impact = [0, 1, 2].map(|i| if s.blocked[i] { tried[i] } else { 0.0 });
        for i in 0..3 {
            if s.blocked[i] {
                self.delta[i] = 0.0;
            }
        }
        let mut out = Out::default();
        let mut v = self.veh(s, world);
        if inp.sprint_key && inp.forward_key {
            self.sprinting = true;
        } else if !inp.forward_key || inp.shift {
            self.sprinting = false;
        }
        let mut d = Driver {
            zza: inp.zza,
            xxa: inp.xxa,
            jumping: inp.jumping,
            shift: inp.shift,
            forward_key: inp.forward_key,
            sprint_key: inp.sprint_key,
            sprinting: self.sprinting,
            yaw: inp.yaw,
            pitch: inp.pitch,
            look_set: false,
            eye_in_water: inp.eye_in_water,
            delta: self.delta,
        };
        if let Some(c) = self.ctx.as_mut() {
            let (set, st) = (&c.settings, &mut c.state);
            // MouseHandlerMixin.turnPlayer, one call per tick
            let dt = 0.05;
            b::clamp_passenger_rotation(set, st, &v, &mut d);
            if v.o.active {
                // MouseHandlerMixin: freelooking, every mouse axis turns the driver
                let (drv_x, drv_y) = if inp.freelook { (true, true) } else { b::mouse_modifies_driver(set, st) };
                let mx = if drv_x { 0.0 } else { inp.mouse_x };
                let my = if drv_y { 0.0 } else { inp.mouse_y };
                let [sy, sx, ..] = &mut self.sm;
                let ang = b::rotation_on_mouse(set, st, &mut v, my, mx, sy, sx, dt);
                v.o.rotate(ang[0] as f32, ang[1] as f32, ang[2] as f32);
                let ar = b::ang_roll_vel(set, st, &mut v, &d, dt);
                if b::use_ang_vel_smoothing(set.key) {
                    let y = self.sm[2].get(ar[0] * 0.5, dt);
                    let p = self.sm[3].get(ar[1] * 0.5, dt);
                    let r = self.sm[4].get(ar[2] * 0.5, dt);
                    v.o.rotate(y as f32, p as f32, r as f32);
                } else {
                    v.o.rotate((ar[0] * 10.0 * dt) as f32, (ar[1] * 10.0 * dt) as f32, (ar[2] * 10.0 * dt) as f32);
                }
                // the driver's view follows the vehicle (MountedCameraRenderer) plus its ride offset; a free axis
                // keeps the driver's own. Off a freelook the offset eases to 0 (lerp(min(5 * dt, 1), off, 0)).
                if inp.freelook {
                    self.look_off = [wrap(d.yaw - v.o.yaw), d.pitch - v.o.pitch];
                }
                let k = (1.0 - (5.0 * dt).min(1.0)) as f32;
                if !drv_x {
                    self.look_off[0] = wrap(self.look_off[0]) * k;
                    d.yaw = v.o.yaw + self.look_off[0];
                }
                if !drv_y {
                    self.look_off[1] = wrap(self.look_off[1]) * k;
                    d.pitch = v.o.pitch + self.look_off[1];
                }
                // freelooking, the view is the driver's own; it isn't sent back (it would arrive a round trip late)
                d.look_set = !inp.freelook;
            } else {
                self.sm.iter_mut().for_each(Smooth::reset);
                self.look_off = [0.0; 2];
            }
            // LivingEntity.travelRidden: getRiddenInput, tickRidden, getRiddenSpeed, travel
            let _ = b::velocity(set, st, &mut v, &mut d);
            b::tick(set, st, &mut v, &mut d);
            out.pose = Some(b::pose(set, st, &v));
            out.q = b::molang(set, st, &v, d.jumping);
            if !v.o.active {
                let (_, yaw) = b::rotation(set, st, &mut v, &mut d);
                v.o.yaw = wrap(yaw);
                v.o.pitch = 0.0;
            }
            let _ = b::speed(set, st, &mut v, &mut d);
            let inp_v = b::velocity(set, st, &mut v, &mut d);
            let yr = v.o.yaw.to_radians();
            let (f, g) = (yr.sin() as f64, yr.cos() as f64);
            let world_v = [inp_v[0] * g - inp_v[2] * f, inp_v[1], inp_v[2] * g + inp_v[0] * f];
            let inertia = b::inertia(set, st, &v);
            v.delta = add(v.delta, scale(sub(world_v, v.delta), inertia));
            // the damage of last tick's horizontal impact is judged here, one tick late (we see the blocked move now)
            if s.h_col && b::hurts_on_collision(set, st) {
                // causeFallDamage(impact * 10, 1, flyIntoWall) with the Pokémon's 5-block safe fall distance
                let dmg = ((hdist(impact) * 10.0) as f32 - 5.0).ceil();
                if dmg > 0.0 {
                    out.hurt = Some(dmg);
                    st.ride_velocity = [0.0, st.ride_velocity[1], 0.0];
                }
            }
            out.step = b::max_up_step(set, st);
            out.reset_fall = v.reset_fall;
        }
        // Entity.move: a rider that isn't nosediving keeps its fall distance at 1
        out.reset_fall |= v.delta[1] > -0.5;
        // PokemonEntity.tick -> RidingController.tick, then the driver's rideTick turns the orientation on or off
        self.o = v.o.clone();
        self.delta = v.delta;
        let veh_after = self.veh(s, world);
        if !self.tick_transition(&veh_after, true, inp.double_jump, false) {
            out.eject = true;
        }
        if let Some(c) = self.ctx.as_mut() {
            let roll = b::should_roll(c.settings.key);
            if roll && !self.o.active {
                // LocalPlayerMixin keeps the camera where it was; the orientation starts from the entity's rotation
                self.o.active = true;
            } else if !roll && self.o.active {
                // shortcut: Cobblemon keeps the last matrix while inactive; resetting gives the same flight on the
                // next activation since it starts from the entity's yaw and pitch.
                self.o.reset();
            }
            b::update_passenger_rotation(&c.settings, &mut c.state, &v, &mut d);
            out.stamina = c.state.stamina;
            out.fov = b::fov(&c.settings, &c.state);
        }
        out.delta = self.delta;
        out.yaw = self.o.yaw;
        out.pitch = self.o.pitch;
        if d.look_set {
            out.look = Some((d.yaw, d.pitch));
        }
        out
    }

    /// removePassenger with no passengers left: the stamina to keep, then the state and orientation reset.
    pub fn dismount(&mut self) -> f32 {
        let s = self.stamina();
        if let Some(c) = self.ctx.as_mut() {
            c.state = State { stamina: s, ..State::default() };
        }
        self.o.reset();
        self.delta = [0.0; 3];
        s
    }
}

#[cfg(test)]
mod tests {
    use super::super::props::props;
    use super::*;

    /// A flat world: solid ground below y = 64, water in the given block column range.
    struct Flat {
        water_below: i32,
    }
    impl World for Flat {
        fn solid(&self, p: [i32; 3]) -> bool {
            p[1] < 64 && p[1] >= self.water_below
        }
        fn fluid(&self, p: [i32; 3]) -> bool {
            p[1] < self.water_below
        }
        fn sturdy_up(&self, p: [i32; 3]) -> bool {
            self.solid(p)
        }
        fn clip_miss(&self, from: V3, to: V3) -> bool {
            from[1].min(to[1]) >= 64.0
        }
    }

    fn ground(pos: V3) -> Sense {
        Sense { pos, bb: [sub(pos, [0.5, 0.0, 0.5]), add(pos, [0.5, 1.5, 0.5])], height: 1.5, eye_y: pos[1] + 1.2, on_ground: pos[1] <= 64.0, ..Default::default() }
    }

    #[test]
    fn horse_walks_forward_and_sprints() {
        let w = Flat { water_below: -100 };
        let mut c = Controller::new(props("charizard", "").unwrap(), 0.0);
        let mut s = ground([0.5, 64.0, 0.5]);
        assert!(c.mount(&s, &w, 1.0));
        assert_eq!(c.ctx.as_ref().unwrap().style, Style::Land);
        let inp = Input { zza: 0.98, forward_key: true, ..Default::default() };
        let (mut out, mut top) = (Out::default(), 0.0f64);
        for _ in 0..40 {
            out = c.tick(&s, &inp, &w);
            s.pos = add(s.pos, [out.delta[0], 0.0, out.delta[2]]);
            top = top.max(out.delta[2]);
        }
        // yaw 0 faces +z; walk top speed is walkSpeed * 0.7 * 0.42 (Cobblemon's friction knocks 0.03 off whenever
        // rounding takes it past that, so it saws below the top)
        let walk = c.props.walk_speed * 0.7 * 0.42;
        assert!(top > walk * 0.9 && top <= walk * 1.01 && out.delta[0] == 0.0, "{top} walk {walk}");
        assert_eq!(out.pose, Some(Pose::Walk));
        assert_eq!(out.step, Some(1.2));
        assert_eq!(out.stamina, 1.0);
        let sprint = Input { sprint_key: true, ..inp };
        for _ in 0..40 {
            out = c.tick(&s, &sprint, &w);
        }
        assert!(out.delta[2] > walk * 1.5 && out.stamina < 1.0, "{out:?}");
        assert!(!out.eject);
    }

    #[test]
    fn double_jump_takes_off_and_bird_flies() {
        let w = Flat { water_below: -100 };
        let mut c = Controller::new(props("charizard", "").unwrap(), 90.0);
        let mut s = ground([0.5, 64.0, 0.5]);
        assert!(c.mount(&s, &w, 1.0));
        let idle = Input { yaw: 90.0, ..Default::default() };
        for _ in 0..12 {
            c.tick(&s, &idle, &w);
        }
        let out = c.tick(&s, &Input { double_jump: true, jumping: true, ..idle }, &w);
        assert_eq!(c.ctx.as_ref().unwrap().style, Style::Air);
        assert!(c.o.active && !out.eject);
        // the transition's upward boost makes it rise once the bird starts
        s.on_ground = false;
        s.pos[1] = 66.0;
        let mut out = Out::default();
        for _ in 0..60 {
            out = c.tick(&s, &Input { zza: 0.98, forward_key: true, yaw: 90.0, ..Default::default() }, &w);
            assert!(out.delta.iter().all(|x| x.is_finite()), "{out:?}");
        }
        // facing yaw 90 (-x): it flies that way and the driver's view follows the vehicle
        assert!(out.delta[0] < -0.05, "{out:?}");
        assert!((out.yaw - 90.0).abs() < 1.0, "{out:?}");
        assert_eq!(out.look.map(|l| l.0.round()), Some(out.yaw.round()));
        assert!(out.stamina < 1.0);
        // freelooking 60 degrees off, the release eases the look back a quarter a tick, not in one snap
        let fly = Input { zza: 0.98, forward_key: true, ..Default::default() };
        assert!(c.tick(&s, &Input { freelook: true, yaw: out.yaw + 60.0, ..fly.clone() }, &w).look.is_none());
        let a = c.tick(&s, &Input { yaw: out.yaw, ..fly.clone() }, &w);
        assert!((wrap(a.look.unwrap().0 - a.yaw) - 45.0).abs() < 0.5, "{a:?}");
        let b = c.tick(&s, &Input { yaw: out.yaw, ..fly }, &w);
        assert!((wrap(b.look.unwrap().0 - b.yaw) - 33.75).abs() < 0.5, "{b:?}");
    }

    #[test]
    fn land_water_and_flight_match_the_species_seats_and_controls() {
        let dry = Flat { water_below: -100 };
        let lake = Flat { water_below: 70 };
        let land = ground([0.5, 64.0, 0.5]);
        let mut swim = ground([0.5, 66.0, 0.5]);
        swim.in_water = true;
        swim.under_water = true;
        for (species, seats, target) in [
            ("mudsdale", 1, Style::Land),
            ("lapras", 1, Style::Liquid),
            ("corviknight", 2, Style::Air),
        ] {
            let mut c = Controller::new(props(species, "").unwrap(), 0.0);
            assert_eq!(c.props.seats, seats);
            assert_eq!(c.props.locs.iter().flatten().count(), seats);
            assert!(c.mount(&land, &dry, 1.0), "{species}");
            assert_eq!(c.ctx.as_ref().unwrap().style, Style::Land);
            let v = if target == Style::Liquid { c.veh(&swim, &lake) } else { c.veh(&land, &dry) };
            c.age += 9;
            assert!(c.tick_transition(&v, true, true, false));
            assert_eq!(c.ctx.as_ref().unwrap().style, Style::Land);
            c.age += 1;
            assert!(c.tick_transition(&v, true, true, false));
            assert_eq!(c.ctx.as_ref().unwrap().style, target);
            c.age += 10;
            let grounded = c.veh(&land, &dry);
            assert!(c.tick_transition(&grounded, true, false, false));
            assert_eq!(c.ctx.as_ref().unwrap().style, Style::Land);
        }
    }

    #[test]
    fn swimmer_in_water() {
        let w = Flat { water_below: 70 };
        let sp = c_species_with(Style::Liquid);
        let mut c = Controller::new(props(&sp, "").unwrap(), 0.0);
        let mut s = ground([0.5, 66.0, 0.5]);
        s.on_ground = false;
        s.in_water = true;
        s.under_water = true;
        assert!(c.mount(&s, &w, 1.0), "{sp}");
        assert_eq!(c.ctx.as_ref().unwrap().style, Style::Liquid);
        let mut out = Out::default();
        for _ in 0..40 {
            out = c.tick(&s, &Input { zza: 0.98, forward_key: true, eye_in_water: true, ..Default::default() }, &w);
            assert!(out.delta.iter().all(|x| x.is_finite()), "{out:?}");
        }
        assert!(hdist(out.delta) > 0.01, "{sp} {out:?}");
    }

    #[test]
    fn collision_hurts_a_gliding_jet() {
        let sp = data_species().into_iter().find(|s| props(s, "").is_some_and(|p| p.styles.get(&Style::Air).is_some_and(|a| a.key == super::super::props::Key::Jet))).unwrap();
        let w = Flat { water_below: -100 };
        let mut c = Controller::new(props(&sp, "").unwrap(), 0.0);
        let mut s = ground([0.5, 80.0, 0.5]);
        s.on_ground = false;
        assert!(c.mount(&s, &w, 1.0) || c.ctx.is_some());
        if c.ctx.as_ref().unwrap().style != Style::Air {
            return;
        }
        c.delta = [0.0, 0.0, 1.5];
        s.h_col = true;
        s.blocked = [false, false, true];
        let out = c.tick(&s, &Input::default(), &w);
        assert!(out.hurt.is_some_and(|d| d >= 10.0), "{sp} {out:?}");
    }

    fn data_species() -> Vec<String> {
        let v: serde_json::Value = serde_json::from_str(super::super::data::DATA).unwrap();
        v["species"].as_object().unwrap().keys().cloned().collect()
    }

    fn c_species_with(style: Style) -> String {
        data_species().into_iter().find(|s| props(s, "").is_some_and(|p| p.rideable() && p.styles.contains_key(&style) && p.styles.len() == 1)).unwrap()
    }
}
