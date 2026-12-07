#!/usr/bin/env python3
"""NPCs and dialogues from Cobblemon 1.8.4's data (data/cobblemon/{npcs,npc_presets,dialogues,molang,action_effects/npc})
and client assets (assets/cobblemon/bedrock/npcs, textures/npcs).

Writes src/npc/data.rs with every NPC class already merged with its presets (NPCClassAdapter + NPCPreset.applyTo),
every dialogue normalised the way Cobblemon's Gson adapters read it (DialogueInputAdapter, DialogueTextAdapter,
DialogueActionAdapter, DialogueFaceProviderAdapter, ...), the server Molang scripts (CobblemonScripts: id is the
namespace and the file name) and the NPC action effects, each as compact JSON / text the Rust side reads with
serde_json. Copies bedrock/npcs to assets/cobblemon/bedrock/npcs and textures/npcs to textures/entity/npcs (so
BlockEntityDrawContext::model_part finds them as cobblemon:entity/npcs/...).

Normalised shapes (all keys always present unless noted):
  text      {"lang": key} (Component.translatable) | {"expr": molang} | {"json": component}
  action    molang string, or null for the Kotlin default of that place
  input     {"type": "none"|"option"|"text"|"auto-continue", "action", "timeout": null|{"delay","showTimer","action"},
             "options": [{"text","value","action","visible","selectable"}], "vertical", "delay", "allowSkip", "showTimer"}
  face      null | {"type": "expr", "expr"} | {"type": "player", "isLeftSide"} |
            {"type": "artificial", "modelType", "identifier", "aspects", "isLeftSide"}
  gibber    null | DialogueGibber with every default filled in
Run with --selftest to check the output."""
import json, pathlib, re, shutil, sys

MOD = pathlib.Path(__file__).resolve().parent.parent
JAVA = next(p / "java-original/common/src/main/resources" for p in MOD.parents if (p / "java-original").is_dir())
DATA = JAVA / "data/cobblemon"
ASSETS = JAVA / "assets/cobblemon"
OUT = MOD / "src/npc/data.rs"

DEFAULT_BACKGROUND = "cobblemon:textures/gui/dialogue/dialogue_box.png"


def rid(s, ns="cobblemon"):
    """asIdentifierDefaultingNamespace."""
    return s if ":" in s else f"{ns}:{s}"


def expr_like(v):
    """ExpressionLike from a string or a list of strings (run one after the other)."""
    if v is None:
        return None
    if isinstance(v, list):
        return ";\n".join(str(x).strip().rstrip(";") for x in v)
    return str(v)


# ---- dialogues ----

def text(v):
    """DialogueTextAdapter."""
    if isinstance(v, str):
        return {"lang": v}
    if isinstance(v, list):
        return {"expr": expr_like(v)}
    if "type" not in v:
        return {"json": v}
    assert v["type"] == "expression", v
    return {"expr": expr_like(v.get("expression", "''"))}


def action(v):
    """DialogueActionAdapter: strings and lists are Molang; typed actions don't exist in the data."""
    if v is None:
        return None
    assert not isinstance(v, dict), v
    return expr_like(v)


def predicate(v):
    """DialoguePredicateAdapter; null is FunctionDialoguePredicate's `true`."""
    return None if v is None else expr_like(v)


def timeout(v):
    if v is None:
        return None
    return {"delay": float(v.get("delay", v.get("duration", 10.0))), "showTimer": v.get("showTimer", True), "action": action(v.get("action"))}


def dialogue_input(v):
    """DialogueInputAdapter. A missing input is DialogueNoInput (next page)."""
    base = {"type": "none", "action": None, "timeout": None, "options": [], "vertical": False, "delay": 0.0, "allowSkip": True, "showTimer": False}
    if v is None:
        return base
    if isinstance(v, (str, list)):
        return {**base, "action": action(v)}
    t = v["type"]
    if t == "none":
        return {**base, "action": action(v.get("action"))}
    if t == "text":
        return {**base, "type": "text", "action": action(v.get("action")), "timeout": timeout(v.get("timeout"))}
    if t == "auto-continue":
        # DialogueAutoContinueInput: delay 5, allowSkip true, showTimer false; its timeout is its own delay and action.
        return {**base, "type": "auto-continue", "action": action(v.get("action")), "delay": float(v.get("delay", 5.0)),
                "allowSkip": v.get("allowSkip", True), "showTimer": v.get("showTimer", False)}
    if t == "option":
        opts = [{"text": text(o.get("text", "")), "value": o.get("value", ""), "action": action(o.get("action")),
                 "visible": predicate(o.get("isVisible")), "selectable": predicate(o.get("isSelectable"))} for o in v.get("options", [])]
        return {**base, "type": "option", "options": opts, "vertical": v.get("vertical", False), "timeout": timeout(v.get("timeout"))}
    raise ValueError(f"unknown dialogue input type {t}")


def face(v):
    """DialogueFaceProviderAdapter."""
    if v is None:
        return None
    if isinstance(v, (str, list)):
        return {"type": "expr", "expr": expr_like(v)}
    if v.get("type") == "player":
        return {"type": "player", "isLeftSide": v.get("isLeftSide", True)}
    return {"type": "artificial", "modelType": v.get("modelType", ""), "identifier": rid(v.get("identifier", "cobblemon:bulbasaur")),
            "aspects": list(v.get("aspects", [])), "isLeftSide": v.get("isLeftSide", True)}


def gibber(v):
    if v is None:
        return None
    d = {"graduallyShowText": True, "allowSkip": True, "step": 4, "interval": 0.1, "minPitch": 0.9, "maxPitch": 1.1,
         "minVolume": 0.9, "maxVolume": 1.0, "sounds": ["cobblemon:entity.npc.gibber.generic"]}
    d.update(v)
    d["sounds"] = [rid(s) for s in d["sounds"]]
    return d


def dialogue(d):
    pages = []
    for p in d.get("pages", []):
        pages.append({
            "id": p.get("id", ""), "speaker": p.get("speaker"), "lines": [text(l) for l in p.get("lines", [])],
            "textColor": p.get("textColor"), "input": dialogue_input(p.get("input")),
            "background": rid(p["background"]) if p.get("background") else None, "gibber": gibber(p.get("gibber")),
            "clientActions": [expr_like(a) for a in p.get("clientActions", [])], "escapeAction": action(p.get("escapeAction")),
        })
    speakers = {k: {"name": text(s["name"]) if "name" in s else None, "face": face(s.get("face")), "gibber": gibber(s.get("gibber"))}
                for k, s in d.get("speakers", {}).items()}
    return {"pages": pages, "background": rid(d.get("background", DEFAULT_BACKGROUND)), "escapeAction": action(d.get("escapeAction")),
            "speakers": speakers, "initializationAction": action(d.get("initializationAction"))}


# ---- NPC classes ----

def hitbox(v):
    """EntityDimensionsAdapter: "player" is the player's box; else {width, height, fixed} or [w, h]."""
    if v == "player":
        return {"width": 0.6, "height": 1.8, "eyeHeight": 1.62}
    if isinstance(v, list):
        return {"width": float(v[0]), "height": float(v[1]), "eyeHeight": float(v[1]) * 0.85}
    return {"width": float(v["width"]), "height": float(v["height"]), "eyeHeight": float(v.get("eyeHeight", v["height"] * 0.85))}


def variation(v):
    """NPCVariationProviderAdapter: a list is weighted (strings weigh 1)."""
    def weighted(o):
        if isinstance(o, str):
            return {"aspects": [o], "weight": 1.0}
        a = o.get("aspects", o.get("aspect"))
        return {"aspects": a if isinstance(a, list) else [a], "weight": float(o.get("weight", 1.0))}
    if isinstance(v, list):
        return {"type": "weighted", "options": [weighted(o) for o in v]}
    if v["type"] == "weighted":
        return {"type": "weighted", "options": [weighted(o) for o in v.get("options", [])]}
    return {"type": "random", "options": [{"aspects": [a], "weight": 1.0} for a in v.get("aspects", [])]}


def interaction(v):
    """NPCInteractConfigurationAdapter."""
    if isinstance(v, str):
        if re.fullmatch(r"[a-z0-9_.-]+:[a-z0-9_./-]+|[a-z0-9_./-]+", v):
            return {"type": "script", "script": rid(v)}
        return {"type": "custom_script", "script": v}
    t = v["type"]
    if t == "dialogue":
        return {"type": "dialogue", "dialogue": rid(v.get("dialogue", "cobblemon:dialogues/test.json"))}
    if t == "script":
        return {"type": "script", "script": rid(v.get("script", "cobblemon:scripts/test.molang"))}
    if t == "custom_script":
        return {"type": "custom_script", "script": expr_like(v.get("script", "1"))}
    assert t == "none", t
    return {"type": "none"}


def party(v):
    """NPCPartyProviderAdapter: simple, pool and script; composed_pool needs party pools (none in 1.8.4's data)."""
    t = rid(v if isinstance(v, str) else v["type"])
    if t == "cobblemon:simple":
        return {"type": "simple", "isStatic": v.get("isStatic", True), "pokemon": [p if isinstance(p, str) else p for p in v.get("pokemon", [])]}
    if t == "cobblemon:pool":
        pool = []
        for e in v.get("pool", []):
            if isinstance(e, str):
                e = {"pokemon": e}
            lv = e.get("npcLevels")
            pool.append({"pokemon": e["pokemon"], "levelVariation": str(e.get("levelVariation", "0")), "level": None if e.get("level") is None else str(e["level"]),
                         "npcLevels": [int(x) for x in lv.split("-")] if lv else [1, 100],
                         "selectableTimes": str(e.get("selectableTimes", "1")), "weight": str(e.get("weight", "1"))})
        return {"type": "pool", "isStatic": v["isStatic"], "useFixedRandom": v.get("useFixedRandom", False),
                "minPokemon": str(v.get("minPokemon", "1")), "maxPokemon": str(v.get("maxPokemon", "6")), "pool": pool}
    if t == "cobblemon:script":
        return {"type": "script", "isStatic": v.get("isStatic", True) is not False, "script": rid(v["script"])}
    raise ValueError(f"unsupported party provider {t}")


def config_var(v):
    """MoLangConfigVariable with its defaults; defaultValue is kept as the string the editor stores."""
    d = v.get("defaultValue", "0")
    if isinstance(d, bool):
        d = "true" if d else "false"
    return {"variableName": v.get("variableName", "variable"), "displayName": v.get("displayName", "Variable"),
            "description": v.get("description", ""), "type": v.get("type", "NUMBER"), "defaultValue": str(d)}


def new_class():
    """NPCClass's defaults."""
    return {"resourceIdentifier": "cobblemon:dummy", "names": [], "aspects": [], "hitbox": {"width": 0.6, "height": 1.8, "eyeHeight": 1.62},
            "modelScale": 0.9375, "battleConfiguration": {"canChallenge": False}, "interaction": None, "canDespawn": True,
            "variations": {}, "config": [], "variables": {}, "party": None, "skill": 0, "autoHealParty": True,
            "randomizePartyOrder": False, "battleTheme": None, "behaviours": [], "isMovable": True, "isInvulnerable": False,
            "isLeashable": True, "allowProjectileHits": True, "hideNameTag": False}


def behaviours(obj):
    return next((obj[k] for k in ("behaviours", "behaviors", "ai") if k in obj), None)


def apply_preset(c, p):
    """NPCPreset.applyTo (battleConfiguration is not a preset field, as in Kotlin)."""
    if "resourceIdentifier" in p:
        c["resourceIdentifier"] = rid(p["resourceIdentifier"])
    c["aspects"] += [a for a in p.get("aspects", []) if a not in c["aspects"]]
    for v in p.get("config", []):
        v = config_var(v)
        c["config"] = [x for x in c["config"] if x["variableName"] != v["variableName"]] + [v]
    for k, v in p.get("variations", {}).items():
        c["variations"][k] = variation(v)
    if "party" in p:
        c["party"] = party(p["party"])
    if "interaction" in p:
        c["interaction"] = interaction(p["interaction"])
    if "names" in p:
        c["names"] += p["names"]
    if "hitbox" in p:
        c["hitbox"] = hitbox(p["hitbox"])
    for k in ("canDespawn", "skill", "autoHealParty", "randomizePartyOrder", "isMovable", "isInvulnerable", "isLeashable", "allowProjectileHits", "hideNameTag"):
        if k in p:
            c[k] = p[k]
    if "battleTheme" in p:
        c["battleTheme"] = rid(p["battleTheme"])
    if behaviours(p) is not None:
        c["behaviours"] += behaviours(p)


def npc_class(cid, obj, presets):
    """NPCClassAdapter, then NPCClasses.reload's resource identifier shortcut."""
    c = new_class()
    for pid in obj.get("presets", []):
        p = presets.get(rid(pid))
        if p is None:
            print(f"warning: NPC preset {pid} not found ({cid})", file=sys.stderr)
            continue
        apply_preset(c, p)
    if "name" in obj and "names" not in obj:
        obj["names"] = obj["name"]
    if "names" in obj:
        n = obj["names"]
        c["names"] = n if isinstance(n, list) else [n]
    if "resourceIdentifier" in obj:
        c["resourceIdentifier"] = rid(obj["resourceIdentifier"])
    if "aspects" in obj:
        a = obj["aspects"]
        c["aspects"] = a if isinstance(a, list) else [a]
    for key in ("variation", "variations"):
        for k, v in obj.get(key, {}).items():
            c["variations"][k] = variation(v)
    if "hitbox" in obj:
        c["hitbox"] = hitbox(obj["hitbox"])
    if "battleConfiguration" in obj:
        c["battleConfiguration"] = {"canChallenge": obj["battleConfiguration"].get("canChallenge", False)}
    if "interaction" in obj:
        c["interaction"] = interaction(obj["interaction"])
    for v in obj.get("config", []):
        c["config"].append(config_var(v))
    if "party" in obj:
        c["party"] = party(obj["party"])
    for k in ("canDespawn", "skill", "autoHealParty", "randomizePartyOrder", "isMovable", "isInvulnerable", "isLeashable", "allowProjectileHits", "hideNameTag"):
        if k in obj:
            c[k] = obj[k]
    if "battleTheme" in obj:
        c["battleTheme"] = rid(obj["battleTheme"])
    if behaviours(obj) is not None:
        c["behaviours"] += behaviours(obj)
    if c["resourceIdentifier"].split(":")[1] == "dummy":
        c["resourceIdentifier"] = cid
    return c


# ---- action effects ----

def action_effect(d):
    """ActionEffectTimeline keyframes the NPC data uses: molang, animation, pause."""
    out = []
    for k in d["timeline"]:
        t = k["type"]
        if t == "molang":
            out.append({"type": "molang", "expr": expr_like(k["expressions"])})
        elif t == "animation":
            a = k["animation"]
            out.append({"type": "animation", "animation": a if isinstance(a, list) else [a]})
        elif t == "pause":
            out.append({"type": "pause", "pause": float(k["pause"])})
        else:
            raise ValueError(f"unsupported action effect keyframe {t}")
    return out


# ---- output ----

def load_dir(sub, ext=".json"):
    return {f"cobblemon:{f.relative_to(DATA / sub).with_suffix('').as_posix()}": f for f in sorted((DATA / sub).rglob(f"*{ext}"))}


def build():
    presets = {k: json.loads(f.read_text()) for k, f in load_dir("npc_presets").items()}
    classes = {k: npc_class(k, json.loads(f.read_text()), presets) for k, f in load_dir("npcs").items()}
    dialogues = {k: dialogue(json.loads(f.read_text())) for k, f in load_dir("dialogues").items()}
    # CobblemonScripts: namespace + file name; molang/client/ scripts are the client's.
    scripts = {f"cobblemon:{f.stem}": f.read_text().strip() for f in sorted((DATA / "molang").rglob("*.molang"))
               if not f.relative_to(DATA / "molang").as_posix().startswith("client/")}
    effects = {k.replace("cobblemon:npc/", "cobblemon:"): action_effect(json.loads(f.read_text())) for k, f in load_dir("action_effects/npc").items()}
    battle_end = (DATA / "callbacks/battle_victory/npc_battle_end_scripts.molang").read_text().strip()
    return classes, dialogues, scripts, effects, battle_end


def rs_str(s):
    hashes = "#"
    while f'"{hashes}' in s:
        hashes += "#"
    return f'r{hashes}"{s}"{hashes}'


def table(name, doc, items):
    rows = "\n".join(f"    ({rs_str(k)}, {rs_str(v)})," for k, v in items.items())
    return f"/// {doc}\npub const {name}: &[(&str, &str)] = &[\n{rows}\n];\n"


def write():
    classes, dialogues, scripts, effects, battle_end = build()
    j = lambda d: {k: json.dumps(v, separators=(",", ":"), ensure_ascii=False) for k, v in d.items()}
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(
        "// @generated by tools/convert_npcs.py from Cobblemon 1.8.4's npcs, npc_presets, dialogues, molang and action_effects.\n"
        + table("CLASSES", "NPC classes, presets merged in (NPCClasses).", j(classes))
        + table("DIALOGUES", "Dialogues, normalised (Dialogues).", j(dialogues))
        + table("SCRIPTS", "Server Molang scripts (CobblemonScripts).", scripts)
        + table("ACTION_EFFECTS", "NPC action effect timelines (ActionEffects).", j(effects))
        + f"/// callbacks/battle_victory/npc_battle_end_scripts.molang\npub const BATTLE_END: &str = {rs_str(battle_end)};\n"
    )
    # Client assets: the NPC Bedrock models, animations, posers and resolvers, and their textures.
    shutil.copytree(ASSETS / "bedrock/npcs", MOD / "assets/cobblemon/bedrock/npcs", dirs_exist_ok=True)
    shutil.copytree(ASSETS / "textures/npcs", MOD / "assets/cobblemon/textures/entity/npcs", dirs_exist_ok=True)
    for f in ("dialogue_box", "dialogue_box_info", "dialogue_button", "dialogue_button_full", "dialogue_name", "dialogue_portrait_background",
              "dialogue_portrait_left", "dialogue_portrait_right", "dialogue_text_input", "dialogue_timer_bar"):
        dst = MOD / f"assets/cobblemon/textures/gui/dialogue/{f}.png"
        if not dst.exists():
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ASSETS / f"textures/gui/dialogue/{f}.png", dst)
    print(f"wrote {OUT.relative_to(MOD)}: {len(classes)} classes, {len(dialogues)} dialogues, {len(scripts)} scripts, {len(effects)} action effects")


def selftest():
    classes, dialogues, scripts, effects, _ = build()
    src = OUT.read_text()
    for k in list(classes) + list(dialogues) + list(effects):
        assert rs_str(k) in src, f"{k} missing from {OUT.name}: run without --selftest"
    # Presets merge: ai_test gets battler_test's dialogue, party pool and skill, but not its battleConfiguration.
    ai = classes["cobblemon:ai_test"]
    assert ai["interaction"] == {"type": "dialogue", "dialogue": "cobblemon:npc-example"}, ai["interaction"]
    assert ai["party"]["type"] == "pool" and len(ai["party"]["pool"]) == 9 and ai["skill"] == 5
    assert ai["party"]["pool"][0]["npcLevels"] == [1, 8] and ai["battleConfiguration"]["canChallenge"] is False
    assert ai["resourceIdentifier"] == "cobblemon:ai_test" and ai["names"] == ["AI Man"]
    std = classes["cobblemon:standard"]
    assert std["variations"]["dirt"]["options"][0] == {"aspects": ["clean"], "weight": 1.0}
    assert std["variations"]["net"]["options"][2] == {"aspects": ["red"], "weight": 1.0}
    assert std["party"]["type"] == "simple" and len(std["party"]["pokemon"]) == 6 and std["autoHealParty"] is False
    assert std["config"][1]["defaultValue"] == "true" and std["hitbox"]["height"] == 1.8
    assert classes["cobblemon:sacchi"]["names"] == ["npc.sacchi.name"]
    # Every dialogue page a dialogue jumps to by name exists, and every NPC dialogue exists.
    for did, d in dialogues.items():
        ids = {p["id"] for p in d["pages"]}
        blob = json.dumps(d)
        for target in re.findall(r"set_page\('([^']+)'\)", blob):
            assert target in ids, f"{did}: page {target} missing"
        for p in d["pages"]:
            assert p["speaker"] is None or p["speaker"] in d["speakers"], f"{did}: speaker {p['speaker']}"
    for cid, c in classes.items():
        if c["interaction"] and c["interaction"]["type"] == "dialogue":
            assert c["interaction"]["dialogue"] in dialogues, (cid, c["interaction"])
    ex = dialogues["cobblemon:example"]
    intro = next(p for p in ex["pages"] if p["id"] == "intro")
    assert intro["input"]["type"] == "option" and intro["input"]["options"][0]["text"] == {"lang": "Yes"}
    assert intro["input"]["options"][2]["visible"] == "q.player.main_held_item.is_of('minecraft:iron_sword')"
    assert ex["pages"][0]["input"] == dialogue_input(None) and ex["pages"][0]["lines"][0]["expr"].startswith("'Hello")
    assert next(p for p in ex["pages"] if p["id"] == "page2")["input"]["delay"] == 5.0
    assert ex["speakers"]["pikachu"]["face"]["aspects"] == ["shiny"] and ex["speakers"]["player"]["face"]["type"] == "expr"
    sacchi = dialogues["cobblemon:sacchi_interaction"]
    assert sacchi["speakers"]["npc"]["gibber"]["sounds"] == ["cobblemon:entity.npc.gibber.generic"]
    assert sacchi["initializationAction"].count(";\n") == 5
    assert "cobblemon:run_callback_dialogue" in scripts and "cobblemon:npc_heal_player_pokemon" in effects
    assert [k["type"] for k in effects["cobblemon:npc_heal_player_pokemon"]] == ["molang", "animation", "molang", "pause", "molang"]
    for f in ("models/trainer.geo.json", "posers/standard.json", "variations/standard/0_standard_base.json"):
        assert (MOD / "assets/cobblemon/bedrock/npcs" / f).exists(), f
    assert (MOD / "assets/cobblemon/textures/entity/npcs/standard/trainer.png").exists()
    print("selftest ok")


if __name__ == "__main__":
    if "--selftest" in sys.argv:
        selftest()
    else:
        write()
