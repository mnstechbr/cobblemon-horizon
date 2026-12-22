"""Cross-check the original modccc archive index without extracting game content."""
import argparse
import csv
import re
from pathlib import Path
from zipfile import ZipFile

HERE = Path(__file__).resolve().parent
KINDS = ("models", "textures", "resolvers", "animations", "posers", "spawn_pool_world")


def catalog(paths):
    result = {kind: set() for kind in KINDS}
    for path in paths:
        if not path.endswith((".json", ".png")):
            continue
        number = re.search(r"/([0-9]{4})_", path)
        if number is None:
            continue
        for kind in KINDS:
            if f"/{kind}/" in path:
                result[kind].add(int(number[1]))
    return result


def comparison(paths):
    index = catalog(paths)
    with (HERE / "species.csv").open(encoding="utf8") as source:
        for row in csv.DictReader(source):
            if row["implemented"] == "0":
                number = int(row["dex"])
                yield [number, row["species"], *(int(number in index[k]) for k in KINDS)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--output", type=Path)
    params = parser.parse_args()
    if params.archive.suffix.lower() == ".txt":
        paths = params.archive.read_text(encoding="utf8").splitlines()
    else:
        with ZipFile(params.archive) as archive:
            paths = archive.namelist()
    rows = list(comparison(paths))
    if not rows or not any(row[2] for row in rows):
        parser.error("no matching models found")
    print(len(rows), dict(zip(KINDS, map(sum, zip(*(row[2:] for row in rows))))))
    if params.output:
        with params.output.open("x", encoding="utf8", newline="") as out:
            writer = csv.writer(out, lineterminator="\n")
            writer.writerow(["dex", "species", *KINDS])
            writer.writerows(rows)


if __name__ == "__main__":
    main()
