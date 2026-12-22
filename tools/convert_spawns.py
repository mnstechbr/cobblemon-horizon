#!/usr/bin/env python3
"""Writes src/spawn/spawns.rs from Cobblemon's resources, for src/spawn/mod.rs and src/spawn/wild.rs:
JSON, spawn_pool_world's Pokémon and empty details with their presets merged (SpawnDetailPreset.apply,
MergeMode.INSERT), each condition cut to the fields its spawnable position type reads, known structure tags expanded and unresolved tags kept for the live registry:
  detail: {"s": species or null (empty), "p": position type, "b": bucket, "w": weight, "l": [min, max],
           "z": [width, height], "q": full PokemonProperties when more than the species ("vulpix alolan"),
           "r": the detail's own drop table (PokemonSpawnDetail.drops) in gen_drops.py's `amount|entries` form, "c": [cond], "a": [cond], "m": [[multiplier, cond]]}
  herd detail (PokemonHerdSpawnDetail, spawn_pool_world/herds): "s" null, "n": its id, "x": maxHerdSize, "d": minDistanceBetweenSpawns,
           "h": [[properties, weight, levelRange or null, levelRangeOffset or null, herdLevelRange or null, maxTimes, isLeader,
                  isFollower, heldItem or null, [width, height]]], "l" the herd level range.
BEHAVIOUR, each species' wild AI flags (FormPokemonBehaviour): {species: [walk, fly, swim, breathes, avoids_land,
  walks_on_water, flees, defends, [times, light_min, light_max, drowsy, rouse] or null]}.
Fishing details ("p": "fishing") keep FishingSpawningCondition's rod, lure, bait and rodType fields for
src/spawn/fishing.rs. isPokeSnack stays (true: only a Poké Snack's spawner meets it). Dropped: rod/lure/bait conditions on
natural spawns, which no natural position can meet. Run with --test for the selftest."""
import json, math, pathlib, re, sys
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import gen_drops
MOD = pathlib.Path(__file__).resolve().parent.parent
RES = MOD.parent.parent / "java-original/common/src/main/resources/data"
if not RES.exists():
    RES = MOD.parent / "java-original/common/src/main/resources/data"
POOL = RES / "cobblemon/spawn_pool_world"
PRESETS = RES / "cobblemon/spawn_detail_presets"
SPECIES = RES / "cobblemon/species"
LISTS = ("biomes", "structures", "neededNearbyBlocks", "neededBaseBlocks", "dimensions", "markers")
SINGLES = ("moonPhase", "canSeeSky", "minX", "minY", "minZ", "maxX", "maxY", "maxZ", "minLight", "maxLight", "minSkyLight", "maxSkyLight",
           "isRaining", "isThundering", "timeRange", "isSlimeChunk", "isPokeSnack", "minHeight", "maxHeight", "minDepth", "maxDepth",
           "fluidIsSource", "fluid")
# The fields each spawnable position type's condition class has (Gson ignores the rest).
BASE = {"dimensions", "biomes", "moonPhase", "canSeeSky", "minX", "minY", "minZ", "maxX", "maxY", "maxZ", "minLight", "maxLight",
        "minSkyLight", "maxSkyLight", "isRaining", "isThundering", "timeRange", "structures", "isSlimeChunk", "markers", "isPokeSnack"}
AREA = BASE | {"minHeight", "maxHeight", "neededNearbyBlocks"}
FIELDS = {"grounded": AREA | {"neededBaseBlocks"}, "seafloor": AREA | {"neededBaseBlocks"}, "lavafloor": AREA | {"neededBaseBlocks"},
          "submerged": AREA | {"minDepth", "maxDepth", "fluidIsSource", "fluid"}, "surface": AREA | {"minDepth", "maxDepth", "fluid"},
          "fishing": BASE | {"neededNearbyBlocks", "minLureLevel", "maxLureLevel", "bait", "rodType", "rod"}}
ROD = ("minLureLevel", "maxLureLevel", "rodType", "bait", "rod")
# Vanilla structure tags the data names (the vanilla data pack isn't on disk).
VANILLA = {
    "minecraft:village": ["minecraft:village_plains", "minecraft:village_desert", "minecraft:village_savanna", "minecraft:village_snowy", "minecraft:village_taiga"],
    "minecraft:ruined_portal": ["minecraft:ruined_portal", "minecraft:ruined_portal_desert", "minecraft:ruined_portal_jungle", "minecraft:ruined_portal_swamp",
                                "minecraft:ruined_portal_mountain", "minecraft:ruined_portal_ocean", "minecraft:ruined_portal_nether"],
    "minecraft:shipwreck": ["minecraft:shipwreck", "minecraft:shipwreck_beached"],
    "minecraft:ocean_ruin": ["minecraft:ocean_ruin_cold", "minecraft:ocean_ruin_warm"],
    "minecraft:mineshaft": ["minecraft:mineshaft", "minecraft:mineshaft_mesa"],
}


def structure_tag(tag, seen=()):
    if tag in VANILLA:
        return VANILLA[tag]
    ns, path = tag.split(":")
    f = RES / ns / "tags/worldgen/structure" / f"{path}.json"
    if not f.exists() or tag in seen:
        return []
    out = []
    for v in json.loads(f.read_text())["values"]:
        v = v["id"] if isinstance(v, dict) else v
        out += structure_tag(v[1:], seen + (tag,)) if v.startswith("#") else [v]
    return out


def merge(base, preset):
    """SpawningCondition.copyFrom with INSERT: lists concatenate, single values keep the base's."""
    out = dict(base)
    for k, v in preset.items():
        if k in LISTS:
            out[k] = (out.get(k) or []) + v
        elif k not in out and k in SINGLES:
            out[k] = v
    return out


def clean(c, pos):
    """The condition as the runtime reads it for `pos`, or None when nothing a natural spawn sees can meet it."""
    if pos != "fishing" and any(k in c for k in ROD):
        return None
    c = {k: v for k, v in c.items() if k in FIELDS[pos] and not (k == "isSlimeChunk" and v is False)}
    if "structures" in c:
        ids = []
        for s in c["structures"]:
            # An optional datapack can supply tags absent from this checkout. Keep
            # the predicate even on anticonditions; the server resolves it per attempt.
            ids += (structure_tag(s[1:]) or [s]) if s.startswith("#") else [s]
        if not ids:
            return None  # an explicitly empty structure list
        c["structures"] = sorted(set(ids))
    if isinstance(c.get("moonPhase"), (str, int)):
        c["moonPhase"] = phases(str(c["moonPhase"]))
    return c


MOON = {"crescent": [3, 5], "gibbous": [1, 7], "full": [0], "new": [4], "quarter": [2, 6], "waxing": [5, 7], "waning": [1, 3]}


def phases(text):
    """IntRangesAdapter over MoonPhaseRange: names, "a" or "a-b", comma separated."""
    out = []
    for part in text.split(","):
        part = part.strip()
        if part in MOON:
            out += MOON[part]
        else:
            lo, _, hi = part.partition("-")
            out += range(int(lo), int(hi or lo) + 1)
    return sorted(set(out))


def size(form):
    """PokemonSpawnDetail's default width/height: ceil(hitbox * baseScale)."""
    hb, scale = form.get("hitbox", {"width": 1, "height": 1}), form.get("baseScale", 1)
    return [math.ceil(hb["width"] * scale), math.ceil(hb["height"] * scale)]


def behaviour(b):
    """FormPokemonBehaviour with Cobblemon's defaults, as the auto behaviours read it."""
    mv, rest, combat = b.get("moving", {}), b.get("resting", {}), b.get("combat", {})
    walk, swim, fly = mv.get("walk", {}), mv.get("swim", {}), mv.get("fly", {})
    sleep = None
    if rest.get("canSleep", False):
        light = str(rest.get("light", "0-15"))
        lo, hi = (int(x) for x in light.split("-")) if light[:1].isdigit() else (0, 15)  # one species has light: -1
        sleep = [",".join(rest.get("times", ["night"])), lo, hi, rest.get("drowsyChance", 1 / 30), rest.get("rouseChance", 1 / 240)]
    return [walk.get("canWalk", True), fly.get("canFly", False), swim.get("canSwimInWater", True) and not swim.get("avoidsWater", False),
            swim.get("canBreatheUnderwater", False), walk.get("avoidsLand", False), swim.get("canWalkOnWater", False),
            combat.get("willFlee", True), combat.get("willDefendSelf", False), sleep]


def rng(v, default=None):
    """IntRangeAdapter: "a-b" or "a" (a negative start such as "-3-3" keeps its sign)."""
    if v is None:
        return default
    m = re.fullmatch(r"\s*(-?\d+)\s*(?:-\s*(-?\d+))?\s*", str(v))
    return [int(m[1]), int(m[2] if m[2] is not None else m[1])]


def herdable(h, sizes):
    sp = h["pokemon"].split()[0].lower()
    return [h["pokemon"].strip(), h.get("weight", 1), rng(h.get("levelRange")), rng(h.get("levelRangeOffset")), rng(h.get("herdLevelRange")),
            h.get("maxTimes", 10), h.get("isLeader", False), h.get("isFollower", True), h.get("heldItem"), sizes.get(sp, [1, 1])]


def details(pools, presets, sizes):
    out = []
    for pool in pools:
        if not pool.get("enabled", True) or pool.get("neededInstalledMods"):
            continue
        for d in pool["spawns"]:
            conds = [d["condition"]] if "condition" in d else list(d.get("conditions", []))
            antis = [d["anticondition"]] if "anticondition" in d else list(d.get("anticonditions", []))
            mults = d.get("weightMultipliers") or ([d["weightMultiplier"]] if "weightMultiplier" in d else [])
            pos = d.get("spawnablePositionType", d.get("context"))
            for p in d.get("presets", []):
                pr = presets[p]
                pos = pr.get("spawnablePositionType", pr.get("context", pos))
                mults = mults + pr.get("weightMultipliers", [])
                if "condition" in pr:
                    conds = [merge(c, pr["condition"]) for c in conds] or [pr["condition"]]
                if "anticondition" in pr:
                    antis = antis + [pr["anticondition"]]
            if pos not in FIELDS:
                continue
            herd = None
            if d["type"] == "pokemon-herd":
                # isValid: every herdable has a species (here: one this port has).
                if not d.get("herdablePokemon") or any(h["pokemon"].split()[0].lower() not in sizes for h in d["herdablePokemon"]):
                    continue
                herd = [herdable(h, sizes) for h in d["herdablePokemon"]]
                sp = None
            elif d["type"] == "empty":
                sp = None
            elif d["type"] != "pokemon" or d["pokemon"].split()[0] not in sizes:
                continue
            else:
                sp = d["pokemon"].split()[0]
            cs = [clean(c, pos) for c in conds]
            if conds and not any(c is not None for c in cs):
                continue
            lv = rng(d.get("level", d.get("levelRange")), [1, 100] if herd else [1, 1])
            out.append({
                "s": sp, "p": pos, "b": d["bucket"], "w": d["weight"], "l": lv, "z": sizes.get(sp, [1, 1]),
                **({"n": d.get("id", ""), "x": d.get("maxHerdSize", 10), "d": d.get("minDistanceBetweenSpawns", 1), "h": herd} if herd else {}),
                **({"q": d["pokemon"].strip()} if sp and " " in d["pokemon"].strip() else {}),
                **({"r": gen_drops.table(d["drops"])} if sp and "drops" in d else {}),
                "c": [c for c in cs if c is not None], "a": [c for c in (clean(a, pos) for a in antis) if c is not None],
                "m": [[m["multiplier"], c] for m in mults if (c := clean(m.get("condition", {}), pos)) is not None],
            })
    return out


def selftest():
    assert merge({"biomes": ["a"], "minY": 1}, {"biomes": ["b"], "minY": 5, "fluid": "#minecraft:water"}) == {"biomes": ["a", "b"], "minY": 1, "fluid": "#minecraft:water"}
    assert clean({"fluid": "#minecraft:water", "neededBaseBlocks": ["x"], "minY": 3}, "submerged") == {"fluid": "#minecraft:water", "minY": 3}
    assert clean({"fluid": "#minecraft:water", "neededBaseBlocks": ["x"]}, "grounded") == {"neededBaseBlocks": ["x"]}
    assert clean({"isPokeSnack": True}, "grounded") == {"isPokeSnack": True} and clean({"moonPhase": "0,4"}, "surface") == {"moonPhase": [0, 4]}
    assert rng("-3-3") == [-3, 3] and rng("33-100") == [33, 100] and rng("5") == [5, 5] and rng(None, [1, 1]) == [1, 1]
    herd = {"type": "pokemon-herd", "id": "h-1", "spawnablePositionType": "grounded", "bucket": "boss", "weight": 100, "levelRange": "33-100",
            "maxHerdSize": 7, "herdablePokemon": [{"pokemon": "magikarp alpha=true", "isLeader": True, "isFollower": False, "maxTimes": 1, "weight": 10},
                                                   {"pokemon": "magikarp", "levelRangeOffset": "-3-3", "weight": 80}]}
    got = details([{"spawns": [herd]}], {}, {"magikarp": [1, 1]})
    assert got == [{"s": None, "p": "grounded", "b": "boss", "w": 100, "l": [33, 100], "z": [1, 1], "n": "h-1", "x": 7, "d": 1,
                    "h": [["magikarp alpha=true", 10, None, None, None, 1, True, False, None, [1, 1]],
                          ["magikarp", 80, None, [-3, 3], None, 10, False, True, None, [1, 1]]], "c": [], "a": [], "m": []}], got
    assert size({"hitbox": {"width": 0.8, "height": 2.1}, "baseScale": 0.8}) == [1, 2] and size({}) == [1, 1]
    assert behaviour({}) == [True, False, True, False, False, False, True, False, None]
    assert behaviour({"moving": {"walk": {"canWalk": False}, "fly": {"canFly": True}, "swim": {"avoidsWater": True}},
                      "resting": {"canSleep": True, "light": "0-4", "times": ["any"], "drowsyChance": 0.1, "rouseChance": 0.2},
                      "combat": {"willFlee": False, "willDefendSelf": True}}) == [False, True, False, False, False, False, False, True, ["any", 0, 4, 0.1, 0.2]]
    pools = [{"spawns": [
        {"type": "pokemon", "pokemon": "magikarp", "presets": ["water"], "spawnablePositionType": "submerged", "bucket": "common", "weight": 5, "level": "2-9",
         "condition": {"biomes": ["#x"], "neededBaseBlocks": ["y"]}},
        {"type": "empty", "presets": ["lava"], "spawnablePositionType": "surface", "bucket": "common", "weight": 200},
        {"type": "pokemon", "pokemon": "magikarp", "spawnablePositionType": "fishing", "bucket": "common", "weight": 1},
        {"type": "pokemon", "pokemon": "vulpix alolan", "spawnablePositionType": "grounded", "bucket": "common", "weight": 1}]}]
    got = details(pools, {"water": {"condition": {"fluid": "#minecraft:water"}}, "lava": {"condition": {"fluid": "#minecraft:lava"}}}, {"magikarp": [1, 1]})
    assert got == [
        {"s": "magikarp", "p": "submerged", "b": "common", "w": 5, "l": [2, 9], "z": [1, 1], "c": [{"biomes": ["#x"], "fluid": "#minecraft:water"}], "a": [], "m": []},
        {"s": None, "p": "surface", "b": "common", "w": 200, "l": [1, 1], "z": [1, 1], "c": [{"fluid": "#minecraft:lava"}], "a": [], "m": []},
        {"s": "magikarp", "p": "fishing", "b": "common", "w": 1, "l": [1, 1], "z": [1, 1], "c": [], "a": [], "m": []}], got
    assert clean({"minLureLevel": 2, "fluid": "#minecraft:water", "bait": "cobblemon:oran_berry"}, "fishing") == {"minLureLevel": 2, "bait": "cobblemon:oran_berry"}
    assert clean({"minLureLevel": 2}, "surface") is None
    assert phases("1-3,full") == [0, 1, 2, 3] and phases("waning") == [1, 3]
    for tag in ("#test:unresolved", "#test:other"):
        assert clean({"structures": [tag]}, "grounded") == {"structures": [tag]}
        assert clean({"structures": ["minecraft:fortress", tag, tag]}, "grounded") == {"structures": [tag, "minecraft:fortress"]}
    blocked = {"structures": ["#test:sanctum"]}
    required = {"structures": ["#test:ruins"]}
    got = details([{"spawns": [dict(herd, condition=required, anticondition=blocked)]}], {}, {"magikarp": [1, 1]})
    assert len(got) == 1 and got[0]["c"] == [required] and got[0]["a"] == [blocked]
    assert clean({"structures": []}, "grounded") is None
    assert clean({"structures": ["#minecraft:village"]}, "grounded") == {"structures": sorted(VANILLA["minecraft:village"])}
    print("selftest ok")


if __name__ == "__main__":
    selftest()
    if "--test" in sys.argv:
        sys.exit()
    known = {f.stem for f in (MOD / "data/cobblemon/horizon/entity_type").glob("*.json")}
    forms, beh = {}, {}
    for f in SPECIES.glob("*/*.json"):
        if f.stem in known:
            sp = json.loads(f.read_text())
            form = sp if "hitbox" in sp else (sp.get("forms") or [{}])[0]
            forms[f.stem] = size(form)
            beh[f.stem] = behaviour(sp.get("behaviour") or form.get("behaviour") or {})
    out = details([json.loads(f.read_text()) for f in sorted(POOL.glob("*.json")) + sorted(POOL.glob("herds/*.json"))],
                  {f.stem: json.loads(f.read_text()) for f in PRESETS.glob("*.json")}, forms)
    path = MOD / "src/spawn/spawns.rs"  # a .rs file: the native build copies only Rust sources.
    text, btext = json.dumps(out, separators=(",", ":")), json.dumps(beh, separators=(",", ":"), sort_keys=True)
    assert '"###' not in text + btext
    path.write_bytes((f'//! Generated by tools/convert_spawns.py.\npub const JSON: &str = r###"{text}"###;\n'
                    f'pub const BEHAVIOUR: &str = r###"{btext}"###;\n').encode("utf-8"))
    from collections import Counter
    print(f"{len(out)} details ({sum(1 for d in out if 'h' in d)} herds) {dict(Counter(d['p'] for d in out))}, {len(beh)} behaviours -> {path}")
