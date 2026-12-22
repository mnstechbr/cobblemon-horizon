//! Battle engine bridge: Cobblemon's own Showdown bundle (trimmed, embedded) running in QuickJS on one worker
//! thread, as battles/ShowdownThread.kt. The game thread only touches channels: `start_battle`/`send` never
//! block on JS, and output chunks are drained with `poll` (parse them with `protocol::parse_chunk`).
pub mod challenge;
pub mod debug;
pub(crate) mod extras;
pub(crate) mod effects;
pub mod gimmick;
pub mod music;
pub mod pvp;
pub mod request_ui;
pub mod protocol;
mod showdown_js;
mod bag_items;
mod ev_data;
pub mod rewards;
pub mod script;
pub mod strong_ai;
pub mod team;
pub mod ui;
pub mod wild;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};

use rquickjs::{Context, Ctx, Function, Runtime};
pub use team::BattleMon;

pub type BattleId = u32;

/// Every battle's two sides as the entities of their Pokémon out (wild, PvP and NPC battles).
pub(crate) fn sides() -> Vec<(Vec<u32>, Vec<u32>)> {
    [wild::sides(), pvp::sides(), crate::npc::battle::sides()].concat()
}

/// PokemonEntity.isBattling: the entity is out in any battle, on either side.
pub fn entity_battling(entity: u32) -> bool {
    sides().iter().any(|(a, b)| a.contains(&entity) || b.contains(&entity))
}

enum Cmd {
    Start(BattleId, Vec<String>),
    Send(BattleId, Vec<String>),
    End(BattleId),
    /// ReloadShowdownCommand: a fresh runtime, booted again (battles running are dropped, as closeConnection).
    Reload,
}

struct Engine {
    tx: Sender<Cmd>,
    rx: Mutex<Receiver<(BattleId, String)>>,
    next: AtomicU32,
}

fn engine() -> &'static Engine {
    static E: OnceLock<Engine> = OnceLock::new();
    E.get_or_init(|| {
        let (tx, cmd_rx) = channel();
        let (out_tx, rx) = channel();
        std::thread::Builder::new()
            .name("cobblemon-showdown".into())
            .stack_size(32 << 20) // Showdown recurses deeply; QuickJS gets an 8 MB limit inside this
            .spawn(move || worker(cmd_rx, out_tx))
            .expect("spawn showdown thread");
        Engine { tx, rx: Mutex::new(rx), next: AtomicU32::new(1) }
    })
}

/// Same format Cobblemon sends for wild/PvP singles (BattleFormat.GEN_9_SINGLES.toFormatJSON()).
const FORMAT: &str = r#"{"mod":"cobblemon","gameType":"singles","gen":9,"ruleset":["Obtainable","+Past","+Unobtainable"],"effectType":"Format"}"#;

/// Starts a 1v1 singles battle; `pN_name` comes back in `|win|`. Returns at once.
pub fn start_battle(p1_name: &str, team1: &[BattleMon], p2_name: &str, team2: &[BattleMon]) -> BattleId {
    start_format(FORMAT, &[("p1", p1_name, team1), ("p2", p2_name, team2)])
}

/// BattleRegistry.startShowdown for any format: `players` are (showdown id, name, team), side 1 on odd ids
/// (p1, p3) and side 2 on even ones (p2, p4). Returns at once.
pub fn start_format(format_json: &str, players: &[(&str, &str, &[BattleMon])]) -> BattleId {
    let e = engine();
    let id = e.next.fetch_add(1, Ordering::Relaxed);
    let mut msgs = vec![format!(">start {{\"format\":{format_json}}}")];
    let mut sorted: Vec<_> = players.iter().collect();
    sorted.sort_by_key(|p| p.0);
    for (sid, name, team) in sorted {
        msgs.push(format!(">player {sid} {}", serde_json::json!({ "name": name, "team": team::pack_team(team) })));
    }
    // Kotlin also sends ">pN team N"; without Team Preview Showdown only answers |error|, so it is left out.
    let _ = e.tx.send(Cmd::Start(id, msgs));
    id
}

/// Raw Showdown input lines, e.g. `>p1 move 1`, `>p2 switch 2`.
pub fn send(id: BattleId, msgs: Vec<String>) {
    let _ = engine().tx.send(Cmd::Send(id, msgs));
}

/// ReloadShowdownCommand: close the Showdown runtime and open a new one with the registries sent again.
pub fn reload() {
    let _ = engine().tx.send(Cmd::Reload);
}

pub fn end_battle(id: BattleId) {
    protocol::forget(id);
    script::forget(id);
    let _ = engine().tx.send(Cmd::End(id));
}

/// Output chunks produced since the last call, in order. Never blocks.
pub fn poll() -> Vec<(BattleId, String)> {
    engine().rx.lock().map(|rx| rx.try_iter().collect()).unwrap_or_default()
}

/// Blocking receive, for tests and tools off the game thread.
#[cfg(test)]
fn recv() -> (BattleId, String) {
    engine().rx.lock().unwrap().recv().expect("showdown thread died")
}

// Minimal Node-ish host for Showdown: process, console, setTimeout and a CommonJS require over __read/__exists.
const PRELUDE: &str = r#"// Minimal Node-ish host for Showdown: process, console, setTimeout, CommonJS require.
globalThis.process = { cwd: () => '', env: {}, stdout: {}, stderr: {} };
globalThis.console = { log: (...a) => __log(a.join(' ')), error: (...a) => __log(a.join(' ')), warn: (...a) => __log(a.join(' ')) };
globalThis.setTimeout = (f, _ms, ...a) => { Promise.resolve().then(() => f(...a)); return 0; }; // shortcut: no real timers, only Utils.waitUntil uses it
globalThis.setImmediate = (f, ...a) => globalThis.setTimeout(f, 0, ...a);
globalThis.clearTimeout = () => {};
(() => {
  const cache = new Map();
  const norm = (p) => {
    const out = [];
    for (const s of p.split('/')) {
      if (s === '' || s === '.') continue;
      if (s === '..') out.pop(); else out.push(s);
    }
    return out.join('/');
  };
  const dirname = (p) => p.includes('/') ? p.slice(0, p.lastIndexOf('/')) : '';
  function load(path) {
    if (cache.has(path)) return cache.get(path).exports;
    const src = __read(path);
    if (src === undefined) throw new Error('Cannot find module ' + path);
    const module = { exports: {} };
    cache.set(path, module);
    if (path.endsWith('.json')) { module.exports = JSON.parse(src); return module.exports; }
    const fn = (0, eval)('(function (exports, require, module, __filename, __dirname) {' + src + '\n})');
    fn(module.exports, makeRequire(dirname(path)), module, '/' + path, '/' + dirname(path));
    return module.exports;
  }
  function makeRequire(dir) {
    return (id) => {
      // __dirname is '/<dir>' (bundle root = '/'), so `${__dirname}/..` paths resolve like in Node
      const base = norm(id.startsWith('.') ? dir + '/' + id : id);
      for (const cand of [base, base + '.js', base + '.json', base + '/index.js']) {
        if (cache.has(cand) || __exists(cand)) return load(cand);
      }
      throw Object.assign(new Error('Cannot find module ' + id + ' (from ' + dir + ')'), { code: 'MODULE_NOT_FOUND' });
    };
  }
  globalThis.require = makeRequire('');
})();
"#;

pub(crate) fn file(path: &str) -> Option<&'static str> {
    showdown_js::FILES.iter().find(|(p, _)| *p == path).map(|(_, s)| *s)
}

fn js_err(ctx: &Ctx, e: rquickjs::Error) -> String {
    let ex = ctx.catch();
    let msg = ex
        .as_exception()
        .map(|x| format!("{}\n{}", x.message().unwrap_or_default(), x.stack().unwrap_or_default()))
        .unwrap_or_else(|| format!("{ex:?}"));
    format!("{e}: {msg}")
}

fn eval(ctx: &Ctx, src: &str) -> Result<(), String> {
    ctx.eval::<(), _>(src).map_err(|e| js_err(ctx, e))
}

fn boot(rt: &Runtime, ctx: &Context, out: Sender<(BattleId, String)>) -> Result<(), String> {
    rt.set_max_stack_size(8 << 20);
    // Without a tracker, errors inside the async battle stream vanish silently.
    rt.set_host_promise_rejection_tracker(Some(Box::new(|_ctx, _p, reason, handled| {
        if !handled {
            let msg = reason
                .as_exception()
                .map(|e| format!("{:?}\n{}", e.message(), e.stack().unwrap_or_default()))
                .unwrap_or(format!("{reason:?}"));
            eprintln!("[cobblemon showdown] unhandled rejection: {msg}");
        }
    })));
    ctx.with(|ctx| {
        fn set<'js>(ctx: &Ctx<'js>, name: &str, f: rquickjs::Result<Function<'js>>) -> Result<(), String> {
            f.and_then(|f| ctx.globals().set(name, f)).map_err(|e| e.to_string())
        }
        set(&ctx, "__read", Function::new(ctx.clone(), |p: String| file(&p).map(str::to_owned)))?;
        set(&ctx, "__exists", Function::new(ctx.clone(), |p: String| file(&p).is_some()))?;
        set(&ctx, "__log", Function::new(ctx.clone(), |m: String| eprintln!("[cobblemon showdown] {m}")))?;
        set(&ctx, "__out", Function::new(ctx.clone(), move |id: BattleId, chunk: String| {
            let _ = out.send((id, chunk));
        }))?;
        eval(&ctx, PRELUDE)?;
        eval(&ctx, file("index.js").unwrap())?;
        // As PokemonSpecies init in Kotlin: species are in (Showdown's own pokedex is the fallback for now).
        eval(&ctx, "afterSpeciesInit(); globalThis.__host = {sendFromShowdown: (id, o) => __out(+id, o), log: (m) => __log(m)};")?;
        // GraalShowdownService.sendRegistryData: `{"<id>": <script>, ...}` with line breaks flattened.
        let bag = bag_items::BAG_ITEMS.iter().map(|(k, v)| format!("\"{k}\": {}", v.replace(['\r', '\n'], " "))).collect::<Vec<_>>().join(", ");
        eval(&ctx, &format!("receiveData({}, 'bagItem')", serde_json::to_string(&format!("{{{bag}}}")).unwrap()))
    })
}

fn worker(cmds: Receiver<Cmd>, out: Sender<(BattleId, String)>) {
    let t0 = std::time::Instant::now();
    let mut rt = Runtime::new().expect("quickjs runtime");
    let mut ctx = Context::full(&rt).expect("quickjs context");
    let mut booted = boot(&rt, &ctx, out.clone());
    eprintln!("[cobblemon showdown] boot {:?}: {:?}", t0.elapsed(), booted.as_ref().err());
    let js_list = |v: &[String]| serde_json::to_string(v).unwrap();
    for cmd in cmds {
        if let Cmd::Reload = cmd {
            // The old context goes before its runtime.
            drop(ctx);
            rt = Runtime::new().expect("quickjs runtime");
            ctx = Context::full(&rt).expect("quickjs context");
            booted = boot(&rt, &ctx, out.clone());
            eprintln!("[cobblemon showdown] reloaded: {:?}", booted.as_ref().err());
            continue;
        }
        let (id, src) = match &cmd {
            Cmd::Start(id, m) => (*id, format!("startBattle(__host, '{id}', {})", js_list(m))),
            Cmd::Send(id, m) => (*id, format!("sendBattleMessage('{id}', {})", js_list(m))),
            Cmd::End(id) => (*id, format!("endBattle('{id}')")),
            Cmd::Reload => continue,
        };
        let res = match &booted {
            Err(e) => Err(format!("showdown failed to boot: {e}")),
            Ok(()) => ctx.with(|ctx| {
                eval(&ctx, &src)?;
                ctx.drain_jobs().map_err(|e| format!("job error: {e:?}"))
            }),
        };
        if let Err(e) = res {
            eprintln!("[cobblemon showdown] battle {id}: {e}");
            let _ = out.send((id, format!("update\n|error|{}", e.lines().next().unwrap_or(""))));
        }
    }
}

#[cfg(test)]
#[test]
fn bulbasaur_vs_charmander_to_win() {
    let t = std::time::Instant::now();
    let p1 = [BattleMon::new("bulbasaur", 5, "overgrow", &[("tackle", 35), ("growl", 40)])];
    let p2 = [BattleMon::new("charmander", 5, "blaze", &[("scratch", 35), ("growl", 40)])];
    let id = start_battle("p1uuid", &p1, "p2uuid", &p2);
    let mut auto = debug::AutoPlayer::default();
    let winner = loop {
        let (bid, chunk) = recv();
        assert_eq!(bid, id);
        for m in protocol::parse_chunk(&chunk) {
            if let protocol::Msg::Error { text, .. } = &m {
                panic!("showdown error: {text}\n{chunk}");
            }
            if let Some(choice) = auto.on_msg(&m) {
                send(id, vec![choice]);
            }
        }
        if let Some(w) = &auto.winner {
            break w.clone();
        }
    };
    end_battle(id);
    eprintln!("winner {winner} after {} turns in {:?}", auto.turn, t.elapsed());
    assert!(winner == "p1uuid" || winner == "p2uuid");
    assert!(auto.turn >= 1 && auto.damage > 0);
}
