"""INS-7: list what a Linux build carries, and copy the licenses.

Usage: dependencies.py APPDIR CARGO_TOML LICENSE_DIR BUILD_DIR
"""
import json
import pathlib
import shutil
import subprocess
import sys

stage, manifest, licenses, build = map(pathlib.Path, sys.argv[1:])


def run(*command):
    return subprocess.run(command, capture_output=True, text=True, check=True).stdout


meta = json.loads(run("cargo", "metadata", "--manifest-path", str(manifest), "--format-version",
                      "1", "--locked", "--filter-platform", "x86_64-unknown-linux-gnu"))
lines = ["Rust packages (name version: license)"]
lines += sorted(f"{p['name']} {p['version']}: {p['license']}" for p in meta["packages"])

# Which Ubuntu package each bundled library and Qt plugin came from.
ours = stage / "usr" / "bin"
# Libraries built from Mumble's own tree (RNNoise) are no Ubuntu package's; their
# licenses came with the source.
built = {f.name for f in build.rglob("*.so*")}
bundled = [f for f in (stage / "usr").rglob("*.so*")
           if ours not in f.parents and f.name not in built and not f.is_symlink()]
packages, unknown = set(), []
for library in sorted(bundled):
    found = subprocess.run(["dpkg", "-S", f"*/{library.name}"], capture_output=True, text=True)
    owners = {line.split(":")[0] for line in found.stdout.splitlines()}
    if not owners:
        unknown.append(library.name)
    packages |= owners
if unknown:
    sys.exit(f"no package, so no license, for: {', '.join(unknown)}")

lines += ["", "Libraries from Ubuntu 22.04 (package version); source: apt-get source, or Launchpad"]
(licenses / "ubuntu").mkdir(exist_ok=True)
for package in sorted(packages):
    lines.append(run("dpkg-query", "-W", "-f=${Package} ${Version}", package))
    shutil.copy(f"/usr/share/doc/{package}/copyright", licenses / "ubuntu" / f"{package}.txt")
# The full texts those files point to.
shutil.copytree("/usr/share/common-licenses", licenses / "ubuntu" / "common-licenses")

(licenses / "dependencies.txt").write_text("\n".join(lines) + "\n")
