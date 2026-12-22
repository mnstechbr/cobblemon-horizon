#!/usr/bin/env python3
"""Writes src/pokedex/data.rs from Cobblemon 1.8.4's data/cobblemon/dexes, dex_entries and species JSON.
  DEXES line:   dexId|species=Display>Unlock+Unlock/Display>Unlock;species=...   (Dexes.dexEntryMap order, by sortOrder;
                aggregate dexes squashed like AggregatePokedexDef: entries of one species merged with combinedWith)
  SPECIES line: species|dexNo|implemented|maleRatio|form;form...   (the standard form first, named "Normal")
                form = Name~aspect,aspect~type,type~hp,atk,def,spa,spd,spe~height~weight~baseScale~descKey&descKey
                       ~ability,ability (hidden last, as AbilitiesWidget sorts)~drop,drop
                drop = item*quantity*range*percentage (ItemDropEntry; range empty when fixed)
                (a form inherits each missing field from the species, like FormData)
  VARIATIONS line: species|displayAspect,displayAspect|displayName>icon>aspect,aspect;...   (PokedexEntry.variations of
                the species' entries merged by displayName as combinedWith does, and its displayAspects; species with
                neither are left out; an empty aspect "" is kept as "-")
Run with --selftest to check the output."""
import json, pathlib, sys
MOD = pathlib.Path(__file__).resolve().parent.parent
# mod/ sits beside java-original/, a worktree wt/<branch>/ one level deeper
RES = next(p / "java-original/common/src/main/resources/data/cobblemon" for p in MOD.parents if (p / "java-original").is_dir())
OUT = MOD / "src/pokedex/data.rs"
STATS = ("hp", "attack", "defence", "special_attack", "special_defence", "speed")
BAD = set("|;=/>+~,&\n")


def entries():
    e = {}
    for f in (RES / "dex_entries").glob("**/*.json"):
        d = json.loads(f.read_text())
        e[d["id"]] = (d["speciesId"].split(":")[1], [(fm["displayForm"], list(fm["unlockForms"])) for fm in d["forms"]])
    return e


def combined(a, b):
    """PokedexEntry.combinedWith: forms missing from a appended, matching display forms get b's unlocks added."""
    forms = [(n, list(u)) for n, u in a[1]]
    for n, u in b[1]:
        hit = next((f for f in forms if f[0] == n), None)
        if hit is None:
            forms.append((n, list(u)))
        else:
            hit[1].extend(x for x in u if x not in hit[1])
    return (a[0], forms)


def dexes():
    ents, defs = entries(), {}
    for f in (RES / "dexes").glob("*.json"):
        d = json.loads(f.read_text())
        defs[d["id"]] = d
    def resolved(dex_id):
        d = defs[dex_id]
        if "subDexIds" not in d:
            return [ents[i] for i in d["entries"] if i in ents]
        out = [x for s in d["subDexIds"] for x in resolved(s)]
        if not d.get("squash", True):
            return out
        merged = {}
        for x in out:
            merged[x[0]] = combined(merged[x[0]], x) if x[0] in merged else x
        return list(merged.values())
    order = sorted(defs, key=lambda i: defs[i].get("sortOrder", 0))
    return [(i.split(":")[1], resolved(i)) for i in order]


def variations():
    out = {}
    for f in sorted((RES / "dex_entries").glob("**/*.json")):
        d = json.loads(f.read_text())
        sp = d["speciesId"].split(":")[1]
        shown, vs = out.setdefault(sp, ([], []))
        shown.extend(a for a in d.get("displayAspects", []) if a not in shown)
        for v in d.get("variations", []):
            if v["displayName"] not in [x[0] for x in vs]:
                vs.append((v["displayName"], v["icon"], [a or "-" for a in v["aspects"]]))
    return [f"{sp}|{','.join(shown)}|" + ";".join(f"{n}>{i}>{','.join(a)}" for n, i, a in vs)
            for sp, (shown, vs) in sorted(out.items()) if shown or vs]


def abilities(names):
    common = [a for a in names if not a.startswith("h:")]
    return ",".join(common + [a[2:] for a in names if a.startswith("h:")])


def drops(table):
    out = []
    for e in table.get("entries", []):
        if "item" not in e:
            continue
        out.append("*".join([e["item"], str(e.get("quantity", 1)), str(e.get("quantityRange", "")), f"{float(e.get('percentage', 100.0)):g}"]))
    return ",".join(out)


def species():
    rows = {}
    for f in sorted((RES / "species").glob("*/*.json")):
        d = json.loads(f.read_text())
        def form(name, fd):
            g = lambda k, dflt=None: fd.get(k, d.get(k, dflt))
            # FormData.secondaryType: falls back to the species only when the form sets neither type
            second = d.get("secondaryType") if "primaryType" not in fd and "secondaryType" not in fd else fd.get("secondaryType")
            types = [t for t in (g("primaryType"), second) if t]
            stats = g("baseStats", {})
            return "~".join([name, ",".join(fd.get("aspects", []) if fd is not d else []), ",".join(types),
                             ",".join(str(stats.get(k, 0)) for k in STATS), str(g("height", 0)), str(g("weight", 0)),
                             str(g("baseScale", 1.0)), "&".join(g("pokedex", [])), abilities(g("abilities", [])),
                             drops(g("drops", {}))])
        forms = [form("Normal", d)] + [form(fm["name"], fm) for fm in d.get("forms", [])]
        rows[f.stem] = f"{f.stem}|{d.get('nationalPokedexNumber', 0)}|{int(bool(d.get('implemented')))}|{d.get('maleRatio', 0.5)}|{';'.join(forms)}"
    return rows


def lines():
    dx = [f"{i}|" + ";".join(f"{s}=" + "/".join(f"{n}>{'+'.join(u)}" for n, u in fs) for s, fs in es) for i, es in dexes()]
    return dx, list(species().values())


if __name__ == "__main__":
    dx, sp = lines()
    va = variations()
    if "--selftest" in sys.argv:
        spinda = next(l for l in va if l.startswith("spinda|"))
        assert "|cobblemon.pokedex.variation.special_spot>cobblemon:textures/gui/pokedex/variation/shape.png>special-spots-none," in spinda, spinda[:200]
        assert next(l for l in va if l.startswith("slowpoke|")).startswith("slowpoke|regrown-tail-1,regrown-tail-2,regrown-tail-3|")
        assert all(not (set(l) & set("=+~&\n")) for l in va)
        names = {l.split("|")[0] for l in sp}
        for l in dx:
            for e in l.split("|")[1].split(";"):
                s, fs = e.split("=")
                assert s in names, f"dex species {s} has no species file"
                for f in fs.split("/"):
                    disp, unl = f.split(">")
                    assert disp and unl and not (set(disp) & BAD), f
        for l in sp:
            assert len(l.split("|")) == 5, l
            for f in l.split("|")[4].split(";"):
                assert len(f.split("~")) == 10, f
        nat = next(l for l in dx if l.startswith("national|"))
        assert dx[0].startswith("national|") and "vulpix=Normal>Normal/Alola>Alola" in nat, nat[:200]
        assert sum(1 for _ in nat.split(";")) > 1000
        vul = next(l for l in sp if l.startswith("vulpix|"))
        assert "Alola~alolan~ice~38,41,40,50,65,65~6~99~0.6~cobblemon.species.vulpix-alola.desc~snowcloak,snowwarning~" in vul, vul
        bul = next(l for l in sp if l.startswith("bulbasaur|"))
        assert bul.endswith("~overgrow,chlorophyll~minecraft:melon_seeds*1*0-1*100,cobblemon:miracle_seed*1**5"), bul[-120:]
        assert vul.startswith("vulpix|37|1|0.25|Normal~~fire~"), vul
        print("selftest ok")
    else:
        OUT.parent.mkdir(exist_ok=True)
        OUT.write_text("// @generated by tools/gen_pokedex.py from Cobblemon 1.8.4's dexes, dex_entries and species JSON.\n"
                       f'pub const DEXES: &str = r"{chr(10).join(dx)}";\n'
                       f'pub const SPECIES: &str = r"{chr(10).join(sp)}";\n'
                       f'pub const VARIATIONS: &str = r"{chr(10).join(va)}";\n')
        print(OUT, len(dx), "dexes", len(sp), "species", OUT.stat().st_size // 1024, "KB")
