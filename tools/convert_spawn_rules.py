#!/usr/bin/env python3
"""Writes src/spawn/spawn_rules_data.rs from Cobblemon's data/cobblemon/spawn_rules (CobblemonSpawnRules, a
JsonDataRegistry of SpawnRule) for src/spawn/rules.rs:
JSON, a list of rules in file order:
  {"id": "cobblemon:<file>", "enabled": bool (Gson reads "false" as false), "components": [component]}
  component: {"type": "weight" | "filter" | "location",
              "detail": MoLang text or null (SpawnDetailSelector: AllSpawnDetailSelector when absent),
              "pos": null | {"e": MoLang text} | {"c": [cond], "a": [cond]} (SpawnablePositionSelector: all, expression,
                     or ConditionalSpawnablePositionSelector), "weight" / "allow": MoLang text}
Selectors may be named spawnSelector / contextSelector (Gson alternates). A MoLang array (ExpressionLike) is its lines
joined with "; ". Conditions are cut as convert_spawns.py cuts them, with "t" the condition type ("basic", "area",
"grounded"...). Run with --test for the selftest."""
import importlib.util, json, pathlib, sys
MOD = pathlib.Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location("convert_spawns", MOD / "tools/convert_spawns.py")
spawns = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(spawns)
RULES = spawns.RES / "cobblemon/spawn_rules"
# SpawningCondition types (SpawningCondition.conditionTypes) to the position type whose fields they read.
COND_FIELDS = {"basic": "basic", "area": "area", "grounded": "grounded", "seafloor": "seafloor", "lavafloor": "lavafloor",
               "submerged": "submerged", "surface": "surface", "fishing": "fishing"}
FIELDS = dict(spawns.FIELDS, basic=spawns.BASE, area=spawns.AREA)


def expr(v, default):
    """ExpressionLike: a string, or an array of lines."""
    if v is None:
        return default
    if isinstance(v, list):
        return "; ".join(str(x) for x in v)
    if isinstance(v, bool):
        return "true" if v else "false"
    return str(v)


def condition(c):
    t = c.get("type", "basic")
    if t not in COND_FIELDS:
        raise ValueError(f"unknown spawning condition type {t}")
    kept = {k: v for k, v in c.items() if k in FIELDS[t]}
    if t in spawns.FIELDS:
        kept = spawns.clean(dict(kept), t)
        if kept is None:
            return None
    elif "moonPhase" in kept and isinstance(kept["moonPhase"], (str, int)):
        kept["moonPhase"] = spawns.phases(str(kept["moonPhase"]))
    return {"t": t, **kept}


def position_selector(v):
    if v is None:
        return None
    if isinstance(v, (str, list)):
        return {"e": expr(v, "true")}
    t = v.get("type")
    if t == "expression":
        return {"e": expr(v.get("expression"), "true")}
    if t not in (None, "conditional"):
        raise ValueError(f"unknown spawnable position selector type {t}")
    conds = [x for x in (condition(c) for c in v.get("conditions", [])) if x is not None]
    antis = [x for x in (condition(c) for c in v.get("anticonditions", [])) if x is not None]
    return {"c": conds, "a": antis}


def detail_selector(v):
    if v is None:
        return None
    if isinstance(v, (str, list)):
        return expr(v, "true")
    if v.get("type") != "expression":
        raise ValueError(f"unknown spawn detail selector type {v.get('type')}")
    return expr(v.get("expression"), "true")


def component(c):
    t = c["type"]
    if t == "location":
        return {"type": t, "allow": expr(c.get("allow"), "true")}
    if t not in ("weight", "filter"):
        raise ValueError(f"unknown spawn rule component type {t}")
    out = {"type": t, "detail": detail_selector(c.get("spawnDetailSelector", c.get("spawnSelector"))),
           "pos": position_selector(c.get("spawnablePositionSelector", c.get("contextSelector")))}
    if t == "weight":
        out["weight"] = expr(c.get("weight"), "v.weight")
    else:
        out["allow"] = expr(c.get("allow"), "true")
    return out


def boolean(v, default=True):
    if v is None:
        return default
    if isinstance(v, str):
        return v.strip().lower() == "true"
    return bool(v)


def rule(rid, data):
    return {"id": rid, "enabled": boolean(data.get("enabled")), "components": [component(c) for c in data.get("components", [])]}


def selftest():
    got = rule("cobblemon:pikachu_bright", {
        "enabled": "false",
        "components": [
            {"type": "weight", "spawnDetailSelector": "v.spawn_detail.pokemon.species == 'pikachu'",
             "spawnablePositionSelector": "v.spawnable_position.light > 8", "weight": "v.weight * 20"},
            {"type": "filter", "spawnSelector": ["t.a = 1", "t.a == 1"], "contextSelector": {"conditions": [{"type": "grounded", "biomes": ["#minecraft:is_forest"], "rod": "x"},
                                                                                                         {"biomes": ["a"], "minHeight": 3}]},
             "allow": "false"},
            {"type": "location", "allow": "v.y > 100 || v.world.is_of('minecraft:overworld')"}]})
    assert got == {"id": "cobblemon:pikachu_bright", "enabled": False, "components": [
        {"type": "weight", "detail": "v.spawn_detail.pokemon.species == 'pikachu'", "pos": {"e": "v.spawnable_position.light > 8"}, "weight": "v.weight * 20"},
        {"type": "filter", "detail": "t.a = 1; t.a == 1", "pos": {"c": [{"t": "grounded", "biomes": ["#minecraft:is_forest"]},
                                                                        {"t": "basic", "biomes": ["a"]}], "a": []}, "allow": "false"},
        {"type": "location", "allow": "v.y > 100 || v.world.is_of('minecraft:overworld')"}]}, got
    assert rule("x", {"components": [{"type": "weight"}]})["components"][0] == {"type": "weight", "detail": None, "pos": None, "weight": "v.weight"}
    assert rule("x", {"enabled": True})["enabled"] and not boolean("False")
    try:
        component({"type": "nope"})
        raise AssertionError("bad type accepted")
    except ValueError:
        pass
    print("selftest ok")


if __name__ == "__main__":
    selftest()
    if "--test" in sys.argv:
        sys.exit()
    out = [rule(f"cobblemon:{f.stem}", json.loads(f.read_text())) for f in sorted(RULES.glob("*.json"))]
    text = json.dumps(out, separators=(",", ":"), ensure_ascii=False)
    assert '"###' not in text
    path = MOD / "src/spawn/spawn_rules_data.rs"  # a .rs file: the native build copies only Rust sources.
    path.write_text(f'//! Generated by tools/convert_spawn_rules.py.\npub const JSON: &str = r###"{text}"###;\n')
    print(f"{len(out)} spawn rules -> {path}")
