//! Local-only leak check: with a `cobblemon-stats.on` file in the game folder, every minute of server ticks
//! appends the length of every Cobblemon table to logs/cobblemon-stats.csv. Without the file nothing runs.
use std::io::Write as _;
use std::sync::atomic::{AtomicU32, Ordering};

static TICKS: AtomicU32 = AtomicU32::new(0);

pub(crate) fn tick() {
    if TICKS.fetch_add(1, Ordering::Relaxed) % 1200 != 0 || !std::path::Path::new("cobblemon-stats.on").exists() {
        return;
    }
    let rows = sizes();
    let path = std::path::Path::new("logs/cobblemon-stats.csv");
    let fresh = !path.exists();
    let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) else { return };
    if fresh {
        let _ = writeln!(f, "unix_secs,{}", rows.iter().map(|r| r.0).collect::<Vec<_>>().join(","));
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let _ = writeln!(f, "{now},{}", rows.iter().map(|r| r.1.to_string()).collect::<Vec<_>>().join(","));
}

fn sizes() -> Vec<(&'static str, usize)> {
    let mut out = Vec::new();
    crate::ai::table_sizes(&mut out);
    crate::ball::table_sizes(&mut out);
    crate::battle::challenge::table_sizes(&mut out);
    crate::battle::debug::table_sizes(&mut out);
    crate::battle::effects::table_sizes(&mut out);
    crate::battle::music::table_sizes(&mut out);
    crate::battle::protocol::table_sizes(&mut out);
    crate::battle::pvp::table_sizes(&mut out);
    crate::battle::script::table_sizes(&mut out);
    crate::battle::wild::table_sizes(&mut out);
    crate::blocks::decor::table_sizes(&mut out);
    crate::blocks::habitat::table_sizes(&mut out);
    crate::blocks::terrain::table_sizes(&mut out);
    crate::boat::table_sizes(&mut out);
    crate::capture::table_sizes(&mut out);
    crate::commands::table_sizes(&mut out);
    crate::commands::tools::table_sizes(&mut out);
    crate::cooking::pot::table_sizes(&mut out);
    crate::evolution::table_sizes(&mut out);
    crate::fishing::table_sizes(&mut out);
    crate::fishing::render::table_sizes(&mut out);
    crate::fossil::table_sizes(&mut out);
    crate::fossil::monitor::table_sizes(&mut out);
    crate::gilded::table_sizes(&mut out);
    crate::interactions::table_sizes(&mut out);
    crate::items::display::table_sizes(&mut out);
    crate::items::effects::table_sizes(&mut out);
    crate::items::eject_button::table_sizes(&mut out);
    crate::items::table_sizes(&mut out);
    crate::items::tm_machine::table_sizes(&mut out);
    crate::npc::battle::table_sizes(&mut out);
    crate::npc::brain::table_sizes(&mut out);
    crate::npc::dialogue::table_sizes(&mut out);
    crate::npc::table_sizes(&mut out);
    crate::npc::player_fns::table_sizes(&mut out);
    crate::npc::render::table_sizes(&mut out);
    crate::particles::table_sizes(&mut out);
    crate::party::drops::table_sizes(&mut out);
    crate::party::heal::table_sizes(&mut out);
    crate::party::table_sizes(&mut out);
    crate::party::sendout::table_sizes(&mut out);
    crate::pasture::table_sizes(&mut out);
    crate::pc::table_sizes(&mut out);
    crate::pokedex::scan::table_sizes(&mut out);
    crate::render::table_sizes(&mut out);
    crate::riding::boost::table_sizes(&mut out);
    crate::riding::table_sizes(&mut out);
    crate::shoulder::table_sizes(&mut out);
    crate::spawn::habitat::table_sizes(&mut out);
    crate::spawn::table_sizes(&mut out);
    crate::starter::table_sizes(&mut out);
    crate::toast::table_sizes(&mut out);
    crate::trade::table_sizes(&mut out);
    crate::world::table_sizes(&mut out);
    out
}
