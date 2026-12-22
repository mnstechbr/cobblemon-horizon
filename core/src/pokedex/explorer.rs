//! Optional catalogue registration and persistence. Only the Pokédex owns its records.
use crate::explorer_api::{self as api, Records};
use mod_api::{Command, ConfigFiles, Holder, ServerHost, Text};

pub(crate) fn load_explorer(files: &dyn ConfigFiles) {
    if let Some(addon) = api::service() {
        (addon.load)(files);
    }
}

pub(super) fn register_commands(commands: &mut Vec<Command>) {
    if api::service().is_none() {
        return;
    }
    let cmd = super::COMMAND;
    commands.push(Command::op(
        &format!("{cmd} catalogue list <player:player>"),
        2,
    ));
    for verb in ["grant", "revoke"] {
        commands.push(Command::op(
            &format!("{cmd} catalogue {verb} <player:player> <species:word>"),
            2,
        ));
    }
}

pub(super) fn catalogue(
    host: &mut dyn ServerHost,
    player: u128,
    records: &mut Records,
    verb: &str,
    id: &str,
) -> Text {
    let Some(addon) = api::service().filter(|_| crate::config::get().localHabitat) else {
        return Text::literal("Explorer disabled");
    };
    let (response, modified) = (addon.catalogue)(host, records, verb, id);
    if modified {
        if super::DEX
            .set(
                host,
                Holder::Player(player),
                super::encode_records(player, records),
            )
            .is_err()
        {
            return Text::literal("Explorer catalogue save failed");
        }
        super::send(host, player, records, true);
    }
    response
}

#[test]
fn no_catalogue_commands_without_explorer() {
    let mut commands = vec![];
    register_commands(&mut commands);
    assert!(commands.is_empty());
}
