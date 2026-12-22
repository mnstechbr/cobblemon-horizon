//! Essentials is installed once by its own Horizon mod entry.
use cobblemon::essentials_api::{self, Callbacks};

mod capture_xp;
mod indicator;
mod safe_pastures;

pub(super) fn install() {
    essentials_api::register(Callbacks {
        capture_xp: capture_xp::capture_xp,
        protect: safe_pastures::protect,
        cleanup: safe_pastures::cleanup,
        stop: safe_pastures::stop,
        badge: indicator::badge,
        sync: indicator::merge_indicator_records,
        notify: indicator::notify,
        style: indicator::indicator_ball,
        icon_path: indicator::label_ball_path,
        icon: indicator::plate_texture,
    });
}
