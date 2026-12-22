"""Report local evidence only. No downloads, runtime changes or new spawn rules."""
import csv
import json
from pathlib import Path

base = Path(__file__).resolve().parents[2]
root = base / ("core" if (base / "core").exists() else "mod")
bundle = root / "assets/cobblemon/bedrock/pokemon/bundle"


def records(file, start, end):
    return (root / file).read_text(encoding="utf8").split(start, 1)[1].split(end, 1)[0]


def paths(kind):
    return {key.split("/")[1] for path in bundle.glob(kind + "_*.json")
            for key in json.loads(path.read_bytes())}


species = records("src/pokedex/data.rs", 'pub const SPECIES: &str = r"', '";')
spawns = json.loads(records("src/spawn/spawns.rs", 'pub const JSON: &str = r###"', '"###'))
direct = {row["s"] for row in spawns}
kinds = ["models", "resolvers", "posers", "animations"]
folders = [paths(kind) for kind in kinds]
rows = []
for line in species.splitlines():
    name, number, flag, *_ = line.split("|")
    folder = f"{int(number):04d}_{name}"
    rows.append([int(number), name, int(flag), int(name in direct),
                 *(int(folder in names) for names in folders)])
assert len(rows) == len({row[0] for row in rows}) > 0
with Path(__file__).with_name("species.csv").open("w", encoding="utf8", newline="") as out:
    writer = csv.writer(out, lineterminator="\n")
    writer.writerow(["dex", "species", "implemented", "direct_spawn_entry", *kinds])
    writer.writerows(sorted(rows))
for flag in (0, 1):
    group = [row for row in rows if row[2] == flag]
    print(flag, len(group), dict(zip(["direct_spawn_entry", *kinds], map(sum, zip(*(r[3:] for r in group))))))
