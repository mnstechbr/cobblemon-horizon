//! Entry point for the independently installed Explorer package.
use cobblemon::explorer_api::{self as api, Explorer};

mod explorer;
mod habitat;

pub fn install() {
    api::register(Explorer {
        load: explorer::load_explorer,
        device: habitat::variant,
        open: |mode, color| Box::new(habitat::Panel::new(mode).colored(color)),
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
