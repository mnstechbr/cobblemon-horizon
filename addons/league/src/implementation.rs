//! League owns its campaign, party parser, NPC policy, radar and card, and trainer medicine.
use cobblemon::league_api::{self as api, BattleOptions, Provider};
use mod_api::{ServerHost, Text};
use serde_json::Value;

mod league;
mod league_card;
mod local_teams;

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
        load: local_teams::load_league,
        tick: league::tick,
        command,
        spawn_level,
        challenge: league::challenge,
        victory: league::victory,
        party: |class, marker| custom_team(class, marker).map(|team| team.build()),
        options: |class, marker| {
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
