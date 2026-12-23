//! What trainers say: in chat and in a short-lived balloon over their heads.
use super::api;
use mod_api::{ServerHost, Text};
use std::sync::Mutex;

const TAG: &str = "cobblemon_league_say";
const VARIANTS: u32 = 2;
/// Balloons still in the world: removal tick and unique tag.
static BALLOONS: Mutex<Vec<(u64, String)>> = Mutex::new(vec![]);

pub(super) fn say(host: &mut dyn ServerHost, npc: u32, player: u128, context: &str) {
    let c = api::settings();
    let key = format!("cobblemon.league.say.{context}.{}", api::rand(VARIANTS) + 1);
    let Some(p) = host.player(player) else { return };
    let e = host.entity(npc);
    if c.leagueChatMessages {
        let name = e.and_then(|e| e.name(&*host)).unwrap_or_default();
        let line = Text::literal(format!("<{name}> ")).append(Text::translate(key.clone(), vec![]));
        let _ = p.tell(host, line);
    }
    if c.leagueBubbles {
        let Some(e) = e else { return };
        let (Some([x, y, z]), Some(dim)) = (e.position(&*host), e.level(&*host).and_then(|l| l.dimension().id(&*host))) else { return };
        let now = super::world::now();
        let own = format!("{TAG}_{npc}");
        remove(host, &own);
        let ran = host.commands().run_command(&balloon(dim.as_str(), [x, y + 2.35, z], &own, &key));
        if ran {
            let mut all = BALLOONS.lock().unwrap();
            all.retain(|b| b.1 != own);
            all.push((now + 70, own));
        }
    }
}

fn balloon(dim: &str, [x, y, z]: [f64; 3], own: &str, key: &str) -> String {
    format!(
        "execute in {dim} run summon minecraft:text_display {x:.2} {y:.2} {z:.2} {{Tags:[\"{TAG}\",\"{own}\"],billboard:\"center\",line_width:150,text:{{translate:\"{key}\"}}}}"
    )
}

fn remove(host: &mut dyn ServerHost, tag: &str) {
    host.commands().run_command(&format!("kill @e[type=minecraft:text_display,tag={tag}]"));
}

pub(super) fn tick(host: &mut dyn ServerHost, now: u64) {
    // A world closed during a line may have kept its balloon.
    if now == 100 {
        remove(host, TAG);
    }
    let due: Vec<String> = {
        let mut all = BALLOONS.lock().unwrap();
        let due = all.iter().filter(|b| b.0 <= now).map(|b| b.1.clone()).collect();
        all.retain(|b| b.0 > now);
        due
    };
    for tag in due {
        remove(host, &tag);
    }
}

#[test]
fn balloon_command_is_one_line_with_both_tags() {
    let c = balloon("minecraft:overworld", [1.0, 2.0, 3.0], "own", "k");
    assert!(c.contains("Tags:[\"cobblemon_league_say\",\"own\"]") && c.contains("text:{translate:\"k\"}") && !c.contains('\n'));
}
