//! Adapter for the existing Pokédex screen and scanner payload.
use crate::explorer_api::{self as api, Device};
use mod_api::ServerHost;
use serde_json::Value;

pub(super) use api::{Panel, enabled};

pub(super) fn panel(mode: &'static str, color: &str) -> Option<Box<dyn Panel>> {
    let addon = api::service()?;
    enabled().then(|| (addon.open)(mode, color))
}

pub(super) fn variant(item: &str) -> Option<Device> {
    (api::service()?.device)(item)
}

pub(super) fn survey(host: &dyn ServerHost, player: u128, mode: &str) -> Option<Value> {
    let addon = api::service()?;
    if !crate::config::get().localHabitat {
        return None;
    }
    (addon.survey)(host, player, mode)
}

#[test]
fn explorer_devices_and_panels_require_installed_addon() {
    assert!(!enabled());
    assert!(panel("radar", "red").is_none());
    assert!(variant("cobblemon_explorer:explorer_finder").is_none());
}
