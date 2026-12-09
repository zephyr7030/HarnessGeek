"""Counts product code lines by the 0.2.0 rule (docs/architecture.md §13.1).

Usage: python tools/count-lines.py [<git revision>] [--files]
Without a revision it counts the working tree's tracked files.
"""

import collections
import pathlib
import subprocess
import sys

EXTENSIONS = (".rs", ".kt", ".java", ".ts", ".tsx", ".css", ".mjs", ".sh", ".kts")
TEST_DIRECTORIES = {"tests", "test", "androidTest", "examples", "benches"}
ROOT = pathlib.Path(__file__).resolve().parent.parent


def git(*arguments):
    return subprocess.run(
        ["git", "-C", str(ROOT), *arguments],
        capture_output=True, text=True, encoding="utf-8", errors="replace", check=True,
    ).stdout


def counted(path):
    parts = path.split("/")
    return (
        path.endswith(EXTENSIONS)
        and parts[0] != "tools"
        and not TEST_DIRECTORIES.intersection(parts[:-1])
        and ".test." not in parts[-1]
    )


def lines(path, revision):
    if revision:
        text = git("show", f"{revision}:{path}")
    else:
        text = (ROOT / path).read_text(encoding="utf-8", errors="replace")
    rows = text.splitlines()
    if path.endswith(".rs"):
        for index, row in enumerate(rows):
            if row.strip().startswith("#[cfg(test)]"):
                return index
    return len(rows)


def area(path):
    parts = path.split("/")
    if parts[0] == "rust" and parts[1] == "crates":
        return "rust/" + parts[2]
    return parts[0] + " " + path.rsplit(".", 1)[1]


def main():
    arguments = [argument for argument in sys.argv[1:] if not argument.startswith("--")]
    revision = arguments[0] if arguments else None
    listing = git("ls-tree", "-r", "--name-only", revision) if revision else git("ls-files")
    paths = [path for path in listing.splitlines() if counted(path)]
    per_file = {path: lines(path, revision) for path in paths}
    per_area = collections.Counter()
    for path, count in per_file.items():
        per_area[area(path)] += count
    for name, count in per_area.most_common():
        print(f"{count:7d} {name}")
    print(f"{sum(per_area.values()):7d} TOTAL")
    if "--files" in sys.argv:
        for path, count in sorted(per_file.items(), key=lambda item: -item[1]):
            print(f"{count:7d} {path}")


if __name__ == "__main__":
    main()
