#!/usr/bin/env python3
"""Writes relay/THIRD-PARTY-NOTICES.txt: the licences of what is built into the Whiteboard program.

    python3 scripts/third-party-notices.py            write the file
    python3 scripts/third-party-notices.py --check    exit 1 if the file is not what would be written

The crates are those named by relay/Cargo.lock and page/Cargo.lock. Each crate's own files are read
from the published .crate archive (from cargo's cache, else from static.crates.io) and only after its
SHA-256 matches the checksum in the lock file. Nothing is unpacked to disk and nothing is built.
Python 3.11 or newer, standard library only.
"""

import hashlib
import io
import os
import pathlib
import re
import sys
import tarfile
import tomllib
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
# Under relay/, so every build that copies the relay has it.
OUT = ROOT / "relay" / "THIRD-PARTY-NOTICES.txt"
LOCKS = ["relay", "page"]
# Crate directories of this repository: the lock files name them without a source.
OURS = {"wb-relay": "relay", "wb-page": "page", "wb-smooth": "smooth", "wb-crumple": "crumple"}
LICENCE_FILE = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense)", re.I)
MAX_MEMBER = 512 * 1024

MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
associated documentation files (the "Software"), to deal in the Software without restriction, including
without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the
following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial
portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT
LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO
EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE
USE OR OTHER DEALINGS IN THE SOFTWARE."""

OTHER = """== Other parts ==

DejaVu Sans (fonts built into the program): see DEJAVU-LICENSE.txt and NOTICE.

SQLite (built into the program through the crate libsqlite3-sys): public domain,
https://www.sqlite.org/copyright.html

The Rust standard library (linked into the program and the page): MIT OR Apache-2.0,
Copyright (c) The Rust Project contributors. The MIT text follows; the Apache-2.0 text is among the
licence texts below.

""" + MIT + """

musl libc (linked into the Linux program): its COPYRIGHT file, from the 1.2.5 release, follows.

""" + (ROOT / "scripts" / "musl-COPYRIGHT.txt").read_text(encoding="utf-8")


def lock(directory):
    return tomllib.loads((ROOT / directory / "Cargo.lock").read_text())["package"]


def shipped_deps(directory):
    """The names a crate of ours depends on outside its tests."""
    manifest = tomllib.loads((ROOT / directory / "Cargo.toml").read_text())
    tables = [manifest] + list(manifest.get("target", {}).values())
    names = set()
    for table in tables:
        for kind in ("dependencies", "build-dependencies"):
            for name, spec in table.get(kind, {}).items():
                names.add(spec.get("package", name) if isinstance(spec, dict) else name)
    return names


def split(packages):
    """(shipped, tests_only): sets of (name, version, checksum) of one lock file."""
    by_name = {}
    for p in packages:
        by_name.setdefault(p["name"], []).append(p)
    seen, todo = set(), [p for p in packages if p["name"] in OURS]
    while todo:
        p = todo.pop()
        key = (p["name"], p["version"])
        if key in seen:
            continue
        seen.add(key)
        wanted = shipped_deps(OURS[p["name"]]) if p["name"] in OURS else None
        for dep in p.get("dependencies", []):
            name, *rest = dep.split()
            if wanted is not None and name not in wanted:
                continue
            todo += [d for d in by_name[name] if not rest or d["version"] == rest[0]]
    shipped, other = set(), set()
    for p in packages:
        if p["name"] in OURS:
            continue
        if not p.get("source", "").startswith("registry+"):
            sys.exit(f"{p['name']} {p['version']}: not from crates.io, add it by hand to this script")
        item = (p["name"], p["version"], p["checksum"])
        (shipped if (p["name"], p["version"]) in seen else other).add(item)
    return shipped, other


def archive(name, version, checksum):
    file = f"{name}-{version}.crate"
    home = pathlib.Path(os.environ.get("CARGO_HOME", pathlib.Path.home() / ".cargo"))
    for cached in home.glob(f"registry/cache/*/{file}"):
        data = cached.read_bytes()
        break
    else:
        request = urllib.request.Request(
            f"https://static.crates.io/crates/{name}/{file}", headers={"User-Agent": "third-party-notices"}
        )
        with urllib.request.urlopen(request, timeout=60) as response:
            data = response.read()
    if hashlib.sha256(data).hexdigest() != checksum:
        sys.exit(f"{file}: the checksum differs from the lock file")
    return data


def read_crate(name, version, checksum):
    """(licence expression, authors, [(file name, text)])"""
    top = f"{name}-{version}/"
    manifest, texts = None, []
    with tarfile.open(fileobj=io.BytesIO(archive(name, version, checksum)), mode="r:gz") as tar:
        for member in sorted(tar.getmembers(), key=lambda m: m.name):
            if not member.isfile() or not member.name.startswith(top):
                continue
            path = member.name[len(top):]
            if path.startswith("tests/"):
                continue  # a test's own material is not built into anything
            base = path.rsplit("/", 1)[-1]
            is_text = LICENCE_FILE.match(base) and not base.endswith((".rs", ".toml", ".json", ".py", ".sh"))
            if path != "Cargo.toml" and not is_text:
                continue
            if member.size > MAX_MEMBER:
                sys.exit(f"{name} {version}: {path} is too large to be a licence file")
            body = tar.extractfile(member).read().decode("utf-8", "replace")
            if path == "Cargo.toml":
                manifest = tomllib.loads(body)["package"]
            else:
                text = "\n".join(line.rstrip() for line in body.replace("\r\n", "\n").split("\n")).strip("\n")
                texts.append((path, text))
    licence = manifest.get("license") or f"see {manifest.get('license-file')}"
    return licence, manifest.get("authors", []), texts


def version_key(item):
    return item[0], [int(n) if n.isdigit() else 0 for n in re.split(r"[.+-]", item[1])], item[1]


def render():
    shipped, other = set(), set()
    for directory in LOCKS:
        s, o = split(lock(directory))
        shipped |= s
        other |= o
    other -= shipped
    numbers, users, texts, rows = {}, [], [], []
    for name, version, checksum in sorted(shipped, key=version_key):
        licence, authors, files = read_crate(name, version, checksum)
        if not files:
            by = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in authors) or f"the {name} authors"
            if re.search(r"\bMIT\b", licence):
                files = [("MIT", f"Copyright (c) {by}\n\n{MIT}")]
            elif "Apache-2.0" not in licence:
                sys.exit(f"{name} {version} ({licence}): no licence file in the crate, add one by hand")
        refs = []
        for _, text in files:
            same = " ".join(text.split())  # copies that differ only in line breaks are printed once
            if same not in numbers:
                numbers[same] = len(texts) + 1
                texts.append(text)
                users.append([])
            n = numbers[same]
            if n not in refs:
                refs.append(n)
                users[n - 1].append(f"{name} {version}")
        where = " ".join(f"[{n}]" for n in refs) if refs else "[Apache-2.0 text below]"
        rows.append(f"* {name} {version} | {licence} | {where}")
    if not any("Apache License" in t and "Version 2.0" in t for t in texts):
        sys.exit("no Apache-2.0 text among the crates")
    out = [
        "THIRD-PARTY NOTICES",
        "",
        "Whiteboard (AGPL-3.0-only, see LICENSE and NOTICE) is built with the software below, and each part",
        "keeps its own licence. Written by scripts/third-party-notices.py from relay/Cargo.lock and",
        "page/Cargo.lock: do not edit by hand. The list takes every crate the lock files name for the program,",
        "so some are used only while it is built, or only on another system.",
        "",
        OTHER,
        "== Crates ==",
        "",
        *rows,
        "",
        "== Used by tests only, not in the program ==",
        "",
        *[f"- {name} {version}" for name, version, _ in sorted(other, key=version_key)],
        "",
        "== Licence texts ==",
    ]
    for n, (text, by) in enumerate(zip(texts, users), 1):
        out += ["", "-" * 100, f"[{n}] {', '.join(by)}", "-" * 100, "", text]
    return "\n".join(out) + "\n"


if __name__ == "__main__":
    if sys.argv[1:] not in ([], ["--check"]):
        sys.exit("usage: third-party-notices.py [--check]")
    made = render()
    if sys.argv[1:]:
        if not OUT.exists() or OUT.read_text() != made:
            sys.exit(f"{OUT.name} is out of date: run python3 scripts/third-party-notices.py")
        print(f"{OUT.name} is up to date")
    else:
        OUT.write_text(made)
        print(f"{OUT.name}: {len(made)} bytes")
