//! Client side of the battle request flow: the player interaction wheel (createPlayerInteractGui) that the send
//! key opens at another player, BattleConfigureGUI (pick a format and level rule, challenge, accept or decline,
//! team up / leave) and the pending requests other players sent (ClientPlayerActionRequests). Both screens live
//! in the shared "cobblemon" mod screen.
use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::{ClientHost, DrawContext, IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, PayloadId, Text};
use serde_json::Value;

use super::challenge::REQUEST;
use super::pvp::{SIDE_1, SIDE_1_ALLY};
use super::ui::{argb, blit, hovered, style, text};
use crate::items::client::{wheel_origin, BUTTONS};

const MOD: &str = "cobblemon";
const WHITE: u32 = 0xFFFFFFFF;
/// PlayerInteractOptionsPacket.Options, in enum order (the order the options map iterates).
const OPTIONS: [&str; 9] = [
    "SINGLE_BATTLE", "DOUBLE_BATTLE", "TRIPLE_BATTLE", "MULTI_BATTLE", "ROYAL_BATTLE", "SPECTATE_BATTLE", "TRADE", "TEAM_REQUEST", "TEAM_LEAVE",
];
/// BattleConfigureGUI.levelRulesetOption.
const LEVELS: [i32; 4] = [-1, 50, 100, 5];
/// BattleConfigureGUI.blinkRate and InteractWheelButton.blinkInterval, in ticks.
const BLINK: u32 = 35;

#[derive(Clone)]
struct Challenge {
    id: String,
    kind: String,
    level: i32,
}

/// PlayerInteractOptionsPacket.
#[derive(Clone)]
struct Options {
    target: String,
    name: String,
    lead: String,
    options: Vec<(String, String)>,
    entity: u64,
    trade_request: bool,
}

impl Options {
    fn status(&self, option: &str) -> Option<&str> {
        self.options.iter().find(|(k, _)| k == option).map(|(_, v)| v.as_str())
    }
}

enum Screen {
    Wheel(Options),
    Configure { packet: Options, pending: Option<Pending>, options: Vec<&'static Tile>, page: usize, level: usize },
}

#[derive(Clone)]
enum Pending {
    Challenge(String),
    Team(String),
}

#[derive(Default)]
struct State {
    /// Challenger → challenge (ClientPlayerActionRequests.battleChallenges).
    challenges: HashMap<String, Challenge>,
    /// Sender → request id (multiBattleTeamRequests).
    team_requests: HashMap<String, String>,
    screen: Option<Screen>,
    opening: bool,
    close: bool,
    ticks: u32,
    size: [f32; 2],
    outbox: Vec<String>,
}

static S: Mutex<Option<State>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(S.lock().unwrap().get_or_insert_default())
}

/// BattleConfigureGUI.BattleTypeTile: one page of the request screen.
struct Tile {
    option: &'static str,
    /// The battle type (`battle.types.<kind>`); multi for the team pages.
    kind: &'static str,
    texture: &'static str,
    overlay: &'static str,
    title: &'static str,
    button: &'static str,
    color: u32,
}

static TILES: [Tile; 6] = [
    Tile { option: "SINGLE_BATTLE", kind: "singles", texture: "battle_request_single", overlay: "battle_request_overlay", title: "ui.challenge.challenge_title", button: "ui.challenge.challenge", color: SIDE_1 },
    Tile { option: "DOUBLE_BATTLE", kind: "doubles", texture: "battle_request_double", overlay: "battle_request_overlay", title: "ui.challenge.challenge_title", button: "ui.challenge.challenge", color: SIDE_1 },
    Tile { option: "TRIPLE_BATTLE", kind: "triples", texture: "battle_request_triple", overlay: "battle_request_overlay", title: "ui.challenge.challenge_title", button: "ui.challenge.challenge", color: SIDE_1 },
    Tile { option: "TEAM_REQUEST", kind: "multi", texture: "battle_request_multi", overlay: "battle_request_multi_overlay_partner", title: "ui.team.invite_title", button: "ui.team.invite", color: SIDE_1_ALLY },
    Tile { option: "TEAM_LEAVE", kind: "multi", texture: "battle_request_multi", overlay: "battle_request_multi_overlay_partner_leave", title: "ui.team.leave_title", button: "ui.team.leave", color: SIDE_1_ALLY },
    Tile { option: "MULTI_BATTLE", kind: "multi", texture: "battle_request_multi", overlay: "battle_request_multi_overlay_opponent", title: "ui.challenge.challenge_title", button: "ui.challenge.challenge", color: SIDE_1 },
];

fn tile(option: &str) -> Option<&'static Tile> {
    TILES.iter().find(|t| t.option == option)
}

pub struct NotifyHandler;

impl IPayloadHandler for NotifyHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let v: Value = serde_json::from_slice(&payload.0).unwrap_or_default();
        let s = |k: &str| v[k].as_str().unwrap_or("").to_owned();
        with(|st| match v["t"].as_str() {
            // PlayerInteractOptionsHandler
            Some("options") => {
                let options = v["options"].as_object().map_or(vec![], |m| {
                    OPTIONS.iter().filter_map(|o| m.get(*o).and_then(Value::as_str).map(|s| (o.to_string(), s.to_owned()))).collect()
                });
                let packet = Options { target: s("target"), name: s("name"), lead: s("lead"), options, entity: v["entity"].as_u64().unwrap_or(0), trade_request: v["trade_request"] == true };
                *st = State { screen: Some(Screen::Wheel(packet)), opening: true, ..std::mem::take(st) };
                st.ticks = 0;
            }
            // BattleChallengeNotificationHandler
            Some("challenge") => {
                let c = Challenge { id: s("id"), kind: s("kind"), level: v["level"].as_i64().unwrap_or(-1) as i32 };
                for who in v["challengers"].as_array().map_or(&[][..], |a| &a[..]) {
                    st.challenges.insert(who.as_str().unwrap_or("").to_owned(), c.clone());
                }
            }
            Some("challenge_expired") => st.challenges.retain(|_, c| c.id != s("id")),
            Some("team") => {
                st.team_requests.insert(s("sender"), s("id"));
            }
            Some("team_expired") => st.team_requests.retain(|_, id| *id != s("id")),
            _ => {}
        });
        Ok(())
    }
}

pub fn open() -> bool {
    with(|s| s.screen.is_some())
}

pub fn client_tick(host: &mut dyn ClientHost) {
    let (open, close, out) = with(|s| {
        let out = std::mem::take(&mut s.outbox);
        if s.screen.is_none() {
            return (false, false, out);
        }
        s.ticks += 1;
        // A battle started: BattleGUI takes the screen over.
        if super::ui::battle_active() {
            s.screen = None;
            return (false, false, out);
        }
        let open = std::mem::take(&mut s.opening);
        // Escape closed it (the first ticks wait for the screen to open).
        if s.ticks > 2 && host.mod_screen() != Some(MOD) {
            s.screen = None;
            return (false, false, out);
        }
        let close = std::mem::take(&mut s.close);
        if close {
            s.screen = None;
        }
        (open, close, out)
    });
    if open && host.playing() {
        host.mod_screen_open(MOD);
    }
    if close && host.mod_screen() == Some(MOD) {
        host.mod_screen_close(MOD);
    }
    for msg in out {
        if let Err(e) = host.send_payload_to_server(&PayloadId(REQUEST.into()), PayloadBytes(msg.into_bytes())) {
            eprintln!("[cobblemon] battle request not sent: {e:?}");
        }
    }
}

/// BattleConfigureGUI.init: the pages to offer. With a pending team request only the team page, with a pending
/// challenge the pages of its battle type (and its level rule), else every available battle page.
fn configure(st: &State, packet: Options) -> Screen {
    let team = st.team_requests.get(&packet.target).cloned();
    let challenge = st.challenges.get(&packet.target).cloned();
    let available = |o: &str| packet.status(o) == Some("AVAILABLE");
    let (options, pending, level): (Vec<&'static Tile>, _, _) = if let Some(id) = team {
        (tile("TEAM_REQUEST").into_iter().collect(), Some(Pending::Team(id)), 0)
    } else if let Some(c) = challenge {
        let opts = OPTIONS.iter().filter(|o| available(o)).filter_map(|o| tile(o)).filter(|t| t.kind == c.kind).collect();
        (opts, Some(Pending::Challenge(c.id.clone())), LEVELS.iter().position(|l| *l == c.level).unwrap_or(0))
    } else {
        (OPTIONS.iter().filter(|o| available(o)).filter_map(|o| tile(o)).collect(), None, 0)
    };
    Screen::Configure { packet, pending, options, page: 0, level }
}

// ---- drawing ---------------------------------------------------------------------------------------------------

fn centered(host: &dyn ClientHost, d: &mut dyn DrawContext, t: Text, x: f32, y: f32) {
    let w = host.text_width(&t).map_or(0.0, |w| w as f32);
    text(d, t, x, y, 1.0, 1.0, true, Some(w));
}

fn big(key: &str, args: Vec<Text>) -> Text {
    Text::translate(format!("cobblemon.{key}"), args).with_style(style(true, true, None))
}

/// The wheel's north button: (icon, enabled-looking tint, secondary exclamation, tooltip, action).
struct North {
    icon: &'static str,
    tint: u32,
    exclamation: bool,
    tooltip: String,
    action: Option<&'static str>,
}

/// createPlayerInteractGui's north option.
fn north(st: &State, p: &Options) -> Option<North> {
    let has_challenge = st.challenges.contains_key(&p.target);
    let has_team = st.team_requests.contains_key(&p.target);
    let mut out = None;
    let mut battle_added = false;
    for (option, status) in &p.options {
        if !battle_added && (has_challenge || has_team || tile(option).is_some()) {
            battle_added = true;
            out = Some(if status == "AVAILABLE" {
                North { icon: "battle", tint: WHITE, exclamation: has_challenge || has_team, tooltip: "cobblemon.ui.interact.battle".into(), action: Some("battle") }
            } else {
                let tooltip = match status.as_str() {
                    "TOO_FAR" => "cobblemon.ui.interact.too_far",
                    "INSUFFICIENT_POKEMON" => "cobblemon.battle.error.no_pokemon_opponent",
                    _ => "cobblemon.ui.interact.unavailable",
                };
                North { icon: "battle", tint: 0xFF7F7F7F, exclamation: false, tooltip: tooltip.into(), action: None }
            });
        }
        if option == "SPECTATE_BATTLE" && !has_challenge {
            out = Some(North { icon: "spectate_battle", tint: WHITE, exclamation: false, tooltip: "cobblemon.ui.interact.spectate".into(), action: Some("spectate") });
        }
    }
    out
}

fn north_rect(size: [f32; 2]) -> [f32; 4] {
    let (x, y) = wheel_origin(size);
    let ([ox, oy], [w, h], _) = BUTTONS[0];
    [x + ox, y + oy, w, h]
}

fn northeast_rect(size: [f32; 2]) -> [f32; 4] {
    let (x, y) = wheel_origin(size);
    let ([ox, oy], [w, h], _) = BUTTONS[1];
    [x + ox, y + oy, w, h]
}

fn draw_wheel(d: &mut dyn DrawContext, st: &State, p: &Options, mouse: [f32; 2]) {
    let size = st.size;
    let (x, y) = wheel_origin(size);
    let n = north(st, p);
    blit(d, "interact/interact_wheel_base", [0.0, 0.0, 170.0, 170.0], [x, y, 170.0, 170.0], WHITE);
    for (i, ([ox, oy], [w, h], dir)) in BUTTONS.iter().enumerate() {
        let r = [x + ox, y + oy, *w, *h];
        let on = (i == 0 && n.is_some()) || (i == 1 && p.status("TRADE").is_some());
        let v = if on && hovered(mouse, r) { *h } else { 0.0 };
        blit(d, &format!("interact/interact_wheel_button_{dir}"), [0.0, v, *w, *h], r, if on { WHITE } else { argb(0xFFFFFF, 0.4) });
    }
    if let Some(status) = p.status("TRADE") {
        // The trade option: greyed (colour 0.5) when unavailable, with only the reason as tooltip.
        let r = northeast_rect(size);
        let ok = status == "AVAILABLE";
        let tint = if ok { WHITE } else { 0xFF808080 };
        let icon = [r[0] + 18.5, r[1] + 14.5, 16.0, 16.0];
        blit(d, "interact/interact_wheel_icon_trade", [0.0, 0.0, 32.0, 32.0], icon, tint);
        if ok && p.trade_request && st.ticks % BLINK < BLINK / 2 {
            blit(d, "interact/interact_wheel_icon_exclamation", [0.0, 0.0, 32.0, 32.0], [icon[0], icon[1] - 16.0, 16.0, 16.0], tint);
        }
        if hovered(mouse, r) {
            let key = match status { "AVAILABLE" => "cobblemon.ui.interact.trade", "TOO_FAR" => "cobblemon.ui.interact.too_far", _ => "cobblemon.ui.interact.unavailable" };
            let _ = d.gui_tooltip(&[Text::translate(key, vec![])], mouse);
        }
    }
    let Some(n) = n else { return };
    let r = north_rect(size);
    // InteractWheelButton.getIconPosition for NORTH, at half scale.
    blit(d, &format!("interact/interact_wheel_icon_{}", n.icon), [0.0, 0.0, 32.0, 32.0], [r[0] + 22.0, r[1] + 5.5, 16.0, 16.0], n.tint);
    if n.exclamation && st.ticks % BLINK < BLINK / 2 {
        blit(d, "interact/interact_wheel_icon_exclamation", [0.0, 0.0, 32.0, 32.0], [r[0] + 22.0, r[1] + 5.5 - 16.0, 16.0, 16.0], n.tint);
    }
    if hovered(mouse, r) {
        let _ = d.gui_tooltip(&[Text::translate(n.tooltip, vec![])], mouse);
    }
}

fn origin([w, h]: [f32; 2]) -> (f32, f32) {
    (((w - 113.0) / 2.0).floor(), ((h - 113.0) / 2.0).floor())
}

/// The request screen's clickable parts, at BattleConfigureGUI.init's coordinates.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Request,
    Accept,
    Decline,
    PagePrev,
    PageNext,
    LevelPrev,
    LevelNext,
}

fn parts(size: [f32; 2], pending: bool, team_page: bool) -> Vec<(Part, [f32; 4])> {
    let (x, y) = origin(size);
    if pending {
        return vec![(Part::Accept, [x + 22.0, y + 99.0, 34.0, 19.0]), (Part::Decline, [x + 56.0, y + 99.0, 34.0, 19.0])];
    }
    // BattleRequestNavigationButton: 9x16 at half scale; the page arrows are six arrows tall to click.
    let mut out = vec![
        (Part::Request, [x + 22.0, y + 99.0, 69.0, 19.0]),
        (Part::PagePrev, [x + 2.0, y + 30.0, 4.5, 48.0]),
        (Part::PageNext, [x + 106.0, y + 30.0, 4.5, 48.0]),
    ];
    if !team_page {
        out.push((Part::LevelPrev, [x + 15.0, y + 76.0, 4.5, 8.0]));
        out.push((Part::LevelNext, [x + 94.0, y + 76.0, 4.5, 8.0]));
    }
    out
}

fn draw_configure(host: &dyn ClientHost, d: &mut dyn DrawContext, st: &State, mouse: [f32; 2]) {
    let Some(Screen::Configure { packet, pending, options, page, level }) = &st.screen else { return };
    let Some(t) = options.get(*page) else { return };
    let (x, y) = origin(st.size);
    blit(d, "interact/request/battle_request", [0.0, 0.0, 113.0, 126.0], [x, y, 113.0, 126.0], WHITE);
    centered(host, d, big(t.title, vec![]), x + 42.0, y + 2.0);
    // The battle type picture (190x120 at half scale) and its blinking overlay.
    let pic = [x + 9.0, y + 23.0, 95.0, 60.0];
    blit(d, &format!("interact/request/{}", t.texture), [0.0, 0.0, 190.0, 120.0], pic, WHITE);
    if st.ticks % BLINK < BLINK / 2 {
        blit(d, &format!("interact/request/{}", t.overlay), [0.0, 0.0, 190.0, 120.0], pic, WHITE);
    }
    centered(host, d, big(&format!("battle.types.{}", t.kind), vec![]), x + 55.0, y + 14.0);
    let team_page = t.option == "TEAM_REQUEST";
    if !team_page {
        let rule = match LEVELS[*level] {
            l if l < 0 => big("challenge.rule.anything_goes", vec![]),
            l => big("challenge.rule.level", vec![Text::literal(l.to_string())]),
        };
        centered(host, d, rule, x + 55.0, y + 75.0);
    }
    centered(host, d, Text::literal(&packet.name).with_style(style(true, true, None)), x + 55.0, y + 87.0);
    let c = t.color;
    blit(d, "interact/request/battle_request_arrows", [0.0, 0.0, 111.0, 5.0], [x + 1.0, y + 106.0, 111.0, 5.0], 0xFF000000 | c);
    for (part, r) in parts(st.size, pending.is_some(), team_page) {
        let hover = hovered(mouse, r);
        match part {
            Part::Request => {
                blit(d, "interact/request/button_request_battle", [0.0, if hover { 19.0 } else { 0.0 }, 69.0, 19.0], r, WHITE);
                centered(host, d, big(t.button, vec![]), r[0] + 35.0, r[1] + 5.0);
            }
            Part::Accept | Part::Decline => {
                let name = if part == Part::Accept { "accept" } else { "decline" };
                blit(d, &format!("interact/request/button_request_{name}"), [0.0, if hover { 19.0 } else { 0.0 }, 34.0, 19.0], r, WHITE);
                blit(d, &format!("interact/request/icon_{name}"), [0.0, 0.0, 21.0, 26.0], [r[0] + 12.0, r[1] + 3.5, 10.5, 13.0], WHITE);
            }
            _ => {
                let tex = match part {
                    Part::PagePrev => "arrow_left",
                    Part::PageNext => "arrow_right",
                    Part::LevelPrev => "label_arrow_left",
                    _ => "label_arrow_right",
                };
                // Drawn at y + (clickHeight - HEIGHT) / 4: the page arrows sit in the middle of their tall area.
                let dy = if r[3] > 8.0 { (96.0 - 16.0) / 4.0 } else { 0.0 };
                blit(d, &format!("interact/request/{tex}"), [0.0, if hover { 16.0 } else { 0.0 }, 9.0, 16.0], [r[0], r[1] + dy, 4.5, 8.0], WHITE);
            }
        }
    }
}

pub fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    let size = d.size();
    let mut g = S.lock().unwrap();
    let Some(st) = g.as_mut() else { return };
    st.size = size;
    match &st.screen {
        Some(Screen::Wheel(p)) => draw_wheel(d, st, p, mouse),
        Some(Screen::Configure { .. }) => draw_configure(host, d, st, mouse),
        None => {}
    }
}

/// A click on the open screen; true when it hit something.
pub fn click(mouse: [f32; 2]) -> bool {
    with(|st| {
        let size = st.size;
        match st.screen.take() {
            Some(Screen::Wheel(p)) => {
                let action = north(st, &p).and_then(|n| n.action);
                if hovered(mouse, northeast_rect(size)) && p.status("TRADE").is_some() {
                    if p.status("TRADE") == Some("AVAILABLE") {
                        crate::trade::client::offer(p.entity);
                        st.close = true;
                    }
                    st.screen = Some(Screen::Wheel(p));
                    return true;
                }
                if !hovered(mouse, north_rect(size)) {
                    st.screen = Some(Screen::Wheel(p));
                    return false;
                }
                match action {
                    Some("battle") => {
                        let screen = configure(st, p);
                        let empty = matches!(&screen, Screen::Configure { options, .. } if options.is_empty());
                        st.screen = Some(screen);
                        st.close = empty;
                    }
                    Some(_) => {
                        // SpectateBattlePacket
                        st.outbox.push(format!("spectate {}", p.target));
                        st.screen = Some(Screen::Wheel(p));
                        st.close = true;
                    }
                    None => st.screen = Some(Screen::Wheel(p)),
                }
                true
            }
            Some(Screen::Configure { packet, pending, options, mut page, mut level }) => {
                let Some(&t) = options.get(page) else { return false };
                let hit = parts(size, pending.is_some(), t.option == "TEAM_REQUEST").into_iter().find(|(_, r)| hovered(mouse, *r)).map(|(p, _)| p);
                let n = options.len();
                let mut done = false;
                match hit {
                    Some(Part::PagePrev) => page = (page + n - 1) % n,
                    Some(Part::PageNext) => page = (page + 1) % n,
                    Some(Part::LevelPrev) => level = (level + LEVELS.len() - 1) % LEVELS.len(),
                    Some(Part::LevelNext) => level = (level + 1) % LEVELS.len(),
                    // onRequest
                    Some(Part::Request) => {
                        st.outbox.push(match t.option {
                            "TEAM_REQUEST" => format!("team {}", packet.target),
                            "TEAM_LEAVE" => "team_leave".into(),
                            _ => format!("challenge {} {} {} {}", packet.target, packet.lead, t.kind, LEVELS[level]),
                        });
                        done = true;
                    }
                    // onResponse: the page's own response (a team page answers a team request).
                    Some(p @ (Part::Accept | Part::Decline)) => {
                        let yes = if p == Part::Accept { 1 } else { 0 };
                        let id = match &pending {
                            Some(Pending::Challenge(id) | Pending::Team(id)) => id.clone(),
                            None => String::new(),
                        };
                        st.outbox.push(if t.option == "TEAM_REQUEST" {
                            format!("team_respond {} {id} {yes}", packet.target)
                        } else {
                            format!("respond {} {id} {} {yes}", packet.target, packet.lead)
                        });
                        done = true;
                    }
                    None => {}
                }
                st.screen = Some(Screen::Configure { packet, pending, options, page, level });
                st.close |= done;
                hit.is_some()
            }
            None => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(options: &[(&str, &str)]) -> Options {
        Options { target: "t".into(), name: "n".into(), lead: "l".into(), options: options.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(), entity: 0, trade_request: false }
    }

    #[test]
    fn wheel_north() {
        let st = State::default();
        assert!(north(&st, &packet(&[])).is_none());
        let n = north(&st, &packet(&[("SINGLE_BATTLE", "TOO_FAR")])).unwrap();
        assert_eq!((n.action, n.tooltip.as_str()), (None, "cobblemon.ui.interact.too_far"));
        assert_eq!(north(&st, &packet(&[("SPECTATE_BATTLE", "AVAILABLE")])).unwrap().action, Some("spectate"));
        assert_eq!(north(&st, &packet(&[("SINGLE_BATTLE", "AVAILABLE"), ("TEAM_REQUEST", "AVAILABLE")])).unwrap().action, Some("battle"));
    }

    #[test]
    fn configure_pages() {
        let mut st = State::default();
        let p = packet(&[("SINGLE_BATTLE", "AVAILABLE"), ("DOUBLE_BATTLE", "AVAILABLE"), ("TEAM_REQUEST", "AVAILABLE")]);
        let Screen::Configure { options, pending, .. } = configure(&st, p.clone()) else { panic!() };
        assert_eq!(options.iter().map(|t| t.option).collect::<Vec<_>>(), ["SINGLE_BATTLE", "DOUBLE_BATTLE", "TEAM_REQUEST"]);
        assert!(pending.is_none());
        st.challenges.insert("t".into(), Challenge { id: "7".into(), kind: "doubles".into(), level: 50 });
        let Screen::Configure { options, level, .. } = configure(&st, p.clone()) else { panic!() };
        assert_eq!((options.len(), options[0].option, LEVELS[level]), (1, "DOUBLE_BATTLE", 50));
        st.team_requests.insert("t".into(), "8".into());
        let Screen::Configure { options, .. } = configure(&st, p) else { panic!() };
        assert_eq!(options[0].option, "TEAM_REQUEST");
    }
}
