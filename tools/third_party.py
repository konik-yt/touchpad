"""Writes THIRD-PARTY.txt. Run it from the project folder after changing a dependency."""

import json
import pathlib
import subprocess

TARGET = "x86_64-pc-windows-msvc"


def cargo(*args):
    return subprocess.run(
        ["cargo", *args], capture_output=True, check=True, encoding="utf-8"
    ).stdout


# Only what ends up in the .exe, so no build scripts and no macros.
tree = cargo(
    "tree", "--locked", "-e", "normal,no-proc-macro", "--target", TARGET,
    "--prefix", "none", "--format", "{p}",
)
used = {tuple(line.split()[:2]) for line in tree.splitlines() if line}
packages = json.loads(cargo("metadata", "--locked", "--format-version", "1"))["packages"]

by_license = {}
for package in sorted(packages, key=lambda p: p["name"]):
    name, version = package["name"], package["version"]
    if (name, "v" + version) not in used or name == "touchpad":
        continue
    folder = pathlib.Path(package["manifest_path"]).parent
    files = sorted(f for f in folder.iterdir() if f.name.lower().startswith("license"))
    # Every library here offers the MIT license.
    mit = [f for f in files if "mit" in f.name.lower()] or files
    if "MIT" not in package["license"] or not mit:
        raise SystemExit(f"{name}: check its license by hand ({package['license']})")
    text = mit[0].read_text(encoding="utf-8").strip()
    by_license.setdefault(text, []).append(f"{name} {version}")

root = pathlib.Path(cargo("locate-project", "--message-format", "plain").strip()).parent
font = (root / "assets/fonts/OFL.txt").read_text(encoding="utf-8").strip()
rust = "The Rust standard library is available under the MIT license.\nCopyright (c) The Rust Project Contributors. See https://github.com/rust-lang/rust/blob/main/COPYRIGHT"
parts = ["touchpad.exe contains the following work by other people.", f"The Archivo font\n\n{font}", rust]
parts += [", ".join(names) + "\n\n" + text for text, names in by_license.items()]
line = "\n\n" + "=" * 78 + "\n\n"
(root / "THIRD-PARTY.txt").write_text(line.join(parts) + "\n", encoding="utf-8", newline="\n")
