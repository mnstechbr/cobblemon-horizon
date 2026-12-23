//! Entry point for the independently installed Explorer package.
use cobblemon::explorer_api::{self as api, Explorer};

mod conditions;
mod explorer;
mod filter;
mod habitat;
mod look;
pub(crate) mod loot;

pub fn install() {
    api::register(Explorer {
        load: explorer::load_explorer,
        device: habitat::variant,
        open: |mode, color| Box::new(habitat::Panel::new(mode).colored(color)),
        overlay: habitat::holds_finder,
        survey: habitat::survey,
        catalogue: habitat::catalogue,
    });
}

#[test]
fn installing_explorer_registers_real_device_handlers() {
    install();
    assert_eq!(
        habitat::variant("cobblemon_explorer:explorer_fishing"),
        Some(("fish", "blue"))
    );
    assert!(habitat::variant("cobblemon:explorer_fishing").is_none());
}
