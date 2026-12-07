//! EntityExtensions.setPositionSafely: put an entity at a spot, or at the nearest block spot whose box hits the fewest blocks.
use mod_api::{EntityRef, ServerHost};

/// setPositionSafely: `e` goes to `pos`, or to the best block spot within min(ceil(width * 2), 4) blocks.
pub fn place(host: &mut dyn ServerHost, e: EntityRef, pos: [f64; 3]) {
    let Some(level) = e.level(&*host) else { return };
    let size = e.dimensions(&*host).unwrap_or([0.6, 1.0]);
    let at = spot(pos, size, |b| level.has_collisions(&*host, b).unwrap_or(true));
    e.teleport_to(host, at, None);
}

/// The spot for an entity of `size` (width, height) sent to `pos`; `hit` answers whether a box touches a block shape.
pub fn spot(pos: [f64; 3], size: [f64; 2], hit: impl Fn([f64; 6]) -> bool) -> [f64; 3] {
    let [w, h] = size;
    let boxed = |at: [f64; 3], w: f64, lo: f64, hi: f64| [at[0] - w / 2.0, at[1] + lo, at[2] - w / 2.0, at[0] + w / 2.0, at[1] + hi, at[2] + w / 2.0];
    if !hit(boxed(pos, w, 0.0, h)) {
        return pos;
    }
    // findBestBlockPosBFS's box, deflated to 3 wide; Kotlin deflates the height by the width (kept).
    let bw = if w > 3.0 { 3.0 } else { w };
    let (lo, hi) = if h > 3.0 { let d = (w - 3.0) / 2.0; (d, h - d) } else { (0.0, h) };
    let cell = |p: [i32; 3]| [p[0] as f64 + 1e-7, p[1] as f64 + 1e-7, p[2] as f64 + 1e-7, p[0] as f64 + 1.0 - 1e-7, p[1] as f64 + 1.0 - 1e-7, p[2] as f64 + 1.0 - 1e-7];
    let solid = |p: [i32; 3]| hit(cell(p));
    // getBlockCollisions(box).count(): the block cells whose shapes the box touches.
    let score = |p: [i32; 3]| {
        let b = boxed([p[0] as f64 + 0.5, p[1] as f64, p[2] as f64 + 0.5], bw, lo, hi);
        let r = |i: usize| (b[i].floor() as i32)..=((b[i + 3] - 1e-7).floor() as i32);
        let mut n = 0;
        for x in r(0) {
            for y in r(1) {
                for z in r(2) {
                    let c = [x as f64, y as f64, z as f64, x as f64 + 1.0, y as f64 + 1.0, z as f64 + 1.0];
                    let i = [b[0].max(c[0]), b[1].max(c[1]), b[2].max(c[2]), b[3].min(c[3]), b[4].min(c[4]), b[5].min(c[5])];
                    n += hit(i) as u32;
                }
            }
        }
        n
    };
    let radius = ((w * 2.0).ceil() as i32).min(4);
    // Kotlin's toInt truncates toward zero for positives, floors otherwise: both are floor here.
    let center = pos.map(|v| v.floor() as i32);
    let mut queue = std::collections::VecDeque::from([center]);
    let mut seen = std::collections::HashSet::new();
    let (mut best, mut best_score) = (center, u32::MAX);
    const DIRS: [[i32; 3]; 6] = [[0, 1, 0], [0, -1, 0], [1, 0, 0], [-1, 0, 0], [0, 0, 1], [0, 0, -1]];
    while let Some(p) = queue.pop_front() {
        if !seen.insert(p) {
            continue;
        }
        let blocked = solid(p);
        let s = if blocked { u32::MAX } else { score(p) };
        if s == 0 {
            best = p;
            break;
        }
        if s < best_score {
            (best, best_score) = (p, s);
        }
        for d in DIRS {
            let n = [p[0] + d[0], p[1] + d[1], p[2] + d[2]];
            let far = (0..3).map(|i| (n[i] - center[i]).abs()).sum::<i32>() > radius;
            if !far && (blocked || !solid(n)) {
                queue.push_back(n);
            }
        }
    }
    [best[0] as f64 + 0.5, best[1] as f64, best[2] as f64 + 0.5]
}

#[cfg(test)]
mod tests {
    use super::spot;

    /// Ground below y = 0 and a wall at x >= 0.
    fn wall(b: [f64; 6]) -> bool {
        b[3] > 0.0 || b[1] < 0.0
    }

    #[test]
    fn free_spot_stays() {
        assert_eq!(spot([-2.3, 0.0, 0.7], [0.6, 1.0], wall), [-2.3, 0.0, 0.7]);
    }

    #[test]
    fn inside_a_wall_moves_out() {
        let [x, y, _] = spot([0.2, 0.0, 0.5], [0.6, 1.0], wall);
        assert!(x < 0.0 && y == 0.0, "{x} {y}");
        assert!(!wall([x - 0.3, y, 0.2, x + 0.3, y + 1.0, 0.8]));
    }

    #[test]
    fn hugging_a_wall_moves_out() {
        let [x, ..] = spot([-0.1, 0.0, 0.5], [0.6, 1.0], wall);
        assert_eq!(x, -0.5);
    }
}
