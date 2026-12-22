"""Convert the documented RCT team subset into a League team field for review."""
import csv
import json
import re
import sys
from pathlib import Path

with (Path(__file__).parent.parent / "explorer/species.csv").open(encoding="utf8") as data:
    available = {r["species"] for r in csv.DictReader(data) if r["implemented"] == "1"}


base = Path(__file__).resolve().parents[2]
root = base / ("core" if (base / "core").exists() else "mod")
catalog = root / "data/cobblemon/horizon"
items = {entry.stem for folder in ("item", "block") for entry in (catalog / folder).glob("*.json")}
items.intersection_update(entry.stem for entry in (root / "assets/cobblemon/items").glob("*.json"))
abilities, move_ids = set(), set()
with (root / "src/party/data.rs").open(encoding="utf8") as source:
    table = None
    for line in source:
        if line.startswith("pub const "):
            table = line.split()[2].rstrip(":")
            line = line.partition('r"')[2]
        if "|" not in line:
            continue
        if table == "SPECIES":
            fields = line.split("|")
            for index in (2, 11):
                abilities.update(fields[index].split(","))
        elif table == "MOVES":
            move_ids.add(line.partition("|")[0])
        if line.rstrip().endswith('";'):
            table = None
natures = set(re.findall(r'"([a-z]+)"', (root / "src/party/mod.rs").read_text(
    encoding="utf8").split("const NATURES:", 1)[1].split("];", 1)[0]))


# Two abilities implemented by the bundled simulator even without their origin species.
simulator = (root / "src/battle/showdown_js.rs").read_text(encoding="utf8")
abilities.update(name for name in ("grimneigh", "soulheart") if f"  {name}: {{" in simulator)
del simulator
vanilla_items = {"minecraft:gold_nugget"}


def identifier(value):
    if not isinstance(value, str) or not re.fullmatch(r"(?:cobblemon:)?[a-z0-9_]+", value):
        raise ValueError(f"unsupported identifier {value!r}")
    return value.removeprefix("cobblemon:")


def convert(trainer):
    fmt = trainer.get("battleFormat", "GEN_9_SINGLES")
    minimum = {"GEN_9_SINGLES": 1, "GEN_9_DOUBLES": 2}.get(fmt)
    if minimum is None:
        raise ValueError(f"unsupported format {fmt}")
    team = trainer["team"]
    if not isinstance(team, list) or not minimum <= len(team) <= 6:
        raise ValueError("incompatible team size")
    result, highest = [], 0
    for member in team:
        unsupported = set(member) - {"species", "level", "nature", "ability", "moveset", "heldItem", "ivs", "evs", "aspects", "gender"}
        if unsupported:
            raise ValueError(f"review unsupported fields {sorted(unsupported)}")
        species = identifier(member["species"])
        if species not in available:
            raise ValueError(f"unavailable species {species}")
        level = member.get("level", 1)
        if type(level) is not int or not 1 <= level <= 100:
            raise ValueError(f"invalid level {level}")
        highest = max(highest, level)
        props = [species, f"level={level}"]
        if "gender" in member:
            gender = member["gender"].lower()
            if gender not in ("male", "female", "genderless"):
                raise ValueError("invalid gender")
            props.append("gender=" + gender)
        stats = dict(hp="hp", atk="attack", **{"def": "defence"}, spa="special_attack",
                     spd="special_defence", spe="speed")
        for key, limit in (("ivs",31), ("evs",252)):
            values = member.get(key,{})
            if not isinstance(values,dict):
                raise ValueError("invalid stats")
            for stat, amount in values.items():
                if stat not in stats or type(amount) is not int or not 0 <= amount <= limit:
                    raise ValueError("invalid stat")
                props.append(f"{stats[stat]}_{key[:-1]}={amount}")
            if key == "evs" and sum(values.values()) > 510:
                raise ValueError("EV total exceeds 510")
        if not isinstance(member.get("aspects", []), list):
            raise ValueError("invalid aspects")
        for aspect in member.get("aspects", []):
            if not re.fullmatch(r"[a-z0-9_-]+",aspect):
                raise ValueError("unsupported aspect")
            props.append("aspect=" + aspect)
        if "heldItem" in member:
            held = member["heldItem"]
            alternatives = held if isinstance(held, list) else [held]
            chosen = next((item.removeprefix("cobblemon:") for item in alternatives
                           if isinstance(item, str) and (item in vanilla_items or item.removeprefix("cobblemon:") in items)), None)
            if not chosen:
                raise ValueError("no native item alternative")
            props.append("held_item=" + chosen)
        for field, known in (("nature", natures), ("ability", abilities)):
            if field in member:
                value = identifier(member[field])
                if field == "ability":
                    value = value.replace("_", "")
                if value not in known:
                    raise ValueError(f"unknown {field}")
                props.append(f"{field}={value}")
        moves = member.get("moveset", [])
        if not isinstance(moves, list) or len(moves) > 4:
            raise ValueError("invalid moveset")
        if moves:
            names = [identifier(move).replace("_", "") for move in moves]
            if not set(names) <= move_ids:
                raise ValueError("unknown move")
            props.append("moves=" + ",".join(names))
        result.append(" ".join(props))
    return fmt, highest, result


def rules(trainer):
    fields = {}
    ruleset = trainer.get("battleRules", {})
    if set(ruleset) - {"maxItemUses"}:
        raise ValueError("unsupported battle rule")
    if "maxItemUses" in ruleset:
        uses = ruleset["maxItemUses"]
        if type(uses) is not int or not 0 <= uses <= 64:
            raise ValueError("invalid item limit")
        fields["maxItemUses"] = uses
    bag = trainer.get("bag", [])
    if not isinstance(bag, list) or len(bag) > 1:
        raise ValueError("unsupported bag")
    if bag:
        item, count = bag[0]["item"], bag[0]["quantity"]
        if item not in {"cobblemon:" + path for path in ("potion", "super_potion", "hyper_potion",
                       "remedy", "fine_remedy", "superb_remedy", "full_restore")}:
            raise ValueError("unsupported medicine")
        if type(count) is not int or not 1 <= count <= 64:
            raise ValueError("invalid medicine count")
        fields["bag"] = dict(item=item, quantity=count)
    return fields


def roster(pairs):
    classes = set(re.findall(r'class: "cobblemon:(league_[a-z0-9_]+)"',
                             (Path(__file__).resolve().parent / "src/implementation/league.rs").read_text(encoding="utf8")))
    teams = {}
    for name, trainer in pairs:
        if name not in classes or name in teams:
            raise ValueError(f"unknown or duplicate league trainer {name}")
        fmt, _, members = convert(trainer)
        teams[name] = {"format": {"GEN_9_SINGLES": "singles", "GEN_9_DOUBLES": "doubles"}[fmt],
                       "members": members, **rules(trainer)}
    if not teams:
        raise ValueError("specify at least one league_id=trainer.json")
    return {"version": 1, "teams": teams}


def export(path, specs):
    pairs = []
    for spec in specs:
        name, filename = spec.split("=", 1)
        pairs.append((name, json.loads(Path(filename).read_text(encoding="utf-8-sig"))))
    data = json.dumps(roster(pairs), indent=2, ensure_ascii=False) + "\n"
    with Path(path).open("x", encoding="utf8") as output:
        output.write(data)


def campaign(campaign_id, entries):
    """Import an explicit, ordered list. Never skip a rejected campaign stage."""
    if not re.fullmatch(r"[a-z0-9_]{1,48}", campaign_id):
        raise ValueError("invalid campaign id")
    stages = []
    for trainer in entries:
        fmt, highest, members = convert(trainer)
        name = trainer.get("name")
        if (not isinstance(name, str) or not name.strip() or len(name.encode()) > 96
                or any(ord(c) < 32 or 127 <= ord(c) <= 159 for c in name)):
            raise ValueError("invalid trainer name")
        # Native skill is a discrete policy, not a search margin.
        ai = trainer.get("ai", {})
        margin = ai.get("data", {}).get("maxSelectMargin")
        skill = {0.15: 5, 0.25: 4}.get(margin, min(5, 1 + highest // 20))
        stages.append(dict(name=name, members=members, skill=skill,
                           format="doubles" if fmt == "GEN_9_DOUBLES" else "singles", **rules(trainer)))
        if len(stages) > 2048:
            raise ValueError("campaign too long")
    if not stages:
        raise ValueError("campaign needs at least one stage")
    return dict(version=2, campaign=campaign_id, stages=stages)


def export_campaign(path, campaign_id, files):
    trainers = (json.loads(Path(f).read_text(encoding="utf-8-sig")) for f in files)
    data = json.dumps(campaign(campaign_id, trainers), indent=2, ensure_ascii=False) + "\n"
    if len(data.encode()) > 8 * 1024 * 1024:
        raise ValueError("campaign exceeds server size limit")
    with Path(path).open("x", encoding="utf8", newline="\n") as output:
        output.write(data)


def self_test():
    member = dict(species="cobblemon:pidgey", level=10, moveset=["tackle"], heldItem="oran_berry")
    assert convert({"team": [member]}) == (
        "GEN_9_SINGLES", 10, ["pidgey level=10 held_item=oran_berry moves=tackle"])
    assert convert({"team": [member, dict(species="oddish", level=15)],
                    "battleFormat": "GEN_9_DOUBLES"})[1] == 15
    for invalid in ([], [member]*7, [dict(member, level=-1)], [dict(member, moveset=["a"]*5)],
                    [dict(member, species="missing")], [dict(member, ivs={"hp":32})]):
        try:
            convert({"team": invalid})
        except ValueError:
            continue
        raise AssertionError(invalid)
    real = dict(member, gender="FEMALE", ivs={"spd":31}, evs={"spe":252},
                heldItem=["external:item","oran_berry"], aspects=["alolan"])
    props = convert({"team":[real]})[2][0]
    for field in ["gender=female", "special_defence_iv=31", "speed_ev=252", "held_item=oran_berry", "aspect=alolan"]:
        assert field in props
    alt = dict(member, ability="cobblemon:keen_eye", nature="cobblemon:jolly",
               heldItem=["missing_item", "cobblemon:life_orb"], moveset=["quick_attack"])
    props = convert({"team": [alt]})[2][0]
    assert props.endswith("held_item=life_orb nature=jolly ability=keeneye moves=quickattack")
    for change in (dict(ability="missing"), dict(nature="missing"), dict(heldItem="missing"),
                   dict(moveset=["missing"]), dict(aspects="alolan")):
        try:
            convert({"team": [dict(member, **change)]})
        except ValueError:
            continue
        raise AssertionError(change)
    sample = ("league_iris", {"team": [member]})
    assert roster([sample]) == {"version": 1, "teams": {"league_iris": {
        "format": "singles", "members": ["pidgey level=10 held_item=oran_berry moves=tackle"]}}}
    for bad in ([], [sample, sample], [("standard", sample[1])]):
        try:
            roster(bad)
        except ValueError:
            continue
        raise AssertionError(bad)
    trainer = dict(name="Example", team=[member], ai=dict(data=dict(maxSelectMargin=0.15)))
    rows = campaign("example", [trainer]*32)["stages"]
    assert len(rows) == 32 and rows[31]["skill"] == 5 and rows[31]["format"] == "singles"
    for cid, entries in [("", [trainer]), ("a", []), ("a", [dict(trainer, name="")]),
                         ("a", [trainer, dict(trainer, team=[])])]:
        try:
            campaign(cid, entries)
        except ValueError:
            continue
        raise AssertionError(cid)
    medicine = dict(item="cobblemon:superb_remedy", quantity=2)
    custom = dict(trainer, battleRules=dict(maxItemUses=4), bag=[medicine])
    assert campaign("audit", [custom])["stages"][0]["bag"] == medicine
    assert roster([("league_iris", custom)])["teams"]["league_iris"]["maxItemUses"] == 4
    for bad in [dict(bag=[medicine]*2), dict(bag=[dict(medicine, quantity=0)]),
                dict(battleRules=dict(maxItemUses=-1)), dict(bag=[dict(medicine, item="missing")])]:
        try:
            rules(bad)
        except ValueError:
            continue
        raise AssertionError(bad)
    for ability in ("grimneigh", "soulheart"):
        props = convert({"team":[dict(member, ability=ability, heldItem=["minecraft:gold_nugget"])]})[2][0]
        assert "held_item=minecraft:gold_nugget" in props and "ability="+ability in props
    print("32 cases passed")


def audit(path):
    from collections import Counter
    from zipfile import ZipFile
    outcomes = Counter()
    with ZipFile(path) as archive:
        for file in archive.infolist():
            if not file.filename.startswith("data/rctmod/trainers/") or not file.filename.endswith(".json"):
                continue
            if file.file_size > 1024 * 1024:
                raise ValueError("oversized trainer file")
            trainer = json.loads(archive.read(file))
            try:
                convert(trainer)
                rules(trainer)
            except ValueError as error:
                outcomes[str(error).split(" species")[0]] += 1
            else:
                outcomes["converted"] += 1
    print(sum(outcomes.values()), outcomes.most_common(12))


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    elif sys.argv[1:2] == ["--export"]:
        export(sys.argv[2], sys.argv[3:])
    elif sys.argv[1:2] == ["--campaign"]:
        export_campaign(sys.argv[2], sys.argv[3], sys.argv[4:])
    elif sys.argv[1:2] == ["--audit"]:
        audit(sys.argv[2])
    else:
        fmt, level, team = convert(json.loads(Path(sys.argv[1]).read_text(encoding="utf8")))
        print(f"// {fmt}")
        print(f"level: {level},")
        print(f"team: &{json.dumps(team)},")
