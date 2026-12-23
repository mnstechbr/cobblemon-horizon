//! League owns its campaign, party parser, NPC policy, radar and card, and trainer medicine.
use cobblemon::league_api::{self as api, BattleOptions, Provider};
use mod_api::{ServerHost, Text};
use serde_json::Value;

mod admin;
mod association;
pub(crate) mod blocks;
mod league;
mod league_card;
mod local_teams;
mod loot;
mod prizes;
mod roaming;
mod speech;
mod world;

pub(crate) use association::traded;
pub(crate) fn stop(host: &mut dyn ServerHost) {
    blocks::stop(host);
    world::stop();
    association::stop();
    league::stop();
}
fn roamer(marker: Option<&Value>) -> Option<roaming::Roamer> {
    roaming::get(marker?["roaming"].as_str()?)
}

fn custom_team(class: &str, interaction: Option<&Value>) -> Option<local_teams::Team> {
    local_teams::get(league::index_of(class, interaction)?)
}

fn spawn_level(class: &str) -> Result<Option<u32>, Text> {
    let Some(stage) = league::stage(class) else {
        return Ok(None);
    };
    if local_teams::campaign(0).is_some() {
        return Err(league::tr("visitor", vec![]));
    }
    if !api::enabled() {
        return Err(league::tr("disabled", vec![]));
    }
    Ok(Some(league::level(stage)))
}

fn command(host: &mut dyn ServerHost, player: u128, view: &str, campaign: &str) -> Text {
    match view {
        "association" => league::association(host, player, campaign),
        "card" => league::open_card(host, player).unwrap_or_else(|| Text::literal("")),
        "journey" => league::select_journey(host, player, campaign),
        _ => league::status(host, player),
    }
}

pub(super) fn install() {
    api::install(Provider {
        classes: league::register,
        load: |files| {
            local_teams::load_league(files);
            roaming::load(files);
        },
        tick: world::tick,
        command,
        spawn_level,
        challenge: league::challenge,
        victory: league::victory,
        defeat: league::defeat,
        level_cap: league::experience_cap,
        association: association::open,
        admin: admin::run,
        party: |class, marker| roamer(marker).map(|r| r.build()).or_else(|| custom_team(class, marker).map(|team| team.build())),
        options: |class, marker| {
            if let Some(r) = roamer(marker) {
                return Some(BattleOptions { skill: Some(i64::from(1 + r.level / 22).min(5)), max_items: None, bag: None });
            }
            custom_team(class, marker).map(|team| BattleOptions {
                skill: team.skill,
                max_items: team.max_items,
                bag: team.bag,
            })
        },
        medicine: league::use_medicine,
        use_card: league_card::league_card_click,
        draw: league_card::draw,
        click: league_card::click,
    });
}

#[test]
fn vanilla_npc_passes_through_the_league() {
    assert!(matches!(spawn_level("cobblemon:standard"), Ok(None)));
    assert!(custom_team("cobblemon:standard", None).is_none());
}
