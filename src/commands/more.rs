//! GivePokemon's `*other`, SpawnPokemon, GetNBT, RunMolangCommand, RunMolangScriptCommand,
//! ReloadShowdownCommand, PokemonRestartCommand and the species dev tools (ChangeScaleAndSize, ChangeWalkSpeed,
//! ChangeEyeHeight, TransformModelPartCommand). Same names, permission levels, arguments and lines.
use mod_api::{CommandArgumentValue as Arg, CommandInvocation, CommandSource, ServerHost, SpawnReason};

use super::{dev, fail, lit, ok, player_name, red, tr, Done};
use crate::npc::molang::{Env, Obj, Val};
use crate::party;
use crate::properties::Properties;

pub const NAMES: [&str; 18] = [
    "givepokemonother", "pokegiveother", "spawnpokemon", "pokespawn", "spawnpokemonat", "pokespawnat", "getnbt", "runmolang", "runmolangscript",
    "reloadshowdown", "pokemonrestart", "pokerestart", "pokemonrestartother", "pokerestartother", "changescaleandsize",
    "changewalkspeed", "changeeyeheight", "transformmodelpart",
];

pub fn register(out: &mut Vec<mod_api::Command>) {
    let usages: &[(&str, u8)] = &[
        ("givepokemonother <player:player> <properties:text>", 2),
        ("pokegiveother <player:player> <properties:text>", 2),
        ("spawnpokemon <properties:text>", 2),
        ("pokespawn <properties:text>", 2),
        ("spawnpokemonat <pos:vec3> <properties:text>", 2),
        ("pokespawnat <pos:vec3> <properties:text>", 2),
        ("getnbt", 4),
        // StringArgumentType.string() then optional player/npc/pokemon entities: one greedy argument here, split
        // by run_molang (a quoted or single-word expression, then target names).
        ("runmolang <molang:text>", 2),
        ("runmolangscript <script:id>", 2),
        ("runmolangscript <script:id> <player:player>", 2),
        ("runmolangscript <script:id> <player:player> <npc:entity>", 2),
        ("runmolangscript <script:id> <player:player> <npc:entity> <pokemon:entity>", 2),
        ("reloadshowdown", 4),
        ("pokemonrestart", 2),
        ("pokemonrestart <reset_starters:boolean>", 2),
        ("pokerestart", 2),
        ("pokerestart <reset_starters:boolean>", 2),
        ("pokemonrestartother <player:player>", 2),
        ("pokemonrestartother <player:player> <reset_starters:boolean>", 2),
        ("pokerestartother <player:player>", 2),
        ("pokerestartother <player:player> <reset_starters:boolean>", 2),
        ("changescaleandsize <pokemon:word> <scale:number> <width:number> <height:number>", 4),
        ("changewalkspeed <pokemon:word> <walkSpeed:number>", 4),
        ("changeeyeheight <pokemon:word> standing <height:number>", 4),
        ("changeeyeheight <pokemon:word> flying <height:number>", 4),
        ("changeeyeheight <pokemon:word> swimming <height:number>", 4),
        ("transformmodelpart <transform:word> <part:word> <x:number> <y:number> <z:number>", 4),
    ];
    for (u, level) in usages {
        out.push(mod_api::Command::op(u, *level));
    }
}

/// SpeciesArgumentType: a species id, with or without `cobblemon:`.
fn species_arg(s: &str) -> Result<String, Done> {
    let id = s.to_lowercase();
    let id = id.strip_prefix("cobblemon:").unwrap_or(&id).to_string();
    if party::species(&id).is_some() { Ok(id) } else { Err(fail(tr("cobblemon.command.pokespawn.invalid-species", vec![lit(s)]))) }
}

pub(super) fn dispatch(host: &mut dyn ServerHost, source: &CommandSource, cmd: &CommandInvocation) -> Option<Done> {
    let text = |k: &str| match cmd.argument(k) {
        Some(Arg::String(s)) => s.clone(),
        _ => String::new(),
    };
    let num = |k: &str| match cmd.argument(k) {
        Some(Arg::Number(n)) => *n as f32,
        Some(Arg::Integer(n)) => *n as f32,
        _ => 0.0,
    };
    let player = |k: &str| match cmd.argument(k) {
        Some(Arg::Player(p)) => Some(p.clone()),
        _ => None,
    };
    let entity = |k: &str| match cmd.argument(k) {
        Some(Arg::Entity(e)) => Some(*e),
        _ => None,
    };
    let me = match source {
        CommandSource::Player { player, .. } => Some(player.clone()),
        _ => None,
    };
    let need_player = || fail(lit("A player must run this."));
    let lits: Vec<&str> = cmd.literals.iter().map(String::as_str).collect();
    macro_rules! tryd {
        ($e:expr) => {
            match $e {
                Ok(v) => v,
                Err(d) => return Some(d),
            }
        };
    }
    Some(match lits[..] {
        ["givepokemonother" | "pokegiveother", ..] => {
            let target = player("player")?;
            let props = Properties::parse(&text("properties")).lookup_ot(&*host);
            if props.species.is_none() {
                let _ = target.tell(host, red(tr("cobblemon.command.givepokemon.nospecies", vec![])));
                return Some(Done(None, true));
            }
            let Some(p) = props.create() else { return Some(Done(None, true)) };
            let name = p.name();
            let who = player_name(&*host, &target);
            crate::pc::give(host, target.uuid(), p);
            ok(tr("cobblemon.command.givepokemon.give", vec![name, who]))
        }
        [l @ ("spawnpokemon" | "pokespawn" | "spawnpokemonat" | "pokespawnat"), ..] => {
            // The `*at` form's position, else the source's (context.source.position).
            let pos = if l.ends_with("at") {
                let Some(Arg::Vec3(pos)) = cmd.argument("pos").cloned() else { return Some(Done(None, false)) };
                pos
            } else {
                cmd.position
            };
            // Level.isInSpawnableBounds.
            let b = pos.map(|v| v.floor());
            if b[0].abs() >= 30_000_000.0 || b[2].abs() >= 30_000_000.0 || !(-20_000_000.0..20_000_000.0).contains(&b[1]) {
                return Some(fail(lit("Invalid position")));
            }
            let props = Properties::parse(&text("properties")).lookup_ot(&*host);
            if props.species.is_none() {
                return Some(fail(tr("cobblemon.command.spawnpokemon.nospecies", vec![])));
            }
            // context.source.level: the dimension the command executes in.
            let Some(level) = cmd.dimension.id(&*host).and_then(|d| host.level(&d)) else { return Some(fail(lit("Unable to spawn at the given position"))) };
            let Some(mon) = props.create() else { return Some(fail(lit("Unable to spawn at the given position"))) };
            match level.spawn_mob(host, &format!("cobblemon:{}", mon.species), pos, SpawnReason::Command) {
                Some(e) => {
                    party::entity_save(host, e.id(), &mon);
                    Done(None, true)
                }
                None => fail(lit("Unable to spawn at the given position")),
            }
        }
        // GetNBT: its body is commented out in Cobblemon 1.8.4; it only needs a player and succeeds.
        ["getnbt"] => if me.is_some() { Done(None, true) } else { need_player() },
        ["runmolang", ..] => run_molang(host, me.as_ref().map(|m| m.uuid()), &text("molang"), cmd),
        ["runmolangscript", ..] => {
            let Some(Arg::Id(id)) = cmd.argument("script").cloned() else { return Some(Done(None, false)) };
            let id = format!("{}:{}", id.namespace(), id.path());
            let mut env = env(me.as_ref().map(|m| m.uuid()), player("player").map(|p| p.uuid()), entity("npc").map(|e| e.id()).filter(|e| crate::npc::is_npc(&*host, *e)));
            if let Some(p) = entity("pokemon").map(|e| e.id()).filter(|e| super::is_pokemon(&*host, *e)) {
                env.queries.insert("pokemon".into(), Val::Obj(Obj::Pokemon(p)));
            }
            // CobblemonScripts.run: an unknown script runs nothing.
            if let Some((_, src)) = crate::npc::data::SCRIPTS.iter().find(|(k, _)| *k == id) {
                crate::npc::run(host, src, &mut env);
            }
            Done(None, true)
        }
        ["reloadshowdown"] => {
            crate::battle::reload();
            ok(lit("Reloaded showdown"))
        }
        [l @ ("pokemonrestart" | "pokerestart" | "pokemonrestartother" | "pokerestartother"), ..] => {
            let target = if l.ends_with("other") { player("player")? } else { match me { Some(m) => m, None => return Some(need_player()) } };
            let reset = matches!(cmd.argument("reset_starters"), Some(Arg::Boolean(true)));
            // resetPlayerPokemonData: party and PC emptied, both re-sent, the starter flags reset.
            let uuid = target.uuid();
            party::sendout::recall_all(host, uuid);
            party::save(host, uuid, &[]);
            party::sync(host, uuid, &[]);
            let _ = crate::pc::run_clear(host, target.clone());
            crate::starter::restart(host, uuid, reset);
            let name = player_name(&*host, &target);
            ok(tr("cobblemon.command.pokemonrestart", vec![name]))
        }
        ["changescaleandsize", ..] => {
            let sp = tryd!(species_arg(&text("pokemon")));
            dev::set_size(&sp, dev::Size { scale: num("scale"), width: num("width"), height: num("height") });
            dev::broadcast(host, &sp);
            Done(None, true)
        }
        ["changewalkspeed", ..] => {
            let sp = tryd!(species_arg(&text("pokemon")));
            dev::set_walk_speed(&sp, num("walkSpeed") as f64);
            Done(None, true)
        }
        ["changeeyeheight", _, which] => {
            let sp = tryd!(species_arg(&text("pokemon")));
            let i = match which { "standing" => 0, "flying" => 1, _ => 2 };
            dev::set_eye_height(&sp, i, num("height"));
            dev::broadcast(host, &sp);
            Done(None, true)
        }
        ["transformmodelpart", ..] => {
            let Some(me) = me else { return Some(need_player()) };
            let kind = text("transform").to_lowercase();
            if !["position", "rotation", "scale"].contains(&kind.as_str()) {
                return Some(fail(lit(format!("Invalid transform type: {}", text("transform")))));
            }
            // ModelPartArgumentType.getModel: the Pokémon the player is looking at; nothing without one.
            let Some(target) = super::traced_pokemon(&*host, me.entity()) else { return Some(Done(None, false)) };
            let Some(kind_id) = host.entity(target).and_then(|e| e.kind(&*host)).map(|k| k.id(&*host).to_string()) else { return Some(Done(None, false)) };
            let sp = kind_id.trim_start_matches("cobblemon:").to_string();
            let part = text("part");
            let (x, y, z) = (num("x"), num("y"), num("z"));
            super::tools::send(host, me.uuid(), dev::OVERRIDES, &serde_json::json!([sp, part, kind, [x, y, z]]));
            let _ = me.tell(host, lit(format!("Changed {kind} of {part} to {x:?}, {y:?}, {z:?}")));
            Done(None, true)
        }
        _ => return None,
    })
}

/// The runtime RunMolangCommand sets up: q.player, q.npc and q.entity (the running player).
fn env(source: Option<u128>, player: Option<u128>, npc: Option<u32>) -> Env {
    let mut env = Env::new();
    if let Some(n) = npc {
        env.queries.insert("npc".into(), Val::Obj(Obj::Npc(n)));
    }
    if let Some(p) = player {
        env.queries.insert("player".into(), Val::Obj(Obj::Player(p)));
    }
    if let Some(s) = source {
        env.queries.insert("entity".into(), Val::Obj(Obj::Player(s)));
    }
    env
}

/// StringArgumentType.string(): a "quoted" (with \ escapes) or single-word string, and what follows it.
fn read_string(s: &str) -> (String, &str) {
    let s = s.trim_start();
    if let Some(rest) = s.strip_prefix(['"', '\'']) {
        let q = s.chars().next().unwrap();
        let mut out = String::new();
        let mut chars = rest.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '\\' => {
                    if let Some((_, n)) = chars.next() {
                        out.push(n);
                    }
                }
                c if c == q => return (out, &rest[i + 1..]),
                c => out.push(c),
            }
        }
        (out, "")
    } else {
        let end = s.find(' ').unwrap_or(s.len());
        (s[..end].to_string(), &s[end..])
    }
}

/// RunMolangCommand: the expression, then an optional player, NPC and Pokémon, then the output line. Brigadier
/// tries the `player` branch first, so a first target that parses as a player selector (a name, `@p`/`@a`/`@r` or
/// `type=player`) fills q.player; the next targets fill the `npc` and then the `pokemon` slot by position (an entity
/// of another kind in a slot is ignored, as `as?` does).
fn run_molang(host: &mut dyn ServerHost, source: Option<u128>, line: &str, cmd: &CommandInvocation) -> Done {
    let (molang, rest) = read_string(line);
    let words = targets(rest);
    let has_player = words.first().is_some_and(|w| player_selector(w));
    if words.len() > 2 + has_player as usize {
        return fail(tr("command.unknown.argument", vec![]));
    }
    let mut ids = vec![];
    for (i, w) in words.iter().enumerate() {
        match select(host, source, w, i == 0 && has_player, cmd) {
            Ok(e) => ids.push(e),
            Err(t) => return fail(t),
        }
    }
    let player = has_player.then(|| ids.remove(0)).and_then(|e| host.entity(e).and_then(|e| e.uuid(host)));
    let npc = ids.first().copied().filter(|e| crate::npc::is_npc(&*host, *e));
    let pokemon = ids.get(1).copied().filter(|e| super::is_pokemon(&*host, *e));
    let mut env = env(source, player, npc);
    if let Some(p) = pokemon {
        env.queries.insert("pokemon".into(), Val::Obj(Obj::Pokemon(p)));
    }
    let out = crate::npc::run(host, &molang, &mut env);
    ok(tr("cobblemon.command.molang.out", vec![lit(out.string())]))
}

/// The target arguments: space-separated, a selector's `[...]` (and quoted values in it) kept whole.
fn targets(s: &str) -> Vec<&str> {
    let (mut out, mut start, mut depth, mut quote) = (vec![], None, 0, None);
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') if depth > 0 => quote = Some(c),
            (None, '[') => depth += 1,
            (None, ']') => depth -= 1,
            (None, ' ') if depth == 0 => {
                if let Some(st) = start.take() {
                    out.push(&s[st..i]);
                }
                continue;
            }
            _ => {}
        }
        start.get_or_insert(i);
    }
    out.extend(start.map(|st| &s[st..]));
    out
}

/// EntitySelectorParser's includesEntities is false: a player name, `@p`, `@a`, `@r`, or a selector limited to
/// `type=player`; `@s` also passes (EntityArgument.parse lets the self selector through for players).
fn player_selector(w: &str) -> bool {
    match w.strip_prefix('@') {
        Some(rest) => matches!(rest.chars().next(), Some('p' | 'a' | 'r' | 's')) || rest.replace(' ', "").contains("type=player") || rest.replace(' ', "").contains("type=minecraft:player"),
        None => w.chars().filter(|c| *c != '-').count() != 32 || w.len() != 36,
    }
}

/// EntityArgument.entity()/player() for one token: resolved by the game's own selector parser (`execute as`) at
/// the command's dimension and position, as the running player. The resolved entity is read back from
/// `data get entity @s UUID`.
fn select(host: &mut dyn ServerHost, source: Option<u128>, w: &str, player: bool, cmd: &CommandInvocation) -> Result<u32, mod_api::Text> {
    let kind = if player { "player" } else { "entity" };
    // EntityArgument.parse: a single-target argument refuses a selector that allows more than one.
    let many = (w.starts_with("@a") || w.starts_with("@e")) && !w.replace(' ', "").contains("limit=1");
    if many {
        return Err(tr(&format!("argument.{kind}.toomany"), vec![]));
    }
    let [x, y, z] = cmd.position;
    let me = source.map(|u| format!(" as {}", party::uuid_string(u))).unwrap_or_default();
    let line = format!("execute in {} positioned {x:?} {y:?} {z:?}{me} as {w} run data get entity @s UUID", cmd.dimension.id(&*host).unwrap_or_default());
    let res = host.commands().run_command_with_output(&line);
    let found: Vec<u32> = res.feedback.iter().filter_map(|l| uuid_of(l)).filter_map(|u| host.entity_by_uuid(mod_api::EntityUuid(u)).map(|e| e.id())).collect();
    let found: Vec<u32> = if player { found.into_iter().filter(|e| host.entity(*e).and_then(|e| e.uuid(host)).is_some_and(|u| host.player(u).is_some())).collect() } else { found };
    match found[..] {
        [e] => Ok(e),
        [] if !res.success && !res.feedback.is_empty() && !res.feedback[0].contains("found") => Err(lit(res.feedback[0].clone())),
        [] => Err(tr(&format!("argument.{kind}.notfound.{kind}"), vec![])),
        _ => Err(tr(&format!("argument.{kind}.toomany"), vec![])),
    }
}

/// The UUID in a `data get entity ... UUID` line: its int array `[I; a, b, c, d]`.
fn uuid_of(line: &str) -> Option<u128> {
    let inner = line.split("[I;").nth(1)?.split(']').next()?;
    let n: Vec<i32> = inner.split(',').map(|s| s.trim().parse().ok()).collect::<Option<_>>()?;
    let [a, b, c, d] = n[..] else { return None };
    Some([a, b, c, d].iter().fold(0u128, |acc, &v| acc << 32 | v as u32 as u128))
}

#[cfg(test)]
#[test]
fn strings() {
    assert_eq!(read_string("\"q.a + 1\" Steve"), ("q.a + 1".to_string(), " Steve"));
    assert_eq!(read_string("1+2"), ("1+2".to_string(), ""));
    assert_eq!(read_string("'a \\' b'"), ("a ' b".to_string(), ""));
    assert_eq!(targets(" Steve @e[type=cobblemon:npc, name=\"a ]b\",limit=1]  @s"), ["Steve", "@e[type=cobblemon:npc, name=\"a ]b\",limit=1]", "@s"]);
    assert!(player_selector("Steve") && player_selector("@p") && player_selector("@s") && player_selector("@e[type=player]"));
    assert!(!player_selector("@e[type=cobblemon:npc]") && !player_selector("069a79f4-44e9-4726-a5be-fca90e38aaf5"));
    assert_eq!(uuid_of("Dev has the following entity data: [I; 1, -1, 0, 2]"), Some(1u128 << 96 | 0xffff_ffffu128 << 64 | 2));
}
