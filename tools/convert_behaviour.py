#!/usr/bin/env python3
"""Each species' PokemonBehaviour (pokemon/ai/*.kt) with Cobblemon 1.8.4's defaults filled in, for the Pokémon brain
(src/ai). Writes src/ai/data.rs: BEHAVIOUR = {species: {...}} with the short keys below.

  w canWalk, al avoidsLand, ws walkSpeed, sw canSwimInWater, aw avoidsWater, ss swimSpeed, bu canBreatheUnderwater,
  ww canWalkOnWater, sl canSwimInLava, f canFly, fs flySpeedHorizontal, lk canLook,
  ds willDefendSelf, fl willFlee, do willDefendOwner, fm fightsMelee,
  r resting or null: {t times, l [lo, hi] light, d drowsyChance, u rouseChance, b willSleepOnBed, k canSeeSky|null,
    s skyLight|null, fl fluids, bl blocks, bi biomes},
  h herd or null: {m maxSize, d [lo, hi] followDistance, l [[species, tier, ignoresLevel, [lo, hi]|null], ...]}
  ii itemInteract.desiredItems: [[item or #tag, pickupPriority, fullnessValue, returnItem|null, onUseEffect|null], ...]
  ab the behaviours the species' "ai" applies (apply_behaviours), e.g. ["cobblemon:pokemon_eats_grass"]

Gson ignores unknown fields, so do misspelled ones in the species files ("walking", "moving.resting"); so does this.
Run from anywhere: python3 Cobblemon/mod/tools/convert_behaviour.py [--test]
"""
import json
import sys
from pathlib import Path

MOD = Path(__file__).resolve().parents[1]
SPECIES = MOD.parent / "java-original/common/src/main/resources/data/cobblemon/species"


def num(v, default):
    """Speeds are Molang expressions; a plain number (or numeric string) is all the data uses."""
    try:
        return float(v)
    except (TypeError, ValueError):
        return default


def int_range(v, default):
    """Kotlin IntRange from "a-b" (IntRangeAdapter); a single number is a..a."""
    if v is None:
        return default
    s = str(v).strip()
    if "-" in s[1:]:
        a, b = s[0] + s[1:].split("-", 1)[0], s[1:].split("-", 1)[1]
        return [int(a), int(b)]
    return [int(s), int(s)]


def behaviour(b):
    mv, rest, combat, herd = b.get("moving", {}), b.get("resting", {}), b.get("combat", {}), b.get("herd", {})
    walk, swim, fly = mv.get("walk", {}), mv.get("swim", {}), mv.get("fly", {})
    out = {
        "w": walk.get("canWalk", True), "al": walk.get("avoidsLand", False), "ws": num(walk.get("walkSpeed"), 0.35),
        "sw": swim.get("canSwimInWater", True), "aw": swim.get("avoidsWater", False), "ss": num(swim.get("swimSpeed"), 0.3),
        "bu": swim.get("canBreatheUnderwater", False), "ww": swim.get("canWalkOnWater", False),
        "sl": swim.get("canSwimInLava", False),
        "f": fly.get("canFly", False), "fs": num(fly.get("flySpeedHorizontal"), 0.3), "lk": mv.get("canLook", True),
        "ds": combat.get("willDefendSelf", False), "fl": combat.get("willFlee", True),
        "do": combat.get("willDefendOwner", False), "fm": combat.get("fightsMelee", True),
        "r": None, "h": None,
        "ii": [[d.get("item"), d.get("pickupPriority", 0), d.get("fullnessValue", 0), d.get("returnItem"), d.get("onUseEffect")]
               for d in b.get("itemInteract", {}).get("desiredItems", []) if d.get("item")],
    }
    if rest.get("canSleep", False):
        try:
            light = int_range(rest.get("light"), [0, 15])
        except ValueError:
            light = [0, 15]
        out["r"] = {
            "t": rest.get("times", ["night"]) if isinstance(rest.get("times"), list) else [rest.get("times", "night")],
            "l": light, "d": num(rest.get("drowsyChance"), 1 / 30), "u": num(rest.get("rouseChance"), 1 / 240),
            "b": rest.get("willSleepOnBed", False), "k": rest.get("canSeeSky"),
            "s": int_range(rest.get("skyLight"), None), "fl": rest.get("fluids", []), "bl": rest.get("blocks", []),
            "bi": rest.get("biomes", []),
        }
    leaders = herd.get("toleratedLeaders", [])
    if leaders or herd.get("maxSize", 0):
        out["h"] = {
            "m": herd.get("maxSize", 0), "d": int_range(herd.get("followDistance"), [4, 8]),
            "l": [[l["pokemon"], l.get("tier", 0), l.get("ignoresLevel", False), int_range(l.get("followDistance"), None)]
                  for l in leaders],
        }
    return out


def applied(sp):
    """The species' "ai" configurations: the behaviours its apply_behaviours entries name."""
    out = []
    for c in sp.get("ai", []):
        if c.get("type", "").split(":")[-1] == "apply_behaviours":
            out += [b if ":" in b else f"cobblemon:{b}" for b in c.get("behaviours", [])]
    return out


def hates(sp):
    """The species' hate_entity tasks (add_tasks_to_activity, idle): [entityCondition, chance or None, range]."""
    out = []
    for c in sp.get("ai", []):
        if c.get("type", "").split(":")[-1] != "add_tasks_to_activity" or c.get("activity", "idle") != "idle":
            continue
        for tasks in c.get("tasksByPriority", {}).values():
            for t in tasks:
                if isinstance(t, dict) and t.get("type", "").split(":")[-1] == "hate_entity":
                    out.append([t.get("entityCondition", "true"), t.get("chance"), num(t.get("range"), 24)])
    return out


def selftest():
    d = behaviour({})
    assert d["w"] and d["sw"] and not d["f"] and d["fl"] and not d["ds"] and d["ws"] == 0.35 and d["r"] is None and d["h"] is None
    assert int_range("0-4", None) == [0, 4] and int_range(-1, None) == [-1, -1] and int_range("4..8".replace("..", "-"), None) == [4, 8]
    d = behaviour({"moving": {"walk": {"walkSpeed": "0.18", "canWalk": False}, "fly": {"canFly": True}, "walking": {"x": 1}},
                   "resting": {"canSleep": True, "light": "0-4", "times": ["day"], "drowsyChance": 0.0033},
                   "herd": {"maxSize": 5, "toleratedLeaders": [{"pokemon": "kricketune", "tier": 1}]}})
    assert d["ws"] == 0.18 and not d["w"] and d["f"]
    assert d["r"] == {"t": ["day"], "l": [0, 4], "d": 0.0033, "u": 1 / 240, "b": False, "k": None, "s": None, "fl": [], "bl": [], "bi": []}
    assert d["h"] == {"m": 5, "d": [4, 8], "l": [["kricketune", 1, False, None]]}
    d = behaviour({"itemInteract": {"desiredItems": [{"item": "minecraft:diamond", "pickupPriority": 2, "fullnessValue": 5,
                                                      "onUseEffect": "q.entity.heal(10)"}, {"pickupPriority": 1}]}})
    assert d["ii"] == [["minecraft:diamond", 2, 5, None, "q.entity.heal(10)"]]
    assert applied({"ai": [{"type": "apply_behaviours", "behaviours": ["cobblemon:pokemon_fox"]}, {"type": "x"}]}) == ["cobblemon:pokemon_fox"]
    assert hates({"ai": [{"type": "cobblemon:add_tasks_to_activity", "activity": "idle", "tasksByPriority": {
        "7": [{"type": "cobblemon:hate_entity", "entityCondition": "q.entity.is_pokemon", "chance": 1.0}], "8": ["melee_attack"]}}]}) \
        == [["q.entity.is_pokemon", 1.0, 24]]
    assert hates({"ai": [{"type": "cobblemon:add_tasks_to_activity", "activity": "fight", "tasksByPriority": {
        "7": [{"type": "hate_entity"}]}}]}) == [] and hates({}) == []
    print("selftest ok")


if __name__ == "__main__":
    selftest()
    if "--test" in sys.argv:
        sys.exit()
    known = {f.stem for f in (MOD / "data/cobblemon/horizon/entity_type").glob("*.json")}
    out = {}
    for f in sorted(SPECIES.glob("*/*.json")):
        if f.stem in known:
            sp = json.loads(f.read_text())
            # shortcut: forms with a behaviour of their own use the species' (none of the ported forms differ in a way the brain reads).
            form = sp if "hitbox" in sp else (sp.get("forms") or [{}])[0]
            out[f.stem] = behaviour(sp.get("behaviour") or form.get("behaviour") or {})
            out[f.stem]["ab"] = applied(sp)
            if hates(sp):
                out[f.stem]["he"] = hates(sp)
    text = json.dumps(out, separators=(",", ":"), sort_keys=True)
    assert '"###' not in text
    path = MOD / "src/ai/data.rs"
    path.parent.mkdir(exist_ok=True)
    path.write_text(f'//! Generated by tools/convert_behaviour.py.\npub const BEHAVIOUR: &str = r###"{text}"###;\n')
    print(f"{len(out)} behaviours -> {path}")
