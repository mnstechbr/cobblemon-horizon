#!/usr/bin/env python3
"""Writes src/pokedex/extra.rs from Cobblemon 1.8.4's species JSON, species_features and showdown.zip data/moves.js:
  LEARNSETS line: species|Form|level:move,level:move|tm,tm|egg,egg   (FormData.moves: a form without its own moves uses
                  the species'; MovesLearnsetWidget's level, TM and egg sources)
  EFFECTS line:   move|chance,chance   (MoveTemplate.effectChances, the Showdown secondaries' chances)
  EVOLUTIONS:     a JSON array of DexEntries.evolutionDisplays (DexEntries.buildDisplays):
                  {"fs","ff","ts","tf","ta":[aspects],"r":[{"icon":item,"t":text,"bio":[biome ids]}]}
                  text = {"k":key,"a":[text..]} | {"l":literal} | {"i":item id} | {"s":species} | {"c":[text..]},
                  with "g":1 for green and "f" a fallback for a key (translatableWithFallback); "bio" lists biome ids a
                  requirement names, hidden when untranslated (EvolutionTreeWidget.isDisplayable).
Needs `node` for moves.js. Run with --selftest to check the output."""
import json, pathlib, subprocess, sys, tempfile, zipfile
MOD = pathlib.Path(__file__).resolve().parent.parent
RES = next(p / "java-original/common/src/main/resources/data/cobblemon" for p in MOD.parents if (p / "java-original").is_dir())
LANG = json.loads((RES.parent.parent / "assets/cobblemon/lang/en_us.json").read_text())
OUT = MOD / "src/pokedex/extra.rs"

SPECIES = {}
for f in sorted((RES / "species").glob("*/*.json")):
    SPECIES[f.stem] = json.loads(f.read_text())

FEATURES = {}  # key -> (type, aspectFormat or None)
for f in (RES / "species_features").glob("*.json"):
    d = json.loads(f.read_text())
    for k in d.get("keys", []):
        FEATURES[k] = (d.get("type"), d.get("aspectFormat", "{{choice}}") if d.get("isAspect", True) else None)

T = lambda k, *a, g=0: dict({"k": k, "a": list(a)}, **({"g": 1} if g else {}))
L = lambda s, g=1: {"l": str(s), "g": g}
ITEM = lambda i, g=1: {"i": i if ":" in i else "minecraft:" + i, "g": g}
SP = lambda s, g=1: {"s": s, "g": g}
STAT = {"hp": "hp", "attack": "attack", "atk": "attack", "defence": "defence", "defense": "defence", "def": "defence",
        "special_attack": "special_attack", "spa": "special_attack", "special_defence": "special_defence",
        "special_defense": "special_defence", "spd": "special_defence", "speed": "speed", "spe": "speed"}
MOCHI = {"hp": "health", "attack": "muscle", "defence": "resist", "special_attack": "genius", "special_defence": "clever", "speed": "swift"}
TIMES = {"any", "day", "night", "morning", "noon", "afternoon", "evening", "midnight", "predawn", "dawn", "dusk", "twilight"}
CL = lambda k: "cobblemon." + k


def form_named(d, name):
    return next((f for f in d.get("forms", []) if f["name"].lower() == (name or "").lower()), None)


def form_aspects(fd, d):
    return [] if fd is d else fd.get("aspects", [])


def get_form(d, aspects):
    """Species.getForm: the last form whose aspects are all present, else the standard form ("Normal")."""
    for f in reversed(d.get("forms", [])):
        if f.get("aspects") and all(a in aspects for a in f["aspects"]):
            return f
    return d


def name_of(fd, d):
    return "Normal" if fd is d else fd["name"]


def prop_aspects(tokens):
    """The aspects a PokemonProperties string gives: flags and choice features by their aspectFormat, gender words."""
    out = []
    for t in tokens:
        k, _, v = t.partition("=")
        k = k.lower()
        if not v:
            if k in ("male", "female"):
                out.append(k)
            elif k in FEATURES and FEATURES[k][1] is not None:
                out.append(k)
            continue
        if k in FEATURES and FEATURES[k][0] == "choice" and FEATURES[k][1]:
            out.append(FEATURES[k][1].replace("{{choice}}", v))
        elif k in FEATURES and FEATURES[k][0] == "flag" and v == "true":
            out.append(k)
    return out


def parse_props(s):
    tokens = s.split()
    sp = None
    if tokens and "=" not in tokens[0] and tokens[0].split(":")[-1].lower() in SPECIES:
        sp = tokens.pop(0).split(":")[-1].lower()
    return sp, tokens


def describe_props(s):
    """describePokemonProperties: species, gender, nickname, type, nature and held item; None when it can't."""
    sp, tokens = parse_props(s)
    desc, held = [], None
    if sp:
        desc.append(SP(sp))
    for t in tokens:
        k, _, v = t.partition("=")
        k = k.lower()
        if not v and k in ("male", "female", "genderless"):
            k, v = "gender", k
        if k == "gender":
            desc.append(T(CL("gender." + v.lower()), g=1))
        elif k == "nickname":
            desc.append(T(CL("ui.pokedex.requirement.properties.nickname"), L(v)))
        elif k == "type":
            desc.append(T(CL("ui.pokedex.requirement.properties.type"), T(CL("type." + v.lower()), g=1)))
        elif k == "nature":
            desc.append(T(CL("ui.pokedex.requirement.properties.nature"), T(CL("nature." + v.split(":")[-1].lower()), g=1)))
        elif k in ("held_item", "helditem"):
            held = T(CL("ui.pokedex.requirement.properties.held_item"), ITEM(v.split("[")[0]))
        elif k in FEATURES:
            key = "ui.pokedex.requirement.properties.custom." + k
            if CL(key) not in LANG:
                return None
            value = SP(v) if v in SPECIES else L(v)
            desc.append(T(CL(key), value))
        else:
            return None
    if not desc and held is None:
        return None
    main = None
    if len(desc) == 1:
        main = desc[0]
    elif desc:
        parts = []
        for i, x in enumerate(desc[:-1]):
            parts += ([{"l": ", "}] if i else []) + [x]
        main = T(CL("ui.pokedex.requirement.properties.and"), {"c": parts}, desc[-1])
    if main and held:
        return {"c": [main, {"l": " "}, held]}
    return main or held


def tag_name(registry, ident):
    ns, path = ident.split(":") if ":" in ident else ("minecraft", ident)
    pretty = " ".join(p[:1].upper() + p[1:] for p in path.split("/")[-1].removeprefix("is_").split("_"))
    return {"k": f"tag.{registry}.{ns}.{path.replace('/', '.')}", "f": pretty, "a": [], "g": 1}


def biome_name(c):
    if c.startswith("#"):
        return tag_name("worldgen.biome", c[1:]), None
    ns, path = c.split(":") if ":" in c else ("minecraft", c)
    return {"k": f"biome.{ns}.{path}", "a": [], "g": 1}, f"{ns}:{path}"


def biome(r, negated=False):
    cond, anti = r.get("biomeCondition"), r.get("biomeAnticondition")
    if negated:
        if cond and anti:
            return None
        cond, anti = anti, cond
    if not cond and not anti:
        return None
    bio = []
    def nm(c):
        t, i = biome_name(c)
        if i:
            bio.append(i)
        return t
    if cond and anti:
        t = T(CL("ui.pokedex.requirement.biome.both.tooltip"), nm(cond), nm(anti))
    elif cond:
        t = T(CL("ui.pokedex.requirement.biome.tooltip"), nm(cond))
    else:
        t = T(CL("ui.pokedex.requirement.biome.anticondition.tooltip"), nm(anti))
    # "bc"/"ba": the condition and anticondition ("#" marks a tag) the player's biome is checked against (✔/✘).
    out = {"icon": "minecraft:compass", "t": t, "bio": bio}
    for k, c in (("bc", cond), ("ba", anti)):
        if c:
            out[k] = c if c.startswith("#") or ":" in c else "minecraft:" + c
    return out


def structure(r, negated=False):
    cond, anti = r.get("structureCondition"), r.get("structureAnticondition")
    if negated:
        if cond and anti:
            return None
        cond, anti = anti, cond
    if not cond and not anti:
        return None
    def nm(c):
        if c.startswith("#"):
            return tag_name("worldgen.structure", c[1:])
        path = c.split(":")[-1]
        return L(" ".join(p[:1].upper() + p[1:] for p in path.split("/")[-1].removeprefix("is_").split("_")))
    if cond and anti:
        t = T(CL("ui.pokedex.requirement.structure.both.tooltip"), nm(cond), nm(anti))
    elif cond:
        t = T(CL("ui.pokedex.requirement.structure.tooltip"), nm(cond))
    else:
        t = T(CL("ui.pokedex.requirement.structure.anticondition.tooltip"), nm(anti))
    return {"icon": "minecraft:filled_map", "t": t}


def requirement(r):
    """resolveRequirementData: the requirement's own pokedexIcon/pokedexTooltip, else buildRequirementData."""
    if r.get("pokedexIcon") and r.get("pokedexTooltip"):
        return {"icon": r["pokedexIcon"], "t": T(r["pokedexTooltip"])}
    v = r["variant"]
    rq = lambda k: CL(f"ui.pokedex.requirement.{k}.tooltip")
    if v == "level":
        lo, hi = r.get("minLevel", 1), r.get("maxLevel", 2147483647)
        t = T(rq("level") + ".min", L(lo)) if lo == hi or hi == 2147483647 else T(rq("level") + ".between", L(lo), L(hi))
        return {"icon": "cobblemon:rare_candy", "t": t}
    if v == "friendship":
        return {"icon": "cobblemon:soothe_bell", "t": T(rq("friendship"), L(r["amount"]))}
    if v == "held_item":
        c = r["itemCondition"]
        if c.startswith("#"):
            ident = c[1:]
            ns, path = ident.split(":")
            pretty = " ".join(p[:1].upper() + p[1:] for p in path.split("/")[-1].split("_"))
            # shortcut: the tag's first item is not resolved here; the icon is the tag's first listed item when the tag
            # file is Cobblemon's own, else a name tag.
            icon = first_tag_item(ident) or "minecraft:name_tag"
            return {"icon": icon, "t": T(rq("held_item"), {"k": f"tag.item.{ns}.{path.replace('/', '.')}", "f": pretty, "a": [], "g": 1})}
        return {"icon": c, "t": T(rq("held_item"), ITEM(c))}
    if v == "time_range":
        if r["range"] not in TIMES:
            return None
        return {"icon": "minecraft:clock", "t": T(rq("time_range"), T(CL("ui.time_range." + r["range"]), g=1))}
    if v == "biome":
        return biome(r)
    if v == "structure":
        return structure(r)
    if v == "negate":
        inner = r["inner"]
        if inner["variant"] == "biome":
            b = biome(inner, True)
            if b:
                return b
        if inner["variant"] == "structure":
            s = structure(inner, True)
            if s:
                return s
        d = requirement(inner)
        return d and dict(d, t=T(rq("negate"), d["t"]))
    if v == "has_move":
        return {"icon": "cobblemon:technical_machine", "t": T(rq("has_move"), T(CL("move." + r["move"]), g=1))}
    if v == "has_move_type":
        return {"icon": f"cobblemon:{r['type'].lower()}_gem", "t": T(rq("has_move_type"), T(CL("type." + r["type"].lower()), g=1))}
    if v == "use_move":
        return {"icon": "cobblemon:choice_band", "t": T(rq("use_move"), T(CL("move." + r["move"]), g=1))}
    if v == "properties":
        d = describe_props(r["target"])
        return d and {"icon": "minecraft:name_tag", "t": T(rq("pokemon_properties"), d)}
    if v == "party_member":
        d = describe_props(r["target"])
        k = "party_member" if r.get("contains", True) else "party_member.anticondition"
        return d and {"icon": "cobblemon:poke_ball", "t": T(rq(k), d)}
    if v == "defeat":
        d = describe_props(r["target"])
        return d and {"icon": "cobblemon:punching_glove", "t": T(rq("defeat"), {"c": [L(r.get("amount", 1)), {"l": " "}, d]})}
    if v in ("blocks_traveled", "damage_taken", "recoil", "battle_critical_hits"):
        icon = {"blocks_traveled": "minecraft:leather_boots", "damage_taken": "cobblemon:punching_glove",
                "recoil": "cobblemon:life_orb", "battle_critical_hits": "cobblemon:medicinal_leek"}[v]
        return {"icon": icon, "t": T(rq(v), L(r["amount"]))}
    if v == "weather":
        if r.get("isThundering"):
            return {"icon": "minecraft:lightning_rod", "t": T(CL("ui.pokedex.requirement.weather.tooltip.thundering"))}
        return {"icon": "minecraft:water_bucket", "t": T(CL("ui.pokedex.requirement.weather.tooltip.raining"))}
    if v == "moon_phase":
        return {"icon": "minecraft:clock", "t": T(rq("moon_phase"), T(CL("ui.moon_phase." + r["moonPhase"].lower()), g=1))}
    if v == "stat_compare":
        hi, lo = STAT[r["highStat"].lower()], STAT[r["lowStat"].lower()]
        return {"icon": f"cobblemon:{MOCHI[hi]}_mochi", "t": T(rq("stat_compare"), T(CL(f"stat.{hi}.name"), g=1), T(CL(f"stat.{lo}.name"), g=1))}
    if v == "stat_equal":
        a, b = STAT[r["statOne"].lower()], STAT[r["statTwo"].lower()]
        return {"icon": "cobblemon:fresh_start_mochi", "t": T(rq("stat_equal"), T(CL(f"stat.{a}.name"), g=1), T(CL(f"stat.{b}.name"), g=1))}
    if v == "advancement":
        ns, path = r["requiredAdvancement"].split(":")
        return {"icon": "minecraft:book", "t": T(rq("advancement"), T(f"advancements.{ns}.{path.split('/')[-1]}", g=1))}
    if v == "property_range":
        f = (RES / "species_features" / f"{r['feature']}.json")
        d = json.loads(f.read_text()) if f.exists() else {}
        name = (d.get("display") or {}).get("name")
        if not name:
            return None
        lo, _, hi = r["range"].partition("-")
        icon = next(iter(d.get("itemPoints", {})), "minecraft:name_tag")
        return {"icon": icon, "t": T(rq("property_range"), dict(T(name), g=1), L(lo), L(hi or lo))}
    return None


def first_tag_item(ident):
    ns, path = ident.split(":")
    f = RES.parent / ns / "tags/item" / f"{path}.json"
    if not f.exists():
        return None
    vals = json.loads(f.read_text()).get("values", [])
    for v in vals:
        v = v if isinstance(v, str) else v.get("id", "")
        if v and not v.startswith("#"):
            return v
        if v.startswith("#"):
            x = first_tag_item(v[1:])
            if x:
                return x
    return None


def header(e):
    """getToolTipHeaderIcon: the item of an item_interact evolution, a link cable for a trade one."""
    if e["variant"] == "item_interact":
        c = e.get("requiredContext")
        if not c:
            return None
        item = first_tag_item(c[1:]) if c.startswith("#") else c
        return item and {"icon": item, "t": T(CL("ui.pokedex.evolution.item_interact.tooltip"), ITEM(item))}
    if e["variant"] == "trade":
        s = e.get("requiredContext")
        if s and s.split(":")[-1] in SPECIES:
            return {"icon": "cobblemon:link_cable", "t": T(CL("ui.pokedex.evolution.trade.tooltip.with_species"), SP(s.split(":")[-1]))}
        return {"icon": "cobblemon:link_cable", "t": T(CL("ui.pokedex.evolution.trade.tooltip.with_any_species"))}
    return None


def displays():
    out = []
    for sp, d in SPECIES.items():
        for fd in [d] + d.get("forms", []):
            evos = fd.get("evolutions") if fd is not d and "evolutions" in fd else d.get("evolutions", [])
            for e in evos:
                reqs = [x for x in [header(e)] + [requirement(r) for r in e.get("requirements", [])] if x]
                results = [(e["result"], False)] + ([(e["shedder"], True)] if e.get("shedder") else [])
                for res, shed in results:
                    to, tokens = parse_props(res)
                    if not to:
                        continue
                    td = SPECIES[to]
                    ra = prop_aspects(tokens)
                    rf = get_form(td, ra)
                    if rf is td:
                        rf = get_form(td, set(form_aspects(fd, d)) | set(ra))
                    ta = ra + [a for a in form_aspects(rf, td) if a not in ra]
                    r = reqs + ([{"icon": "cobblemon:poke_ball", "t": T(CL("ui.pokedex.evolution.shedder.tooltip"))}] if shed else [])
                    out.append({"fs": sp, "ff": name_of(fd, d), "ts": to, "tf": name_of(rf, td), "ta": ta, "r": r})
    return out


def learnsets():
    rows = []
    for sp, d in SPECIES.items():
        for fd in [d] + d.get("forms", []):
            moves = fd.get("moves", d.get("moves", [])) if fd is not d else d.get("moves", [])
            lv, tm, egg = [], [], []
            for m in moves:
                k, _, mv = m.partition(":")
                if k.isdigit():
                    lv.append(f"{k}:{mv}")
                elif k == "tm" and mv not in tm:
                    tm.append(mv)
                elif k == "egg" and mv not in egg:
                    egg.append(mv)
            rows.append(f"{sp}|{name_of(fd, d)}|{','.join(lv)}|{','.join(tm)}|{','.join(egg)}")
    return rows


def effects():
    with tempfile.TemporaryDirectory() as tmp:
        (pathlib.Path(tmp) / "moves.js").write_bytes(zipfile.ZipFile(RES / "showdown.zip").read("data/moves.js"))
        js = ('const m=require(process.argv[1]).Moves;for(const[k,v]of Object.entries(m)){const s=v.secondaries||(v.secondary?[v.secondary]:[]);'
              'const c=s.map(x=>x.chance||0).filter(x=>x>0);if(c.length)console.log(k+"|"+c.join(","))}')
        return [l for l in subprocess.run(["node", "-e", js, str(pathlib.Path(tmp) / "moves.js")], check=True, capture_output=True,
                                          text=True).stdout.split("\n") if l]


if __name__ == "__main__":
    ls, ef, ev = learnsets(), effects(), displays()
    if "--selftest" in sys.argv:
        bul = next(l for l in ls if l.startswith("bulbasaur|Normal|"))
        assert "1:tackle" in bul and "|" in bul, bul[:200]
        vul = next(l for l in ls if l.startswith("vulpix|Alola|"))
        assert ":powdersnow" in vul, vul[:200]
        assert any(l.startswith("thunderbolt|10") for l in ef), "thunderbolt effect"
        ivy = next(x for x in ev if x["fs"] == "bulbasaur" and x["ts"] == "ivysaur")
        assert ivy["r"][0]["icon"] == "cobblemon:rare_candy" and ivy["r"][0]["t"]["a"][0]["l"] == "16", ivy
        rai = [x for x in ev if x["fs"] == "pikachu" and x["ts"] == "raichu"]
        assert any(x["tf"] == "Alola" for x in rai) and any(x["tf"] == "Normal" for x in rai), rai
        nin = next(x for x in ev if x["ts"] == "shedinja")
        assert nin["r"][-1]["t"]["k"] == "cobblemon.ui.pokedex.evolution.shedder.tooltip", nin
        lyc = [x["tf"] for x in ev if x["ts"] == "lycanroc"]
        assert "Dusk" in lyc and "Midnight" in lyc, lyc
        bio = [r for x in ev for r in x["r"] if r["icon"] == "minecraft:compass"]
        assert bio and all("bc" in r or "ba" in r for r in bio), bio[:3]
        print("selftest ok", len(ls), "learnsets", len(ef), "effects", len(ev), "evolutions")
    else:
        blob = json.dumps(ev, separators=(",", ":"), ensure_ascii=False)
        OUT.write_text("// @generated by tools/gen_dex_extra.py from Cobblemon 1.8.4's species JSON, species_features and showdown.zip.\n"
                       f'pub const LEARNSETS: &str = r"{chr(10).join(ls)}";\n'
                       f'pub const EFFECTS: &str = r"{chr(10).join(ef)}";\n'
                       f'pub const EVOLUTIONS: &str = r##"{blob}"##;\n')
        print(OUT, len(ls), "learnsets", len(ef), "effects", len(ev), "evolutions", OUT.stat().st_size // 1024, "KB")
