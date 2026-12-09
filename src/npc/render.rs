//! The NPC's look (NPCRenderer / VaryingModelRepository for NPCs): the server publishes the class's resource
//! identifier, the aspects, the battle flag and the last animation played in a synced attachment; the client picks
//! the variation of assets/<ns>/bedrock/npcs/variations, the model, the texture and the poser's idle or battle
//! animation, head look and blink, and plays win/lose/send_out/recall when told.
//! shortcut: engine-blocked: "variable" (player skin) textures draw the default trainer texture, and posers are read for their
//! bedrock animations only; upgrade with skin loading and render.rs's full poser.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use mod_api::{
    AttachmentCodec, AttachmentType, BlockEntityDrawContext, ClientHost, ClientReloadContext, ClientReloadListener, Compound, EntityRenderState,
    EntityRenderer, Holder, ModelPart, ReloadApply, ReloadResourceError, ServerHost, Tag,
};
use serde_json::Value;

use crate::render::{load_animation, load_model, Animation, Paths};

static LOOK: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "npc_look",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: false,
    sync: true,
};

const DEFAULT_TEXTURE: &str = "cobblemon:entity/npcs/standard/trainer";

fn look(host: &mut dyn ServerHost, entity: u32) -> Compound {
    LOOK.get_existing(host, Holder::Entity(entity)).ok().flatten().unwrap_or_default()
}

fn set(host: &mut dyn ServerHost, entity: u32, c: Compound) {
    if let Err(e) = LOOK.set(host, Holder::Entity(entity), c) {
        eprintln!("[cobblemon] npc look not saved: {e:?}");
    }
}

pub fn publish(host: &mut dyn ServerHost, entity: u32, resource: &str, aspects: &[String], scale: f32) {
    let mut c = look(host, entity);
    c.insert("r".into(), Tag::String(resource.into()));
    c.insert("a".into(), Tag::String(aspects.join(",").as_str().into()));
    c.insert("s".into(), Tag::Float(scale.to_bits()));
    set(host, entity, c);
}

pub fn set_battle(host: &mut dyn ServerHost, entity: u32, battling: bool) {
    let mut c = look(host, entity);
    c.insert("b".into(), Tag::Byte(battling as i8));
    set(host, entity, c);
}

/// PlayPosableAnimationPacket: the poser's named animation, once.
pub fn play_animation(host: &mut dyn ServerHost, entity: u32, name: &str) {
    let mut c = look(host, entity);
    let n = match c.get(&"c".into()) { Some(Tag::Int(n)) => *n, _ => 0 };
    c.insert("n".into(), Tag::String(name.into()));
    c.insert("c".into(), Tag::Int(n.wrapping_add(1)));
    set(host, entity, c);
}

// ---- client: assets ----

struct Variation {
    aspects: Vec<String>,
    model: Option<String>,
    texture: Option<String>,
    poser: Option<String>,
}

struct Model {
    part: Mutex<ModelPart>,
    paths: Paths,
}

#[derive(Default)]
struct Poser {
    idle: Option<Arc<Animation>>,
    battle: Option<Arc<Animation>>,
    blink: Option<Arc<Animation>>,
    named: HashMap<String, Arc<Animation>>,
    /// portraitScale / portraitTranslation.
    frames: crate::render::Frames,
}

struct Loaded {
    variations: HashMap<String, Vec<Variation>>,
    models: HashMap<String, Arc<Model>>,
    posers: HashMap<String, Arc<Poser>>,
}

static LOADED: RwLock<Option<Arc<Loaded>>> = RwLock::new(None);

fn base(id: &str) -> String {
    id.rsplit(['/', ':']).next().unwrap_or(id).to_string()
}

/// `cobblemon:textures/npcs/x.png` -> `cobblemon:entity/npcs/x`.
fn sprite(t: &str) -> Option<String> {
    let (ns, path) = t.split_once(':')?;
    Some(format!("{ns}:entity/{}", path.strip_prefix("textures/")?.strip_suffix(".png")?))
}

/// The two quoted words of `q.bedrock('group', 'name', ...)`-like poser strings.
fn bedrock_args(s: &str, call: &str) -> Option<(String, String)> {
    let rest = &s[s.find(&format!("{call}("))? + call.len() + 1..];
    let mut words = rest.split('\'').skip(1).step_by(2);
    Some((words.next()?.to_string(), words.next()?.to_string()))
}

pub struct Listener;

impl ClientReloadListener for Listener {
    fn prepare(&self, cx: &ClientReloadContext) -> Result<Box<dyn ReloadApply>, ReloadResourceError> {
        let json = |id: &mod_api::Identifier| cx.read(id).and_then(|b| serde_json::from_slice::<Value>(b).ok());
        let mut by_kind: HashMap<String, Vec<&mod_api::Identifier>> = HashMap::new();
        for id in cx.list() {
            by_kind.entry(id.path().split('/').next().unwrap_or("").to_string()).or_default().push(id);
        }
        let ids = |k: &str| by_kind.get(k).cloned().unwrap_or_default();
        let mut resolvers: HashMap<String, Vec<(i64, Value)>> = HashMap::new();
        for id in ids("variations") {
            let Some(v) = json(id) else { continue };
            let Some(name) = v["name"].as_str().map(String::from) else { continue };
            resolvers.entry(name).or_default().push((v["order"].as_i64().unwrap_or(0), v));
        }
        let mut variations = HashMap::new();
        for (name, mut rs) in resolvers {
            rs.sort_by_key(|r| r.0);
            let list: Vec<Variation> = rs
                .iter()
                .flat_map(|r| r.1["variations"].as_array().cloned().unwrap_or_default())
                .map(|v| Variation {
                    aspects: v["aspects"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect(),
                    model: v["model"].as_str().map(base),
                    texture: v["texture"].as_str().map(|t| sprite(t).unwrap_or_else(|| DEFAULT_TEXTURE.into())),
                    poser: v["poser"].as_str().map(base),
                })
                .collect();
            variations.insert(name, list);
        }
        let mut models = HashMap::new();
        for id in ids("models") {
            let name = base(id.path()).trim_end_matches(".json").to_string();
            match json(id).ok_or("unreadable".to_string()).and_then(|g| load_model(&g)) {
                Ok((part, paths)) => {
                    models.insert(name, Arc::new(Model { part: Mutex::new(part), paths }));
                }
                Err(e) => eprintln!("[cobblemon] npc model {name}: {e}"),
            }
        }
        let groups: HashMap<String, Value> =
            ids("animations").into_iter().filter_map(|id| Some((base(id.path()).trim_end_matches(".animation.json").to_string(), json(id)?))).collect();
        let anim = |(g, n): (String, String)| groups.get(&g)?["animations"].get(format!("animation.{g}.{n}")).map(|a| Arc::new(load_animation(a)));
        let mut posers = HashMap::new();
        for id in ids("posers") {
            let Some(p) = json(id) else { continue };
            let mut poser = Poser { frames: crate::render::Frames::read(&p), ..Default::default() };
            for (name, pose) in p["poses"].as_object().into_iter().flatten() {
                let a = pose["animations"].as_array().into_iter().flatten().filter_map(Value::as_str).find_map(|s| bedrock_args(s, "q.bedrock")).and_then(&anim);
                if name.contains("battle") { poser.battle = a } else { poser.idle = a }
                if let Some(q) = pose["quirks"].as_array().into_iter().flatten().filter_map(Value::as_str).find_map(|s| bedrock_args(s, "q.bedrock_quirk")) {
                    poser.blink = anim(q);
                }
            }
            for (name, s) in p["animations"].as_object().into_iter().flatten() {
                if let Some(a) = s.as_str().and_then(|s| bedrock_args(s, "q.bedrock_primary")).and_then(&anim) {
                    poser.named.insert(name.clone(), a);
                }
            }
            posers.insert(base(id.path()).trim_end_matches(".json").to_string(), Arc::new(poser));
        }
        eprintln!("[cobblemon] NPC assets: {} resources, {} models, {} posers", variations.len(), models.len(), posers.len());
        let out = Loaded { variations, models, posers };
        Ok(<dyn ReloadApply>::new(move || *LOADED.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(out))))
    }
}

// ---- client: entity state ----

#[derive(Clone, Default)]
struct Info {
    resource: String,
    aspects: Vec<String>,
    battle: bool,
    scale: f32,
    anim: Option<(String, i32)>,
}

struct Ent {
    info: Option<Info>,
    seen: Instant,
    /// The last animation counter seen and when its animation started (seconds of age).
    played: Option<(i32, String, f64)>,
    next_blink: f64,
    blink_at: Option<f64>,
}

static ENTS: Mutex<Option<HashMap<u32, Ent>>> = Mutex::new(None);

fn ents<R>(f: impl FnOnce(&mut HashMap<u32, Ent>) -> R) -> R {
    f(ENTS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new))
}

/// Client tick: reads the look of the NPCs drawn lately.
pub fn client_tick(host: &mut dyn ClientHost) {
    let ids: Vec<u32> = ents(|m| {
        m.retain(|_, e| e.seen.elapsed().as_secs() < 5);
        m.keys().copied().collect()
    });
    for id in ids {
        let Some(c) = LOOK.get_existing(host.attachments(), Holder::Entity(id)).ok().flatten() else { continue };
        let s = |k: &str| match c.get(&k.into()) { Some(Tag::String(s)) => s.to_string_lossy().to_string(), _ => String::new() };
        let info = Info {
            resource: s("r"),
            aspects: s("a").split(',').filter(|a| !a.is_empty()).map(String::from).collect(),
            battle: matches!(c.get(&"b".into()), Some(Tag::Byte(1))),
            scale: match c.get(&"s".into()) { Some(Tag::Float(f)) => f32::from_bits(*f), _ => 0.9375 },
            anim: match c.get(&"c".into()) { Some(Tag::Int(n)) => Some((s("n"), *n)), _ => None },
        };
        ents(|m| if let Some(e) = m.get_mut(&id) { e.info = Some(info) });
    }
}

// ---- client: renderer ----

/// drawPosablePortrait requests for NPC models (resource, aspects, place), drawn by the next screen NPC entity, as
/// render.rs does for Pokémon.
static GUI: Mutex<Vec<(String, Vec<String>, crate::render::GuiPlace, Instant)>> = Mutex::new(Vec::new());

fn take_gui() -> Option<(String, Vec<String>, crate::render::GuiPlace)> {
    let mut q = GUI.lock().unwrap_or_else(|e| e.into_inner());
    q.retain(|r| r.3.elapsed().as_millis() < 250);
    (!q.is_empty()).then(|| q.remove(0)).map(|r| (r.0, r.1, r.2))
}

/// drawPosablePortrait for an NPC class `resource` with `aspects`.
pub(crate) fn gui_npc(d: &mut dyn mod_api::DrawContext, resource: &str, aspects: &[String], place: crate::render::GuiPlace) {
    let c = place.clip;
    GUI.lock().unwrap_or_else(|e| e.into_inner()).push((resource.to_string(), aspects.to_vec(), place, Instant::now()));
    let view = mod_api::GuiEntityView::new(c, 1.0, -0.425, mod_api::GuiEntityLook::Turned { yaw: 0.0, pitch: 0.0 });
    if d.entity(&mod_api::GuiEntity::Kind { kind: super::KIND.to_string(), data: Compound::new() }, view).is_err() {
        GUI.lock().unwrap_or_else(|e| e.into_inner()).pop();
    }
}

/// An NPC entity's class and aspects, as last synced.
pub(crate) fn look_of(id: u32) -> Option<(String, Vec<String>)> {
    ents(|m| m.get(&id).and_then(|e| e.info.as_ref()).map(|i| (i.resource.clone(), i.aspects.clone())))
}

pub struct Renderer;

impl EntityRenderer for Renderer {
    fn submit(&self, e: &EntityRenderState, draw: &mut dyn BlockEntityDrawContext) -> Result<(), String> {
        let Some(all) = LOADED.read().map_err(|_| "npc models lock poisoned")?.clone() else { return Ok(()) };
        let gui = if e.age <= 1.0 { take_gui() } else { None };
        let now = if gui.is_some() { crate::render::GUI_CLOCK.get_or_init(Instant::now).elapsed().as_secs_f64() } else { e.age as f64 / 20.0 };
        let (info, primary, blink) = ents(|m| {
            let st = m.entry(e.id).or_insert_with(|| Ent { info: None, seen: Instant::now(), played: None, next_blink: now + 3.0, blink_at: None });
            st.seen = Instant::now();
            let info = st.info.clone().unwrap_or_default();
            // A new animation counter starts its animation; the first one seen is history.
            if let Some((name, n)) = &info.anim {
                let last = st.played.as_ref().map(|p| p.0);
                if last != Some(*n) {
                    st.played = Some((*n, name.clone(), if last.is_some() { now } else { f64::NEG_INFINITY }));
                }
            }
            if now >= st.next_blink {
                st.blink_at = Some(now);
                st.next_blink = now + 2.0 + crate::party::rand(4000) as f64 / 1000.0;
            }
            (info, st.played.clone(), st.blink_at)
        });
        let info = match &gui { Some((resource, aspects, _)) => Info { resource: resource.clone(), aspects: aspects.clone(), ..Default::default() }, None => info };
        // The variations whose aspects are all present, in order; the last naming each part wins.
        let resource = if all.variations.contains_key(&info.resource) { info.resource.as_str() } else { super::KIND };
        let (mut model, mut texture, mut poser) = (None, None, None);
        for v in all.variations.get(resource).into_iter().flatten().filter(|v| v.aspects.iter().all(|a| info.aspects.contains(a))) {
            model = v.model.clone().or(model);
            texture = v.texture.clone().or(texture);
            poser = v.poser.clone().or(poser);
        }
        let Some(model) = model.and_then(|m| all.models.get(&m).cloned()) else { return Ok(()) };
        let poser = poser.and_then(|p| all.posers.get(&p).cloned()).unwrap_or_default();
        let texture = texture.unwrap_or_else(|| DEFAULT_TEXTURE.into());
        let l = e.living.as_ref();
        let mut m = model.part.lock().map_err(|_| "npc model lock poisoned".to_string())?;
        let paths = &model.paths;
        m.reset_all_poses();
        if let Some(a) = if info.battle { poser.battle.as_ref().or(poser.idle.as_ref()) } else { poser.idle.as_ref() } {
            a.apply(&mut m, paths, now, 1.0);
        }
        // q.look('head') with JsonPose's default limits.
        if let (Some(l), Some(p)) = (l, paths.get("head").and_then(|path| path.iter().try_fold(&mut *m, |p, n| p.get_child_mut(n)))) {
            p.x_rot += l.x_rot.clamp(-45.0, 70.0).to_radians();
            p.y_rot += l.y_rot.clamp(-45.0, 45.0).to_radians();
        }
        if let (Some(at), Some(b)) = (blink, poser.blink.as_ref()) {
            if now - at < b.length {
                b.apply(&mut m, paths, now - at, 1.0);
            }
        }
        if let Some((_, name, start)) = primary {
            if let Some(a) = poser.named.get(&name).filter(|a| now - start < a.length) {
                a.apply(&mut m, paths, now - start, 1.0);
            }
        }
        let body = l.map_or(e.yaw, |l| l.body_rot);
        let tint = if l.is_some_and(|l| l.has_red_overlay) { 0xFF9999 } else { 0xFFFFFF };
        draw.push();
        if let Some((_, _, p)) = &gui {
            crate::render::gui_place(draw, p, &poser.frames, 1.0);
        } else {
            draw.rotate_about([0.0, 1.0, 0.0], -body, [0.0; 3]);
            // The entity's own minecraft:scale (hitbox) times the class's modelScale.
            let model_scale = if info.scale > 0.0 { info.scale } else { 0.9375 };
            draw.scale([model_scale * l.map_or(1.0, |l| l.scale) / (1.8 / 1.95); 3]);
            draw.scale([1.0, -1.0, -1.0]);
            draw.translate([0.0, -1.501, 0.0]);
        }
        let ok = draw.model_part(&m, &texture, tint);
        draw.pop();
        if ok { Ok(()) } else { Err(format!("unknown sprite {texture}")) }
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("npc::render::ENTS", ENTS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("npc::render::GUI", GUI.lock().map_or(0, |g| g.len())));
}
