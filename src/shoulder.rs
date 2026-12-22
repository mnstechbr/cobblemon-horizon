//! Shoulder mounting (PokemonEntity.tryMountingShoulder, ShoulderedState, PlayerPartyStore's shoulder validation,
//! PokemonOnShoulderRenderer). The interact wheel's shoulder button hops a shoulder-mountable party Pokémon at its
//! player; half a second later it sits on the free shoulder (left first) and its entity goes. Cobblemon keeps
//! shoulder Pokémon on through damage, falls and water (PlayerMixin cancels removeEntitiesOnShoulder): it leaves when
//! sent out with the send key, when it is no longer in the party or mountable, or when the player dies or spectates.
//! The shoulders live in a player attachment (the vanilla shoulder NBT's role), mirrored on the player's entity for
//! the watchers' clients, which draw it in its SHOULDER_LEFT / SHOULDER_RIGHT pose on the player's body.
//! shortcut: ShoulderEffect is not ported; no 1.8.4 species declares shoulderEffects.
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Instant;

use mod_api::{AttachmentCodec, AttachmentType, ClientHost, Compound, EquipmentSlot, Holder, HumanoidPart, ServerHost, Tag};

use crate::party::{self, sendout, Pokemon};

/// tryMountingShoulder's `after(seconds = 0.5F)`.
const HOP_TICKS: u32 = 10;
/// PokemonOnShoulderRenderer.ARMOR_HEIGHT_OFFSET.
const ARMOR_HEIGHT_OFFSET: f32 = 1.0 / 16.0;
const SIDES: [&str; 2] = ["l", "r"];

/// Saved shoulders: "l" and "r" â†’ `uuid|species|aspect,aspect|held item`.
static SAVED: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "shoulders",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: false,
    sync: false,
};

/// The same on the player's entity, plus the armour id so each viewer can apply their own exclusions.
static VIEW: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "shoulder_view",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: false,
    sync: true,
};

struct Hop {
    player: u128,
    entity: u32,
    uuid: String,
    ticks: u32,
}

static JOBS: Mutex<Vec<(u128, u32)>> = Mutex::new(vec![]);
static HOPS: Mutex<Vec<Hop>> = Mutex::new(vec![]);

/// PokemonEntity.tryMountingShoulder holds a lock only during the hop.
pub(crate) fn mounting(player: u128, entity: u32, uuid: &str) -> bool {
    HOPS.lock().unwrap().iter().any(|h| h.player == player && h.entity == entity && h.uuid == uuid)
}

/// Online players with something on a shoulder.
static WATCHED: Mutex<Option<HashSet<u128>>> = Mutex::new(None);

/// The wheel's shoulder button (InteractPokemonHandler SHOULDER).
pub fn request_mount(player: u128, entity: u32) {
    JOBS.lock().unwrap().push((player, entity));
}

fn line(p: &Pokemon) -> String {
    let aspects = p.all_aspects();
    format!("{}|{}|{}|{}", p.uuid, p.species, aspects.join(","), p.held_item)
}

fn get(c: &Compound, side: &str) -> Option<String> {
    match c.get(&side.into()) {
        Some(Tag::String(s)) => Some(s.to_string_lossy().to_string()).filter(|s| !s.is_empty()),
        _ => None,
    }
}

fn saved(host: &mut dyn ServerHost, player: u128) -> Compound {
    SAVED.get_existing(host, Holder::Player(player)).ok().flatten().unwrap_or_default()
}

fn chest_armour(id: &str, tagged: Option<bool>) -> bool {
    tagged.unwrap_or_else(|| matches!(id,
        "minecraft:leather_chestplate" | "minecraft:copper_chestplate" | "minecraft:chainmail_chestplate"
        | "minecraft:golden_chestplate" | "minecraft:iron_chestplate" | "minecraft:diamond_chestplate"
        | "minecraft:netherite_chestplate"))
}

fn armour_offset(id: &str, excluded: &[String]) -> f32 {
    if excluded.iter().any(|s| s == id || Some(s.as_str()) == id.strip_prefix("minecraft:")) {
        0.0
    } else {
        ARMOR_HEIGHT_OFFSET
    }
}

#[test]
fn shoulder_height_respects_chest_tag_and_viewer_exclusions() {
    assert!(!chest_armour("minecraft:elytra", None));
    assert!(!chest_armour("other:backpack", None));
    assert!(chest_armour("minecraft:copper_chestplate", None));
    assert!(!chest_armour("minecraft:iron_chestplate", Some(false)));
    assert!(chest_armour("other:vest", Some(true)));
    assert_eq!(armour_offset("other:vest", &[]), 1.0 / 16.0);
    assert_eq!(armour_offset("other:vest", &["other:vest".into()]), 0.0);
    assert_eq!(armour_offset("minecraft:iron_chestplate", &["iron_chestplate".into()]), 0.0);
}

/// Saves the shoulders and mirrors them on the player's entity.
fn store(host: &mut dyn ServerHost, player: u128, c: Compound) {
    if let Err(e) = SAVED.set(host, Holder::Player(player), c.clone()) {
        eprintln!("[cobblemon] shoulders not saved: {e:?}");
    }
    let Some(p) = host.player(player) else { return };
    let has = SIDES.iter().any(|s| get(&c, s).is_some());
    let mut view = c;
    if has {
        if let Some(stack) = host.living(p.entity()).and_then(|l| l.equipment(&*host, EquipmentSlot::Chest)) {
            let id = stack.item().id(&*host);
            let tags = host.tags();
            let tagged = mod_api::Identifier::parse("minecraft:chest_armor").ok()
                .and_then(|key| tags.key(&key)).and_then(|k| tags.is_in_tag(stack.item(), k));
            if chest_armour(&id, tagged) {
                view.insert("armor_id".into(), Tag::String(id.as_str().into()));
            }
        }
    }
    if let Err(e) = VIEW.set(host, Holder::Entity(p.entity().id()), view) {
        eprintln!("[cobblemon] shoulder view not saved: {e:?}");
    }
    let mut w = WATCHED.lock().unwrap();
    let w = w.get_or_insert_default();
    if has { w.insert(player); } else { w.remove(&player); }
}

pub fn logged_in(host: &mut dyn ServerHost, player: u128) {
    let c = saved(host, player);
    if SIDES.iter().any(|s| get(&c, s).is_some()) {
        store(host, player, c);
    }
}

pub fn logged_out(player: u128) {
    WATCHED.lock().unwrap().get_or_insert_default().remove(&player);
}

/// The party uuids sitting on this player's shoulders.
pub fn on_shoulders(host: &mut dyn ServerHost, player: u128) -> Vec<String> {
    let c = saved(host, player);
    SIDES.iter().filter_map(|s| get(&c, s)).filter_map(|l| l.split('|').next().map(String::from)).collect()
}

static T: Mutex<u32> = Mutex::new(0);

/// A Pokémon was sent out: validate shoulders on the next tick, so a shouldered one leaves at once.
pub fn recheck() {
    let mut t = T.lock().unwrap();
    *t = *t / 20 * 20 + 19;
}

pub fn tick(host: &mut dyn ServerHost) {
    // tryMountingShoulder: hop towards the player.
    for (player, entity) in std::mem::take(&mut *JOBS.lock().unwrap()) {
        let Some(uuid) = sendout::owner_of(player, entity) else { continue };
        if crate::battle::wild::in_battle(player) || HOPS.lock().unwrap().iter().any(|h| h.entity == entity) {
            continue;
        }
        let Some(mon) = party::load(host, player).into_iter().find(|p| p.uuid == uuid) else { continue };
        let room = SIDES.iter().any(|s| get(&saved(host, player), s).is_none());
        if !crate::cosmetics::shoulder_mountable(&mon) || !room {
            continue;
        }
        let (Some(p), Some(e)) = (host.player(player), host.entity(entity)) else { continue };
        let (Some(at), Some(pos)) = (p.entity().position(&*host), e.position(&*host)) else { continue };
        // dirToPlayer: towards the eyes, y dropped (multiply(1, 0, 1)), times 0.8, plus 0.5 up.
        let (dx, dz) = (at[0] - pos[0], at[2] - pos[2]);
        let n = (dx * dx + dz * dz).sqrt().max(1e-6);
        e.set_velocity(host, [dx / n * 0.8, 0.5, dz / n * 0.8]);
        HOPS.lock().unwrap().push(Hop { player, entity, uuid, ticks: 0 });
    }
    // after 0.5 s: onto the free shoulder, the entity goes.
    let hops = std::mem::take(&mut *HOPS.lock().unwrap());
    let mut keep = vec![];
    for mut h in hops {
        h.ticks += 1;
        if h.ticks < HOP_TICKS {
            keep.push(h);
            continue;
        }
        let alive = host.entity(h.entity).and_then(|e| host.living(e)).and_then(|l| l.alive(&*host)) == Some(true);
        if !alive || sendout::owner_of(h.player, h.entity).as_deref() != Some(h.uuid.as_str()) {
            continue;
        }
        let mut c = saved(host, h.player);
        let Some(side) = SIDES.iter().find(|s| get(&c, s).is_none()) else { continue };
        let Some(mon) = party::load(host, h.player).into_iter().find(|p| p.uuid == h.uuid) else { continue };
        c.insert((*side).into(), Tag::String(line(&mon).as_str().into()));
        store(host, h.player, c);
        if let Some(e) = host.entity(h.entity) {
            e.play_sound(host, "minecraft:entity.item.pickup", 0.7, 1.4);
            e.discard(host); // gone first, so the recall below plays no recall sound
        }
        sendout::recall(host, h.player, &h.uuid);
    }
    HOPS.lock().unwrap().extend(keep);

    // PlayerPartyStore.onTick's shoulder validation, once a second (and on the tick after a send-out).
    let due = { let mut t = T.lock().unwrap(); *t += 1; *t % 20 == 0 };
    if !due {
        return;
    }
    let players: Vec<u128> = WATCHED.lock().unwrap().get_or_insert_default().iter().copied().collect();
    for player in players {
        let Some(p) = host.player(player) else { continue };
        let gone = p.is_spectator(&*host) == Some(true)
            || host.living(p.entity()).and_then(|l| l.alive(&*host)) == Some(false);
        let party = party::load(host, player);
        let out = sendout::out_uuids(player);
        let old = saved(host, player);
        let mut c = Compound::new();
        for side in SIDES {
            let Some(l) = get(&old, side) else { continue };
            let uuid = l.split('|').next().unwrap_or("");
            // still in the party, not sent out, still mountable (and updateShoulderNbt refreshes its look)
            let Some(mon) = party.iter().find(|m| m.uuid == uuid) else { continue };
            if gone || out.iter().any(|u| u == uuid) || !crate::cosmetics::shoulder_mountable(mon) {
                continue;
            }
            c.insert(side.into(), Tag::String(line(mon).as_str().into()));
        }
        store(host, player, c);
    }
}

// ---- client: PokemonOnShoulderRenderer -------------------------------------------------------------------------

#[derive(Default)]
struct Seen {
    /// Player entity id â†’ (last drawn, its shoulder view).
    players: HashMap<u32, (Instant, Option<Compound>)>,
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

fn seen<R>(f: impl FnOnce(&mut Seen) -> R) -> R {
    f(SEEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

pub fn client_tick(host: &mut dyn ClientHost) {
    let ids: Vec<u32> = seen(|s| {
        s.players.retain(|_, (t, _)| t.elapsed().as_secs() < 5);
        s.players.keys().copied().collect()
    });
    for id in ids {
        let c = VIEW.get_existing(host.attachments(), Holder::Entity(id)).ok().flatten();
        seen(|s| if let Some(e) = s.players.get_mut(&id) { e.1 = c });
    }
}

/// Hooks::render_player_post: each shoulder's Pokémon on the body, as PokemonOnShoulderRenderer places it.
pub fn render_player(ev: &mut mod_api::RenderPlayerPostEvent<'_>) {
    let id = ev.player.id;
    let view = seen(|s| {
        let e = s.players.entry(id).or_insert_with(|| (Instant::now(), None));
        e.0 = Instant::now();
        e.1.clone()
    });
    let Some(view) = view else { return };
    let body = ev.parts.and_then(|p| p.parts.iter().flatten().find(|x| x.part == HumanoidPart::Body).map(|x| x.pose));
    let armour_offset = get(&view, "armor_id").map_or(0.0, |id|
        armour_offset(&id, &crate::config::get().shoulderMountArmorOffsetBlacklist));
    for (side, left) in [("l", true), ("r", false)] {
        let Some(l) = get(&view, side) else { continue };
        let f: Vec<&str> = l.splitn(4, '|').collect();
        let (species, aspects, held) = (f.get(1).copied().unwrap_or(""), f.get(2).copied().unwrap_or(""), f.get(3).copied().unwrap_or(""));
        let aspects: Vec<String> = aspects.split(',').filter(|a| !a.is_empty()).map(String::from).collect();
        let (scale, width) = crate::aspects::form(species, &aspects).map_or((1.0, 0.5), |f| (f.base_scale, f.hitbox[0]));
        let height_offset = -1.5 * scale;
        let width_offset = width / 2.0 - 0.7;
        let d = &mut *ev.draw;
        d.push();
        // LivingEntityRenderer's model space for a player: PlayerRenderer.scale 0.9375, scale(-1, -1, 1) (the frame
        // is already turned with the body), down 1.501.
        d.scale([0.9375; 3]);
        d.scale([1.0, -1.0, -1.0]);
        d.translate([0.0, -1.501, 0.0]);
        // parentModel.body.translateAndRotate
        if let Some(b) = body {
            d.translate([b.x / 16.0, b.y / 16.0, b.z / 16.0]);
            d.rotate_about([0.0, 0.0, 1.0], b.z_rot.to_degrees(), [0.0; 3]);
            d.rotate_about([0.0, 1.0, 0.0], b.y_rot.to_degrees(), [0.0; 3]);
            d.rotate_about([1.0, 0.0, 0.0], b.x_rot.to_degrees(), [0.0; 3]);
        }
        d.translate([if left { -width_offset } else { width_offset }, height_offset - armour_offset, 0.0]);
        d.scale([scale; 3]);
        // the translate(0, 1.5, 0) is the model's 24-texel root offset in render.rs
        let types: &[&str] = if left { &["SHOULDER_LEFT"] } else { &["SHOULDER_RIGHT"] };
        crate::render::draw_floating(d, species, &aspects, types, ev.player.age, held);
        d.pop();
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("shoulder::JOBS", JOBS.lock().map_or(0, |g| g.len())));
    out.push(("shoulder::HOPS", HOPS.lock().map_or(0, |g| g.len())));
    out.push(("shoulder::WATCHED", WATCHED.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
}
