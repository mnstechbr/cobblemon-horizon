#!/usr/bin/env python3
"""Writes src/riding/data.rs (one JSON string): Cobblemon 1.8.4's riding data.
- "settings": data/cobblemon/ride_settings/<name>.json per behaviour (CobblemonRideSettings, the global defaults every
  species setting falls back to), Molang expressions kept as strings.
- "species": per species with riding behaviours, keyed by form aspects ("" = the species, "hisuian" = a form whose own
  `riding` replaces it, as FormData.riding does): seats (count), and per RidingStyle the behaviour key, stat ranges and
  the species' own setting overrides (only fields the settings class has, as Gson reads them). Also the species'
  walkSpeed (HorseBehaviour.getWalkSpeed) and whether it is a pure flier (PokemonEntity.onGround is then false).
  "locs": each seat's locator (Seat.locator, else seat_<n>) in the rest pose of the model the resolver gives that form,
  in blocks before baseScale, turned to the entity's frame (facing +z, so Bedrock z is negated); null when the model
  has no such locator (PokemonClientDelegate.positionRider then leaves the rider where it is).
A `riding` without `behaviours` (the old `behaviour`/`stats` layout some forms still carry) or without seats can't be
ridden, so it is written with no styles. Run with --selftest to check the output against known entries."""
import json, pathlib, sys
MOD = pathlib.Path(__file__).resolve().parent.parent
RES = MOD.parent.parent / "java-original/common/src/main/resources/data/cobblemon"
if not RES.exists():  # run from mod/ rather than wt/<branch>/
    RES = MOD.parent / "java-original/common/src/main/resources/data/cobblemon"
BEDROCK = RES.parent.parent / "assets/cobblemon/bedrock/pokemon"
OUT = MOD / "src/riding/data.rs"
STYLES = ("LAND", "LIQUID", "AIR")
STATS = ("ACCELERATION", "SKILL", "SPEED", "STAMINA", "JUMP")


def expr(v):
    if isinstance(v, bool):
        return "true" if v else "false"
    return str(v)


def stat_range(v):
    # IntRange from "45-75" (or a lone number)
    s = str(v).strip()
    lo, _, hi = s.partition("-")
    lo = int(lo)
    return [lo, int(hi) if hi else lo]


def geo_locators():
    """Every locator of every Pokémon model: model id (`tropius.geo`) -> locator -> [x, y, z] in model pixels."""
    out = {}
    for f in sorted((BEDROCK / "models").glob("*/*.json")):
        try:
            d = json.loads(f.read_text())
        except ValueError:
            continue
        for g in d.get("minecraft:geometry", []):
            # VaryingModelRepository names a model by its file (milotic_male.geo.json's identifier says milotic_female)
            locs = out.setdefault(f.name.removesuffix(".json"), {})
            for b in g.get("bones", []):
                for name, v in (b.get("locators") or {}).items():
                    locs[name] = v["offset"] if isinstance(v, dict) else v
    return out


def resolver_models():
    """Species -> [(aspects, model id)] in resolver order (VaryingModelRepository: later matching variations win)."""
    out = {}
    files = sorted((BEDROCK / "resolvers").glob("*/*.json"), key=lambda f: (f.parent.name, json.loads(f.read_text()).get("order", 0)))
    for f in files:
        d = json.loads(f.read_text())
        sp = d["species"].split(":")[-1]
        for v in d.get("variations", []):
            if "model" in v:
                out.setdefault(sp, []).append((set(v.get("aspects", [])), v["model"].split(":")[-1]))
    return out


def seat_locs(seats, species, aspects, models, locators):
    model = None
    for need, m in models.get(species, []):
        if need <= aspects:
            model = m
    locs = locators.get(model, {})
    res = []
    for i, seat in enumerate(seats):
        name = seat.get("locator") or f"seat_{i + 1}"
        v = locs.get(name)
        res.append(None if v is None else [round(v[0] / 16, 5), round(v[1] / 16, 5), round(-v[2] / 16, 5)])
    return res


def riding(r, settings, species="", aspects=frozenset(), models=None, locators=None):
    seats = len(r.get("seats", []))
    styles = {}
    for style, b in (r.get("behaviours") or {}).items():
        key = b["key"].split("/")[-1]
        if style not in STYLES or key not in settings:
            print(f"skip behaviour {style} {b['key']}", file=sys.stderr)
            continue
        fields = settings[key]
        stats = {s.upper(): stat_range(v) for s, v in (b.get("stats") or {}).items() if s.upper() in STATS}
        own = {k: expr(v) for k, v in b.items() if k in fields}
        styles[style] = {"key": key, "stats": stats, "set": own}
    locs = seat_locs(r.get("seats", []), species, set(aspects), models or {}, locators or {})
    return {"seats": seats, "styles": styles, "locs": locs}


def build():
    settings = {}
    for f in sorted((RES / "ride_settings").glob("*.json")):
        settings[f.stem] = {k: expr(v) for k, v in json.loads(f.read_text()).items()}
    species = {}
    models, locators = resolver_models(), geo_locators()
    for f in sorted((RES / "species").glob("*/*.json")):
        d = json.loads(f.read_text())
        if not (d.get("riding") or {}).get("behaviours") and not any(fm.get("riding") for fm in d.get("forms", [])):
            continue
        walk = d.get("behaviour", {}).get("moving", {}).get("walk", {})
        fly = d.get("behaviour", {}).get("moving", {}).get("fly", {})
        entry = {
            "walk": float(walk.get("walkSpeed", 0.35)),
            "flier": not walk.get("canWalk", True) and fly.get("canFly", False),
            "forms": {"": riding(d.get("riding") or {}, settings, f.stem, (), models, locators)},
        }
        for fm in d.get("forms", []):
            if "riding" in fm:
                entry["forms"][",".join(fm.get("aspects", []))] = riding(fm["riding"], settings, f.stem, fm.get("aspects", []), models, locators)
        species[f.stem] = entry
    return {"settings": settings, "species": species}


def selftest(data):
    s = data["settings"]
    assert s["horse"]["speedExpr"] == "q.get_ride_stats('SPEED', 'LAND', 1.2, 0.1)", s["horse"]
    assert s["boat"]["surfaceLevelOffset"] == "0" and s["jet"]["gravity"] == "0"
    assert len(s) == 13, sorted(s)
    char = data["species"]["charizard"]
    base = char["forms"][""]
    assert base["seats"] == 1 and set(base["styles"]) == {"AIR", "LAND"}, base
    assert base["styles"]["AIR"] == {"key": "bird", "set": {}, "stats": {
        "ACCELERATION": [45, 75], "JUMP": [30, 65], "SKILL": [55, 85], "SPEED": [30, 65], "STAMINA": [45, 75]}}, base
    assert base["styles"]["LAND"]["stats"]["SPEED"] == [25, 40]
    # Mega-X still has the old layout: no behaviours, so it can't be ridden
    assert char["forms"]["mega_x"]["styles"] == {}, char["forms"]["mega_x"]
    keys = {st["key"] for sp in data["species"].values() for r in sp["forms"].values() for st in r["styles"].values()}
    assert keys == {"horse", "bird", "hover", "jet", "rocket", "dolphin", "submarine", "boat"}, keys
    over = [st["set"] for sp in data["species"].values() for r in sp["forms"].values() for st in r["styles"].values() if st["set"]]
    assert {"canJump": "false", "canSprint": "false"} in over and any("hitboxBreachPercentage" in o for o in over), over
    assert all(set(o) <= {"canJump", "canSprint", "surfaceLevelOffset", "hitboxBreachPercentage", "gravity"} for o in over), over
    assert "tauros" in data["species"] and "blaze-breed,paldean" in data["species"]["tauros"]["forms"]
    trop = data["species"]["tropius"]["forms"][""]
    assert trop["seats"] == 2 and trop["locs"] == [[0, 1.78125, -0.03125], [0, 1.76875, -0.90625]], trop["locs"]
    assert data["species"]["milotic"]["forms"][""]["locs"] == [[0, 0, -0.28125]], data["species"]["milotic"]
    wail = data["species"]["wailord"]["forms"][""]
    assert len(wail["locs"]) == 19 and all(l is not None for l in wail["locs"]), wail["locs"]
    missing = sum(1 for sp in data["species"].values() for r in sp["forms"].values() if r["styles"] for l in r["locs"] if l is None)
    rideable = sum(1 for sp in data["species"].values() for r in sp["forms"].values() if r["styles"] and r["seats"])
    print(f"selftest ok: {len(s)} behaviour settings, {len(data['species'])} species, {rideable} rideable species/forms, "
          f"{missing} seats of rideable forms without a locator")


if __name__ == "__main__":
    data = build()
    if "--selftest" in sys.argv:
        selftest(data)
    else:
        OUT.parent.mkdir(parents=True, exist_ok=True)
        text = json.dumps(data, sort_keys=True, separators=(",", ":"))
        OUT.write_text("// @generated by tools/gen_riding.py from Cobblemon 1.8.4's ride_settings and species JSON.\n"
                       f'pub const DATA: &str = r##"{text}"##;\n')
        print(f"wrote {OUT}")
