//! StructureRequirement.kt tests the keys of the owner's chunk.allReferences.
//! The native HEAD helper observes exactly one synchronous SDK read. It never
//! modifies its return or retains a game reference beyond the helper call.
use super::World;
use mod_api::{Host, LevelRef};
use serde_json::Value;
use std::cell::Cell;

struct Read {
    level: LevelRef,
    pos: [i32; 3],
    names: Option<Vec<String>>,
}

thread_local! {
    static REQUEST: Cell<Option<Read>> = const { Cell::new(None) };
}

struct Restore(Option<Read>);

impl Drop for Restore {
    fn drop(&mut self) {
        REQUEST.set(self.0.take());
    }
}

/// Called by the game-side helper. LevelRef includes the world epoch and
/// runtime dimension generation. No world access for unrelated SDK callers.
#[doc(hidden)]
pub fn capture_structure_references(level: LevelRef, pos: [i32; 3], lookup: &dyn Fn() -> Option<Vec<String>>) {
    let Some(mut read) = REQUEST.take() else { return };
    if read.level == level && read.pos == pos && read.names.is_none() {
        read.names = lookup();
    }
    REQUEST.set(Some(read));
}

pub(super) struct References {
    names: Vec<String>,
    complete: bool,
}

impl References {
    fn query(level: LevelRef, host: &dyn Host, pos: [i32; 3]) -> Self {
        let _restore = Restore(REQUEST.replace(Some(Read { level, pos, names: None })));
        let at = level.structures_at(host, pos);
        let captured = REQUEST.take().and_then(|r| r.names);
        Self::from_read(captured, || at.into_iter().flatten().map(|s| s.structure).collect())
    }

    fn from_read(captured: Option<Vec<String>>, point: impl FnOnce() -> Vec<String>) -> Self {
        let complete = captured.is_some();
        let mut names = captured.unwrap_or_else(point);
        names.sort_unstable();
        names.dedup();
        Self { names, complete }
    }

    // A point match proves membership. An empty point result does not prove
    // absence, even inside a negate. Never offer the wrong Vivillon pattern.
    fn any(&self, mut test: impl FnMut(&str) -> Option<bool>) -> Option<bool> {
        let mut known = self.complete;
        for name in &self.names {
            match test(name) {
                Some(true) => return Some(true),
                Some(false) => {}
                None => known = false,
            }
        }
        known.then_some(false)
    }
}

pub(super) fn check(r: &Value, w: &World) -> Option<bool> {
    let (level, host) = w.level?;
    let refs = w.structures.get_or_init(|| References::query(level, host, w.pos));
    let matches = |cond: &str| refs.any(|id| {
        let Some(tag) = cond.strip_prefix('#') else { return Some(id == cond) };
        let entry = host.registry_entry("minecraft:worldgen/structure", id)?;
        host.registry_entry_in_tag(&entry, tag)
    });
    if let Some(cond) = r["structureCondition"].as_str() {
        if !matches(cond)? {
            return Some(false);
        }
    }
    if let Some(cond) = r["structureAnticondition"].as_str() {
        return matches(cond).map(|present| !present);
    }
    Some(true)
}

#[test]
fn chunk_references_override_point_results_even_outside_the_start_box() {
    let village = "minecraft:village_taiga";
    let refs = References::from_read(Some(vec![village.into(), village.into()]), || vec![]);
    assert_eq!(refs.names.len(), 1);
    assert_eq!(refs.any(|id| Some(id == village)), Some(true));
    assert_eq!(refs.any(|_| None), None);
    let empty = References::from_read(Some(vec![]), || vec![village.into()]);
    assert_eq!(empty.any(|_| Some(true)), Some(false));
}

#[test]
fn point_fallback_proves_presence_only() {
    let refs = References::from_read(None, || vec!["minecraft:village_savanna".into()]);
    assert_eq!(refs.any(|name| Some(name == "minecraft:village_savanna")), Some(true));
    assert_eq!(refs.any(|_| Some(false)), None);
    assert_eq!(References::from_read(None, Vec::new).any(|_| Some(false)), None);
}
