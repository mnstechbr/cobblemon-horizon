#!/usr/bin/env python3
"""Writes src/cooking/data.rs (one JSON string): Cobblemon 1.8.4's cooking data, normalised.

- seasonings: Seasonings.reload's list, berries first (berries/*.json flavours + colour, food {}), then
  seasonings/*.json, in load order; each {item ("#tag" for a tag), flavours (or null), colour, food [hunger, sat]
  (or null), effects [[id, duration, amplifier, ambient, visible, showIcon]], bait [[type, sub, chance, value]]}.
- food: the cooking results' own food [nutrition, saturation] by item id (FoodSeasoningProcessor's base).
It also writes recipe/campfire_pot/*.json to data/cobblemon/recipe/campfire_pot in the 26.x ingredient form; the mod
reads them at runtime as the cobblemon:cooking_pot and cooking_pot_shapeless recipe types.
- baits: spawn_bait_effects/**/*.json keyed by their resource id (cobblemon:berries/oran_berry).
- aprijuice: mechanics/aprijuices.json (apricorn ride stat effects, flavour thresholds, quality thresholds).
It also patches the content files tools/convert.py writes for the cooking blocks and foods (run it after convert.py):
the campfires' CampfireBlock states, and the drinks and regional foods as edible items (food, consumable, remainder).
Run with --selftest to check the output against known entries."""
import json, pathlib, re, sys

MOD = pathlib.Path(__file__).resolve().parent.parent
RES = MOD.parent.parent / "java-original/common/src/main/resources/data/cobblemon"
if not RES.exists():
    RES = MOD.parent / "java-original/common/src/main/resources/data/cobblemon"
OUT = MOD / "src/cooking/data.rs"
CONTENT = MOD / "data/cobblemon/horizon"
KT = RES.parent.parent.parent / "kotlin/com/cobblemon/mod/common"
EAT = {"consume_seconds": 1.6, "animation": "eat", "sound": "minecraft:entity.generic.eat", "has_consume_particles": True}
DRINK = {"consume_seconds": 1.6, "animation": "drink", "sound": "minecraft:entity.generic.drink", "has_consume_particles": False}
APRICORNS = ["black", "blue", "green", "pink", "red", "white", "yellow"]
FLAVOURS = ["SPICY", "DRY", "SWEET", "BITTER", "SOUR", "MILD"]
PROCESSORS = {"ingredient", "spawn_bait", "flavour", "food_colour", "food", "mob_effects", "ride_boosts"}


def item_ref(v):
    """RegistryLikeCondition / Ingredient value: `#tag` or an item id, namespaced."""
    v = v.strip()
    tag = v.startswith("#")
    v = v.lstrip("#")
    if ":" not in v:
        v = "minecraft:" + v
    return ("#" if tag else "") + v


def ingredient(j):
    """Ingredient JSON (object or list of objects) as its alternatives."""
    alts = j if isinstance(j, list) else [j]
    out = []
    for a in alts:
        if "tag" in a:
            out.append(item_ref("#" + a["tag"]))
        else:
            out.append(item_ref(a["item"]))
    return out


def flavours(d):
    f = d.get("flavours", d.get("flavors"))
    if f is None:
        return None
    return {k.upper(): int(v) for k, v in f.items()}


def bait_effect(e):
    sub = e.get("subcategory")
    return [item_ref(e["type"]), item_ref(sub) if sub else None, float(e.get("chance", 0.0)), float(e.get("value", 0.0))]


def sat(n, mod):
    """FoodProperties.Builder.saturationModifier: saturation = nutrition * modifier * 2."""
    return round(n * mod * 2, 3)


def foods():
    """Cooking results and drinks as item JSON: id -> (stack size, food {nutrition, saturation, can_always_eat},
    consumable, use_remainder). CobblemonItems.regionalFoodItem calls, PonigiriItem, SinisterTeaItem, AprijuiceItem."""
    out = {}
    items = (KT / "CobblemonItems.kt").read_text()
    for m in re.finditer(r'regionalFoodItem\(\s*"(\w+)",\s*(\d+),\s*(\d+),\s*([\d.]+)f?(?:,\s*(true|false))?', items):
        food = {"nutrition": int(m[3]), "saturation": sat(int(m[3]), float(m[4]))}
        if m[5] == "true":
            food["can_always_eat"] = True
        out[m[1]] = (int(m[2]), food, EAT, None)
    # PonigiriItem: stacksTo(64), nutrition 2, saturationModifier 0.55.
    out["ponigiri"] = (64, {"nutrition": 2, "saturation": sat(2, 0.55)}, EAT, None)
    # SinisterTeaItem: stacksTo(16), alwaysEdible, nutrition 0, usingConvertsTo(BOWL), drunk.
    out["sinister_tea"] = (16, {"nutrition": 0, "saturation": 0.0, "can_always_eat": True}, DRINK, "minecraft:bowl")
    # AprijuiceItem: stacksTo(16), drunk whatever the hunger (startUsingItem), 32 ticks; food is given on finish
    # (src/cooking/food.rs), so the component itself feeds nothing.
    for c in APRICORNS:
        out[f"aprijuice_{c}"] = (16, {"nutrition": 0, "saturation": 0.0, "can_always_eat": True}, DRINK, None)
    return out


def patch_content():
    """Rewrites the cooking blocks' and foods' content files over tools/convert.py's output."""
    for bid in ("campfire", "soul_campfire"):
        f = CONTENT / "block" / f"{bid}.json"
        d = json.loads(f.read_text())
        # CampfireBlock.createBlockStateDefinition: FACING, ITEM_DIRECTION, POWERED, COOKING, LID.
        d["state_properties"].update({"item_facing": {"type": "enum", "values": ["east", "north", "south", "west"]},
                                      "powered": {"type": "boolean"}, "cooking": {"type": "boolean"}, "lid": {"type": "boolean"}})
        d["default_state"].update({"item_facing": "north", "powered": "false", "cooking": "false", "lid": "false"})
        f.write_text(json.dumps(d, indent=2) + "\n")
    for iid, (stack, food, consumable, remainder) in foods().items():
        f = CONTENT / "item" / f"{iid}.json"
        d = json.loads(f.read_text())
        d["template"] = "minecraft:apple"
        d["max_stack_size"] = stack
        comps = d.setdefault("components", {})
        comps["minecraft:food"] = food
        comps["minecraft:consumable"] = consumable
        if remainder:
            comps["minecraft:use_remainder"] = {"id": remainder, "count": 1}
        f.write_text(json.dumps(d, indent=2) + "\n")


def build():
    seasonings = []
    for f in sorted((RES / "berries").glob("*.json")):
        d = json.loads(f.read_text())
        seasonings.append({"item": "cobblemon:" + f.stem, "flavours": flavours(d) or {}, "colour": d["colour"].lower(),
                           "food": [0, 0.0], "effects": [], "bait": []})
    for f in sorted((RES / "seasonings").glob("*.json")):
        d = json.loads(f.read_text())
        food = d.get("food")
        seasonings.append({
            "item": item_ref(d["ingredient"]),
            "flavours": flavours(d),
            "colour": d.get("colour", d.get("color")).lower(),
            "food": None if food is None else [int(food.get("hunger", 0)), float(food.get("saturation", 0.0))],
            "effects": [[e["effect"], int(e.get("duration", 0)), int(e.get("amplifier", 0)), bool(e.get("ambient", False)),
                         bool(e.get("visible", True)), bool(e.get("showIcon", True))] for e in d["mobEffects"]] if d.get("mobEffects") is not None else None,
            "bait": [bait_effect(e) for e in d.get("baitEffects") or []],
        })
    # The result's own DataComponents.FOOD, which FoodSeasoningProcessor adds to, by item id.
    food = {"cobblemon:" + k: [v[1]["nutrition"], v[1]["saturation"]] for k, v in foods().items()}
    baits = []
    for f in sorted((RES / "spawn_bait_effects").rglob("*.json")):
        d = json.loads(f.read_text())
        rel = f.relative_to(RES / "spawn_bait_effects").with_suffix("").as_posix()
        baits.append({"id": "cobblemon:" + rel, "item": item_ref(d["item"]), "effects": [bait_effect(e) for e in d["effects"]]})
    ap = json.loads((RES / "mechanics/aprijuices.json").read_text())
    aprijuice = {
        "apricorn": ap["apricornStatEffects"],
        "thresholds": sorted([int(k), v] for k, v in ap["statPointFlavourThresholds"].items()),
        "quality": sorted([int(k), v] for k, v in ap["cookingQualityPointThresholds"].items()),
    }
    return {"seasonings": seasonings, "food": food, "baits": baits, "aprijuice": aprijuice}


def recipe(d):
    """A campfire_pot recipe file in the 26.x form tools/convert.py gives crafting recipes: each ingredient an item id,
    a `#tag`, or a list of them (alternatives); the rest as written."""
    ing = lambda j: (lambda alts: alts[0] if len(alts) == 1 else alts)(ingredient(j))
    assert d["type"] in ("cobblemon:cooking_pot", "cobblemon:cooking_pot_shapeless"), d["type"]
    assert set(d.get("seasoningProcessors", [])) <= PROCESSORS, d
    out = dict(d)
    if "key" in d:
        out["key"] = {k: ing(v) for k, v in d["key"].items()}
    if "ingredients" in d:
        out["ingredients"] = [ing(i) for i in d["ingredients"]]
    out["result"] = {"count": d["result"].get("count", 1), "id": item_ref(d["result"]["id"])}
    return out


def recipes():
    return {f.stem: recipe(json.loads(f.read_text())) for f in sorted((RES / "recipe/campfire_pot").glob("*.json"))}


def selftest(data):
    s = data["seasonings"]
    oran = next(x for x in s if x["item"] == "cobblemon:oran_berry")
    assert oran["flavours"] == {"SPICY": 10, "DRY": 10, "BITTER": 10, "SOUR": 10}, oran
    assert oran["food"] == [0, 0.0] and oran["colour"] == "light_blue", oran
    beef = next(x for x in s if x["item"] == "minecraft:beef")
    assert beef["food"] == [4, 6.4] and beef["flavours"] is None and beef["effects"] is None, beef
    allium = next(x for x in s if x["item"] == "minecraft:allium")
    assert allium["effects"] == [["minecraft:fire_resistance", 60, 0, False, True, True]], allium
    assert s.index(oran) < s.index(beef), "berries come first"
    r = recipes()
    snack = r["poke_snack"]
    assert snack["pattern"] == ["MMM", "HVH", "GGG"] and snack["key"]["M"] == "#c:drinks/milk", snack
    assert snack["key"]["V"] == "cobblemon:vivichoke" and snack["seasoningTag"] == "cobblemon:recipe_filters/bait_seasoning", snack
    bait = r["poke_bait"]
    assert bait["type"] == "cobblemon:cooking_pot_shapeless" and bait["result"]["count"] == 4 and "#c:mushrooms" in bait["ingredients"], bait
    assert r["black_aprijuice"]["result"]["id"] == "cobblemon:aprijuice_black", r["black_aprijuice"]
    assert any(isinstance(i, list) for x in r.values() for i in x.get("ingredients", []) + list(x.get("key", {}).values()))
    assert len(r) == 117, len(r)
    b = {x["id"]: x for x in data["baits"]}
    assert b["cobblemon:berries/oran_berry"]["effects"] == [["cobblemon:bite_time", None, 1.0, 0.33]], b["cobblemon:berries/oran_berry"]
    assert b["cobblemon:sweet_heart"]["effects"] == [["cobblemon:friendship", None, 1.0, 35.0]]
    a = data["aprijuice"]
    assert a["apricorn"]["BLUE"] == {"SKILL": 2, "JUMP": -1} and a["thresholds"][0] == [15, 1], a
    assert a["quality"] == [[-999, "LOW"], [4, "MEDIUM"], [8, "HIGH"]], a
    assert data["food"]["cobblemon:ponigiri"] == [2, 2.2], data["food"]["cobblemon:ponigiri"]
    f = foods()
    assert f["old_gateau"][:2] == (64, {"nutrition": 9, "saturation": 1.8}), f["old_gateau"]
    assert f["sinister_tea"][3] == "minecraft:bowl" and len(f) == 10 + 2 + 7, len(f)
    print(f"selftest ok: {len(s)} seasonings, {len(r)} recipes, {len(data['baits'])} baits")


if __name__ == "__main__":
    data = build()
    if "--selftest" in sys.argv:
        selftest(data)
    else:
        patch_content()
        rdir = MOD / "data/cobblemon/recipe/campfire_pot"
        rdir.mkdir(parents=True, exist_ok=True)
        for stem, d in recipes().items():
            (rdir / f"{stem}.json").write_text(json.dumps(d, indent=2) + "\n")
        OUT.parent.mkdir(parents=True, exist_ok=True)
        text = json.dumps(data, separators=(",", ":"))
        assert '"##' not in text
        OUT.write_text("// @generated by tools/convert_cooking.py from Cobblemon's berries, seasonings, cooking foods,\n"
                       "// spawn_bait_effects and mechanics/aprijuices.json.\npub const DATA: &str = r##\"" + text + "\"##;\n")
        selftest(data)
        print("wrote", OUT)
