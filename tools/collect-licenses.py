"""Collect the full license text of every third-party component shipped in the module.

Rust crates linked into the module's executables come from `cargo metadata` and their own
license files; the chat page's npm packages from the lockfile and node_modules; libpcap, the
model catalog and the Android libraries from tools/licenses/. A shipped component
without a license file fails the build, so nothing ships without its text.
"""

import argparse
import json
from pathlib import Path
import subprocess

RUST_ROOTS = ("daemon", "supervisor")
LICENSE_PREFIXES = ("license", "licence", "copying", "notice", "unlicense", "copyright")

# Components whose texts are kept in the repository because their downloads carry none, or
# because one text covers a whole family. Each row: title, files under tools/licenses/.
REPOSITORY_TEXTS = [
    ("libpcap 1.10.6 (BSD-3-Clause), linked into harnessgeekd", ["libpcap-LICENSE.txt"]),
    ("models.dev model catalog (MIT)", ["models.dev-LICENSE.txt"]),
    ("deepseek-ai/chat-demo (MIT), chat page UI components adapted into web/chat", ["deepseek-chat-demo-LICENSE.txt"]),
    ("Apache-2.0: AndroidX, Jetpack Compose, Kotlin and kotlinx libraries in the App, and the Material Icons paths drawn in its chat page", ["Apache-2.0.txt"]),
]


def license_files(folder):
    return sorted(
        path for path in folder.iterdir()
        if path.is_file() and path.name.lower().startswith(LICENSE_PREFIXES)
    )


def rust_packages(rust_dir):
    metadata = json.loads(subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked",
         "--filter-platform", "aarch64-linux-android"],
        cwd=rust_dir, check=True, capture_output=True, text=True,
    ).stdout)
    packages = {package["id"]: package for package in metadata["packages"]}
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    workspace = set(metadata["workspace_members"])
    pending = [id_ for id_ in workspace if packages[id_]["name"] in RUST_ROOTS]
    seen = set()
    while pending:
        current = pending.pop()
        if current in seen:
            continue
        seen.add(current)
        for dependency in nodes[current]["deps"]:
            # Build scripts and tests do not ship; only normal dependencies end up linked.
            if any(kind["kind"] is None for kind in dependency["dep_kinds"]):
                pending.append(dependency["pkg"])
    return sorted(
        (packages[id_] for id_ in seen if id_ not in workspace),
        key=lambda package: (package["name"], package["version"]),
    )


def web_packages(web_dir):
    lock = json.loads((web_dir / "package-lock.json").read_text(encoding="utf-8"))
    for key, entry in sorted(lock["packages"].items()):
        if key and not entry.get("dev"):
            yield key.rsplit("node_modules/", 1)[-1], entry.get("version", ""), entry.get("license", ""), web_dir / key


FIRST_SHOWN = {}


def section(title, texts):
    """One component's texts; a text already printed in full is referred to by where it is."""
    bodies = []
    for text in texts:
        text = text.strip("\n")
        key = " ".join(text.split())
        if key in FIRST_SHOWN:
            bodies.append(f"[Same text as under \"{FIRST_SHOWN[key]}\" above.]")
        else:
            FIRST_SHOWN[key] = title
            bodies.append(text)
    body = "\n\n".join(bodies)
    return f"{'=' * 78}\n{title}\n{'=' * 78}\n\n{body}\n\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("root", "output"):
        parser.add_argument("--" + option, type=Path, required=True)
    args = parser.parse_args()

    missing = []
    parts = ["HarnessGeek third-party licenses: the full text for every component shipped in this module.\n\n"]
    texts = args.root / "tools" / "licenses"
    for title, files in REPOSITORY_TEXTS:
        parts.append(section(title, [(texts / name).read_text(encoding="utf-8") for name in files]))
    for package in rust_packages(args.root / "rust"):
        folder = Path(package["manifest_path"]).parent
        files = license_files(folder)
        expression = package.get("license") or ""
        title = f"Rust crate {package['name']} {package['version']} ({expression or 'see text'})"
        if not files and "Apache-2.0" in (choice.strip() for choice in expression.split(" OR ")):
            # A crate published without its license files is taken under its Apache-2.0 option.
            files = [texts / "Apache-2.0.txt"]
            title = f"Rust crate {package['name']} {package['version']} (used under Apache-2.0)"
        if not files:
            missing.append(f"rust {package['name']} {package['version']}")
            continue
        parts.append(section(title, [path.read_text(encoding="utf-8", errors="replace") for path in files]))
    for name, version, license_name, folder in web_packages(args.root / "web" / "chat"):
        files = license_files(folder) if folder.is_dir() else []
        if not files:
            missing.append(f"npm {name} {version}")
            continue
        title = f"npm package {name} {version} ({license_name or 'see text'})"
        parts.append(section(title, [path.read_text(encoding="utf-8", errors="replace") for path in files]))
    if missing:
        parser.exit(1, "no license file for:\n  " + "\n  ".join(missing) + "\n")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text("".join(parts), encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
