//! Cobblemon's editing and dev commands: abandonmultiteam (AbandonMultiTeam), bedrockparticle
//! (BedrockParticleCommand), npcedit (NPCEditCommand), behaviouredit (BehaviourEditCommand), applyplayertexture
//! (ApplyPlayerTextureCommand) and testcommand (TestCommand), with BehaviourEditingTracker and the server side of
//! the editor packets (OpenNPCEditorPacket, CloseNPCEditorPacket, OpenBehaviourEditorPacket, SaveNPCHandler,
//! SetEntityBehaviourHandler) and the npc_editor item. The screens are in editor.rs. Same names, permission levels,
//! arguments and lines. The NPC brain (npc/brain.rs) runs an NPC's saved behaviours.
//! A Pokémon's saved behaviours (behavioursAreCustom) gate its hand-ported brain's tasks by preset (ai/mod.rs `on`).
//! The Pokémon presets' onAdd/onRemove scripts run as the brain's set-up (floats, pokemon_bee's LEAVES malus,
//! pokemon_gets_mad_at_thrower's hit_by_pokeball callback, ai/mod.rs).
use std::sync::Mutex;

use mod_api::{
    AttachmentCodec, AttachmentType, CommandArgument, CommandArgumentValue as Arg, CommandInvocation, CommandSource, Compound, EntityInteractEvent, Holder,
    HostSide, IPayloadContext, IPayloadHandler, InteractionResult, PayloadBytes, PayloadHandleError, PayloadId, ServerHost, Tag, Text,
};
use serde_json::{json, Map, Value};

use super::{red, tr, Done};
use crate::npc::molang::Val;

pub const NAMES: [&str; 7] = ["abandonmultiteam", "abandonmultibattleteam", "bedrockparticle", "npcedit", "behaviouredit", "applyplayertexture", "testcommand"];

/// S→C OpenNPCEditorPacket: [`npc_dto`]'s JSON.
pub const OPEN_NPC: &str = "cobblemon:open_npc_editor";
/// S→C CloseNPCEditorPacket (`{}`), or closeContainer (`{"any": true}`: whichever editor is open).
pub const CLOSE_NPC: &str = "cobblemon:close_npc_editor";
/// S→C OpenBehaviourEditorPacket: `{"id": entity, "behaviours": [ids]}`.
pub const OPEN_BEHAVIOURS: &str = "cobblemon:open_behaviour_editor";
/// C→S SaveNPCPacket: `{"id": entity, "name", "aspects": [..], "variables": {name: value}}`.
pub const SAVE_NPC: &str = "cobblemon:save_npc";
/// C→S SetEntityBehaviourPacket: `{"id": entity, "behaviours": [ids]}`.
pub const SET_BEHAVIOURS: &str = "cobblemon:set_entity_behaviour";

pub(super) fn register(out: &mut Vec<mod_api::Command>) {
    let usages: &[(&str, u8)] = &[
        // CobblemonPermissions.ABANDON_MULTITEAM is PermissionLevel.NONE.
        ("abandonmultiteam", 0),
        ("abandonmultibattleteam", 0),
        ("bedrockparticle <effect:id> <target:entities>", 2),
        ("bedrockparticle <effect:id> <target:entities> <locator:word>", 2),
        ("bedrockparticle <effect:id> <world:dimension> <pos:vec3>", 2),
        ("npcedit", 2),
        ("behaviouredit", 2),
        ("applyplayertexture <player:word>", 2),
        ("testcommand", 4),
    ];
    for (u, level) in usages {
        out.push(mod_api::Command::op(u, *level));
    }
}

// ---- BehaviourEditingTracker: one entity per player and one player per entity ----

static EDITING: Mutex<Vec<(u128, u32)>> = Mutex::new(vec![]);

fn start_editing(player: u128, entity: u32) {
    let mut e = EDITING.lock().unwrap();
    e.retain(|(p, x)| *p != player && *x != entity);
    e.push((player, entity));
}

fn stop_editing(player: u128) {
    EDITING.lock().unwrap().retain(|(p, _)| *p != player);
}

fn is_editing(player: u128, entity: u32) -> bool {
    EDITING.lock().unwrap().contains(&(player, entity))
}

fn editor_of(entity: u32) -> Option<u128> {
    EDITING.lock().unwrap().iter().find(|(_, e)| *e == entity).map(|(p, _)| *p)
}

// ---- what is saved with the entity ----

/// MoLangScriptingEntity.behaviours (SCRIPTED_BEHAVIOURS), one id per line.
static BEHAVIOURS: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "behaviours",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: false,
    sync: false,
};

/// NPCEntity's player texture (loadTextureFromGameProfileName): the profile name, synced for the renderer.
/// shortcut: engine-blocked: the name is kept, but npc::render draws no player skins yet (no skin download in the SDK); upgrade
/// with skin loading.
static PLAYER_TEXTURE: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "npc_player_texture",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: false,
    sync: true,
};

pub fn behaviours(host: &mut dyn ServerHost, entity: u32) -> Vec<String> {
    match BEHAVIOURS.get_existing(host, Holder::Entity(entity)).ok().flatten().and_then(|c| c.get(&"b".into()).cloned()) {
        Some(Tag::String(s)) => s.to_string_lossy().lines().filter(|l| !l.is_empty()).map(String::from).collect(),
        _ => vec![],
    }
}

/// The saved list when behavioursAreCustom (the editor saved one), else None.
pub fn custom_behaviours(host: &mut dyn ServerHost, entity: u32) -> Option<Vec<String>> {
    let c = BEHAVIOURS.get_existing(host, Holder::Entity(entity)).ok().flatten()?;
    matches!(c.get(&"custom".into()), Some(Tag::Byte(1))).then(|| behaviours(host, entity))
}

/// MoLangScriptingEntity.updateBehaviours: the list replaces the old one (behavioursAreCustom).
fn set_behaviours(host: &mut dyn ServerHost, entity: u32, list: &[String]) {
    let mut c = Compound::new();
    c.insert("b".into(), Tag::String(list.join("\n").as_str().into()));
    c.insert("custom".into(), Tag::Byte(1));
    if let Err(e) = BEHAVIOURS.set(host, Holder::Entity(entity), c) {
        eprintln!("[cobblemon] behaviours not saved: {e:?}");
    }
}

pub(super) fn send(host: &mut dyn ServerHost, player: u128, channel: &str, v: &Value) {
    if let Some(p) = host.player(player) {
        let _ = p.send_payload(host, &PayloadId(channel.into()), PayloadBytes(v.to_string().into_bytes()));
    }
}

fn tell(host: &mut dyn ServerHost, player: u128, t: Text) {
    if let Some(p) = host.player(player) {
        let _ = p.tell(host, t);
    }
}

/// NPCConfigurationDTO(npcEntity), with the entity id (OpenNPCEditorPacket.npcId).
fn npc_dto(host: &mut dyn ServerHost, entity: u32) -> Value {
    let uuid = host.entity(entity).and_then(|e| e.uuid(host)).map(crate::npc::fmt_uuid).unwrap_or_default();
    let custom = custom_behaviours(host, entity);
    crate::npc::with(host, entity, |n| {
        let class = n.class();
        // NPCBrain.configure leaves entity.behaviours = the applied (top-level) behaviours
        let behaviours = custom.unwrap_or_else(|| crate::npc::brain::applied(&class));
        let variables: Map<String, Value> = n.config.lock().unwrap().iter().map(|(k, v)| (k.clone(), Value::String(v.string()))).collect();
        json!({
            "id": entity, "uuid": uuid, "name": n.name, "class": n.class,
            "resourceIdentifier": class["resourceIdentifier"].as_str().unwrap_or(crate::npc::KIND),
            "aspects": n.applied, "behaviours": behaviours,
            "registeredVariables": class["config"].as_array().cloned().unwrap_or_default(),
            "variables": variables,
        })
    })
    .unwrap_or_default()
}

/// NPCEntity.edit: whoever was editing it has their editor closed, and `player` gets it.
fn edit_npc(host: &mut dyn ServerHost, player: u128, entity: u32) {
    if let Some(last) = editor_of(entity) {
        stop_editing(last);
        send(host, last, CLOSE_NPC, &json!({}));
    }
    let dto = npc_dto(host, entity);
    send(host, player, OPEN_NPC, &dto);
    start_editing(player, entity);
}

/// BehaviourEditingTracker.startEditing and OpenBehaviourEditorPacket.
fn edit_behaviours(host: &mut dyn ServerHost, player: u128, entity: u32) {
    start_editing(player, entity);
    let list = behaviours(host, entity);
    send(host, player, OPEN_BEHAVIOURS, &json!({"id": entity, "behaviours": list}));
}

/// The npc_editor ("NPC's Trainer Card") used on an entity by a creative player: an NPC opens the NPC editor
/// (NPCEntity.mobInteract), a Pokémon the behaviour editor (PokemonEntity.mobInteract).
pub fn entity_interact(side: HostSide, ev: &mut EntityInteractEvent<'_>) -> Option<InteractionResult> {
    let HostSide::Server(host) = side else { return None };
    if ev.stack.map(|s| s.item().id(&*host)).as_deref() != Some("cobblemon:npc_editor") {
        return None;
    }
    let player = host.players().acting_player()?;
    if player.is_creative(&*host) != Some(true) {
        return None;
    }
    let entity = u32::try_from(ev.entity).ok()?;
    if crate::npc::is_npc(&*host, entity) {
        edit_npc(host, player.uuid(), entity);
    } else if super::is_pokemon(&*host, entity) {
        edit_behaviours(host, player.uuid(), entity);
    } else {
        return None;
    }
    Some(InteractionResult::Success)
}

pub(super) fn dispatch(host: &mut dyn ServerHost, source: &CommandSource, cmd: &CommandInvocation) -> Option<Done> {
    let me = match source {
        CommandSource::Player { player, .. } => Some(player.clone()),
        _ => None,
    };
    let need_player = || Done(Some(red(Text::translate("permissions.requires.player", vec![]))), false);
    let lits: Vec<&str> = cmd.literals.iter().map(String::as_str).collect();
    let word = |k: &str| match cmd.argument(k) {
        Some(Arg::String(s)) => s.clone(),
        _ => String::new(),
    };
    Some(match lits[..] {
        // AbandonMultiTeam: TeamManager.removeTeamMember for a player source, a success either way.
        ["abandonmultiteam" | "abandonmultibattleteam"] => {
            if let Some(me) = me {
                crate::battle::challenge::leave_team(host, me.uuid());
            }
            Done(None, true)
        }
        ["bedrockparticle", ..] => {
            let effect = match cmd.argument("effect") {
                Some(Arg::Id(id)) => format!("{}:{}", id.namespace(), id.path()),
                Some(Arg::String(s)) => s.clone(),
                _ => return Some(Done(None, false)),
            };
            // execute: the players of the level within 1000 blocks of the target's block position
            let near = |c: [f64; 3]| move |q: [f64; 3]| (0..3).map(|i| (q[i] - c[i].floor()).powi(2)).sum::<f64>() < 1e6;
            match (cmd.argument("target"), cmd.argument("world"), cmd.argument("pos")) {
                (Some(Arg::Entities(list)), ..) => {
                    let locator = match cmd.argument("locator") {
                        Some(Arg::String(l)) => Some(l.clone()),
                        _ => None,
                    };
                    for e in list.clone() {
                        let (Some(pos), Some(level)) = (e.position(&*host), e.level(&*host)) else { continue };
                        match &locator {
                            Some(l) => particle(host, e.id(), pos, level, &effect, l),
                            None => crate::particles::play_at(host, &level, pos, &effect, &near(pos)),
                        }
                    }
                }
                (_, Some(Arg::Dimension(level)), Some(Arg::Vec3(pos))) => {
                    let (level, pos) = (*level, *pos);
                    crate::particles::play_at(host, &level, pos, &effect, &near(pos));
                }
                _ => {}
            }
            Done(None, true)
        }
        ["npcedit"] => {
            let Some(me) = me else { return Some(need_player()) };
            let Some(npc) = super::traced_through(&*host, me.entity(), |h, e| crate::npc::is_npc(h, e.id())) else {
                tell(host, me.uuid(), red(tr("cobblemon.command.npcedit.non_npc", vec![])));
                return Some(Done(None, false));
            };
            edit_npc(host, me.uuid(), npc);
            Done(None, true)
        }
        ["behaviouredit"] => {
            let Some(me) = me else { return Some(need_player()) };
            // The first living entity looked at, then whether it is a MoLangScriptingEntity (an NPC or a Pokémon).
            let target = super::traced_through(&*host, me.entity(), |h, e| h.living(e).is_some())
                .filter(|&e| crate::npc::is_npc(&*host, e) || super::is_pokemon(&*host, e));
            let Some(target) = target else {
                tell(host, me.uuid(), red(tr("cobblemon.command.behaviouredit.non_scriptable", vec![])));
                return Some(Done(None, false));
            };
            if crate::npc::is_npc(&*host, target) {
                edit_npc(host, me.uuid(), target);
            } else {
                edit_behaviours(host, me.uuid(), target);
            }
            Done(None, true)
        }
        ["applyplayertexture"] => {
            let Some(me) = me else { return Some(need_player()) };
            let Some(npc) = super::traced_through(&*host, me.entity(), |h, e| crate::npc::is_npc(h, e.id())) else {
                tell(host, me.uuid(), red(tr("cobblemon.command.npcedit.non_npc", vec![])));
                return Some(Done(None, false));
            };
            let mut c = Compound::new();
            c.insert("name".into(), Tag::String(word("player").as_str().into()));
            if let Err(e) = PLAYER_TEXTURE.set(host, Holder::Entity(npc), c) {
                eprintln!("[cobblemon] npc player texture not saved: {e:?}");
            }
            Done(None, true)
        }
        // TestCommand as 1.8.4 ships it: every party Pokémon at half health and a level 50 standard NPC at the player.
        ["testcommand"] => {
            let Some(me) = me else { return Some(Done(None, true)) };
            let uuid = me.uuid();
            let mut mons = crate::party::load(host, uuid);
            for m in &mut mons {
                m.hp = m.max_hp() / 2;
            }
            crate::party::save(host, uuid, &mons);
            crate::party::sync(host, uuid, &mons);
            let spawn = CommandInvocation::new(
                vec![crate::npc::SPAWN.into()],
                vec![CommandArgument::new("class".into(), Arg::String("standard".into())), CommandArgument::new("level".into(), Arg::Integer(50))],
                cmd.dimension.clone(),
                cmd.position,
            );
            crate::npc::run_command(host, source, &spawn);
            Done(None, true)
        }
        _ => return None,
    })
}

/// BedrockParticleCommand.execute with a locator: every player within 1000 blocks of the entity in its level plays
/// the effect on it (SpawnSnowstormEntityParticlePacket).
fn particle(host: &mut dyn ServerHost, id: u32, pos: [f64; 3], level: mod_api::LevelRef, effect: &str, locator: &str) {
    let block = pos.map(f64::floor);
    let msg = format!("{id} 0 {effect} {locator}");
    for p in host.players().server_players() {
        let near = p.entity().level(&*host).is_some_and(|l| l.dimension() == level.dimension())
            && p.entity().position(&*host).is_some_and(|q| (0..3).map(|i| (q[i] - block[i]).powi(2)).sum::<f64>().sqrt() < 1000.0);
        if near {
            let _ = p.send_payload(host, &PayloadId(crate::particles::PLAY.into()), PayloadBytes(msg.clone().into_bytes()));
        }
    }
}

// ---- C→S editor packets, applied on the server tick ----

static INBOX: Mutex<Vec<(u128, &'static str, Value)>> = Mutex::new(vec![]);

pub struct SaveNpcHandler;

impl IPayloadHandler for SaveNpcHandler {
    fn handle(&self, payload: PayloadBytes, ctx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        if let (Ok(p), Ok(v)) = (ctx.player(), serde_json::from_slice::<Value>(&payload.0)) {
            INBOX.lock().unwrap().push((p.uuid(), SAVE_NPC, v));
        }
        Ok(())
    }
}

pub struct SetBehavioursHandler;

impl IPayloadHandler for SetBehavioursHandler {
    fn handle(&self, payload: PayloadBytes, ctx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        if let (Ok(p), Ok(v)) = (ctx.player(), serde_json::from_slice::<Value>(&payload.0)) {
            INBOX.lock().unwrap().push((p.uuid(), SET_BEHAVIOURS, v));
        }
        Ok(())
    }
}

pub fn tick(host: &mut dyn ServerHost) {
    let inbox = std::mem::take(&mut *INBOX.lock().unwrap());
    for (player, kind, v) in inbox {
        let Some(id) = v["id"].as_u64().and_then(|i| u32::try_from(i).ok()) else { continue };
        if kind == SAVE_NPC {
            save_npc(host, player, id, &v);
        } else {
            set_entity_behaviours(host, player, id, &v);
        }
    }
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect()
}

/// SaveNPCHandler + NPCConfigurationDTO.apply: name, applied aspects and the registered config variables
/// (MoLangVariableType.toMoValue; a NUMBER that does not parse stops the rest, as its toDouble throws).
fn save_npc(host: &mut dyn ServerHost, player: u128, id: u32, v: &Value) {
    if !crate::npc::is_npc(&*host, id) || !is_editing(player, id) {
        return;
    }
    let name = v["name"].as_str().unwrap_or("").to_string();
    if let Some(e) = host.entity(id) {
        let _ = e.set_custom_name(host, Some(Text::literal(name.clone())));
    }
    let aspects = strs(&v["aspects"]);
    let vars = v["variables"].as_object().cloned().unwrap_or_default();
    crate::npc::with(host, id, |n| {
        n.name = name;
        n.applied = aspects;
        let registered = n.class()["config"].as_array().cloned().unwrap_or_default();
        for (k, value) in &vars {
            let Some(var) = registered.iter().find(|r| r["variableName"] == k.as_str()) else { continue };
            let s = value.as_str().unwrap_or("");
            let mo = match var["type"].as_str() {
                Some("TEXT") => Val::Str(s.into()),
                Some("BOOLEAN") => Val::bool(s == "1" || s == "true"),
                _ => match s.trim().parse::<f64>() {
                    Ok(x) => Val::Num(x),
                    Err(_) => return,
                },
            };
            n.config.lock().unwrap().insert(k.clone(), mo);
        }
    });
    crate::npc::save(host, id);
}

/// SetEntityBehaviourHandler: an NPC gets its editor back, any other entity's editor closes.
fn set_entity_behaviours(host: &mut dyn ServerHost, player: u128, id: u32, v: &Value) {
    let npc = crate::npc::is_npc(&*host, id);
    if !npc && !super::is_pokemon(&*host, id) {
        return send(host, player, CLOSE_NPC, &json!({"any": true}));
    }
    if !is_editing(player, id) {
        return;
    }
    set_behaviours(host, id, &strs(&v["behaviours"]));
    if npc {
        let dto = npc_dto(host, id);
        send(host, player, OPEN_NPC, &dto);
    } else {
        stop_editing(player);
        send(host, player, CLOSE_NPC, &json!({"any": true}));
    }
}

#[cfg(test)]
#[test]
fn tracker() {
    start_editing(1, 10);
    start_editing(2, 10);
    assert_eq!(editor_of(10), Some(2));
    assert!(!is_editing(1, 10));
    start_editing(2, 11);
    assert_eq!(editor_of(10), None);
    stop_editing(2);
    assert!(!is_editing(2, 11));
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("commands::tools::EDITING", EDITING.lock().map_or(0, |g| g.len())));
    out.push(("commands::tools::INBOX", INBOX.lock().map_or(0, |g| g.len())));
}
