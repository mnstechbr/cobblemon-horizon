//! The server side of RidingStatsDebugGUI and RideSettingsEditorGUI (RequestOpenRidingStatsDebugGUIHandler,
//! ServerboundUpdateRidingStats/StatRange/SettingsHandler): debug keys on and permission level 2
//! (USE_RIDING_STATS_DEBUG), for the player driving the ride. The screen gets the ride's stats and settings, since the
//! ride runs here; changes reach the live ride and later rides (commands::dev).
use mod_api::{IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, PayloadId, ServerHost, Text};
use serde_json::{json, Map, Value};

use super::boost::STATS;
use super::props::Style;
use super::{party, Job, JOBS, RIDES};

pub const REQUEST: &str = "cobblemon:request_open_riding_stats_debug_gui";
pub const OPEN: &str = "cobblemon:open_riding_stats_debug_gui";
pub const UPDATE: &str = "cobblemon:update_riding_debug";

/// REQUEST (empty) and UPDATE (`{"kind": "stats" | "ranges" | "setting", "style", ...}`), applied on the tick.
pub struct Handler;

impl IPayloadHandler for Handler {
    fn handle(&self, payload: PayloadBytes, ctx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(p) = ctx.player() else { return Ok(()) };
        let v = serde_json::from_slice::<Value>(&payload.0).unwrap_or_else(|_| json!({"kind": "open"}));
        JOBS.lock().unwrap().push(Job::Debug(p.uuid(), v));
        Ok(())
    }
}

pub(super) fn handle(host: &mut dyn ServerHost, player: u128, v: &Value) {
    let open = v["kind"] == "open";
    let Some(p) = host.player(player) else { return };
    // The client only asks while riding a Pokémon.
    if !RIDES.lock().unwrap().iter().any(|r| r.player == player) {
        return;
    }
    let refusal = if !crate::config::get().enableDebugKeys {
        Some("cobblemon.requires_debug_keys")
    } else if p.permission_level(&*host).unwrap_or(0) < 2 {
        Some("cobblemon.requires_permission")
    } else {
        None
    };
    if let Some(key) = refusal {
        if open {
            let _ = p.tell(host, crate::pc::red(Text::translate(key, vec![])));
        }
        return;
    }
    let party = party::load(host, player);
    let mut rides = RIDES.lock().unwrap();
    let Some(r) = rides.iter_mut().find(|r| r.player == player) else { return };
    let Some(mon) = party.iter().find(|m| m.uuid == r.uuid) else { return };
    let key = format!("{}/{}", mon.species, crate::aspects::form(&mon.species, &mon.all_aspects()).map(|f| f.aspects.join(",")).unwrap_or_default());
    let props = &mut r.ctl.props;
    let style = v["style"].as_str().and_then(Style::parse).unwrap_or(Style::Land);
    match v["kind"].as_str().unwrap_or_default() {
        "open" => {
            let mut styles = Map::new();
            // Only the styles the ride has (behaviours[style]).
            for s in Style::ALL.into_iter().filter(|s| props.styles.contains_key(s)) {
                let ranges: Map<String, Value> = STATS.iter().map(|st| (st.to_string(), json!(props.styles[&s].stats.get(*st).copied().unwrap_or([0, 0])))).collect();
                let raw: Map<String, Value> = STATS.iter().map(|st| (st.to_string(), json!(props.raw_stat(st, s)))).collect();
                styles.insert(s.name().into(), json!({"ranges": ranges, "raw": raw, "settings": props.setting_exprs(s)}));
            }
            let current = r.ctl.ctx.as_ref().map_or(Style::Land, |c| c.style);
            let msg = json!({"entity": r.entity, "style": current.name(), "styles": styles}).to_string();
            drop(rides);
            let _ = p.send_payload(host, &PayloadId(OPEN.into()), PayloadBytes(msg.into_bytes()));
            return;
        }
        // overrideRideStat for each stat.
        "stats" => {
            for st in STATS {
                if let Some(x) = v["stats"][st].as_f64() {
                    props.overrides.insert((style, st.to_string()), x);
                    crate::commands::dev::set_ride("stat", &r.uuid, style, st, &json!(x));
                }
            }
        }
        // behaviour.stats.set(stat, min..max) where min < max, for a style the ride has.
        "ranges" => {
            let Some(d) = props.styles.get_mut(&style) else { return };
            for st in STATS {
                let (Some(lo), Some(hi)) = (v["ranges"][st][0].as_i64(), v["ranges"][st][1].as_i64()) else { continue };
                if lo < hi {
                    d.stats.insert(st.to_string(), [lo as i32, hi as i32]);
                    crate::commands::dev::set_ride("range", &key, style, st, &json!([lo, hi]));
                }
            }
        }
        // modifyRideSettingsExpression: a setting that parses.
        "setting" => {
            let (Some(name), Some(expr)) = (v["name"].as_str(), v["expr"].as_str()) else { return };
            let Some(d) = props.styles.get_mut(&style).filter(|_| crate::molang::parse(expr).is_ok()) else { return };
            d.set.insert(name.to_string(), expr.to_string());
            crate::commands::dev::set_ride("set", &key, style, name, &json!(expr));
        }
        _ => return,
    }
    // The controller reads the settings again (Kotlin evaluates them every tick).
    let props = &r.ctl.props;
    if let Some(c) = r.ctl.ctx.as_mut() {
        if let Some(s) = props.settings(c.style) {
            c.settings = s;
        }
    }
}
