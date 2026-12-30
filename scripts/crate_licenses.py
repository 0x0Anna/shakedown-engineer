#!/usr/bin/env python3
"""Collects the licence texts of the Rust crates the released programs are built from.

Usage: python scripts/crate_licenses.py OUTPUT [--target TRIPLE]

Copies the licence files each crate ships, word for word, so that their copyright
lines are kept. Fails if a crate has a licence that is not in ACCEPTED: check that
its terms can be met before adding it there. Needs only Python and cargo.
"""

import argparse
import json
import re
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

# The crates in the release archives (see .github/workflows/release.yml).
PROGRAMS = ["sde-app", "sde-cli"]
SLINT = "LicenseRef-Slint-Royalty-free-2.0"  # needs the Slint badge in README.md
ACCEPTED = {
    "0BSD", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "BSL-1.0", "CC0-1.0", "ISC",
    "MIT", "MIT-0", "Unicode-3.0", "Unlicense", "Zlib", SLINT,
}  # fmt: skip
LICENCE_FILE = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense)", re.I)
NOT_TEXT = {".rs", ".py", ".c", ".h", ".go", ".html", ".toml", ".json", ".yml", ".sh"}
# How the texts that are the same for every project begin, with single spaces.
STANDARD = {
    "Apache-2.0": "Apache License Version 2.0, January 2004",
    "BSL-1.0": "Boost Software License - Version 1.0",
}
MIT_TERMS = """\
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""


def accepted(expression):
    """Whether an SPDX expression can be met with ACCEPTED licences alone."""
    tokens = re.findall(r"[()]|[\w.+-]+", expression.replace("/", " OR "))

    def either():
        ok = both()
        while tokens and tokens[0] == "OR":
            tokens.pop(0)
            ok = both() or ok
        return ok

    def both():
        ok = one()
        while tokens and tokens[0] == "AND":
            tokens.pop(0)
            ok = one() and ok
        return ok

    def one():
        token = tokens.pop(0)
        if token == "(":
            ok = either()
            tokens.pop(0)
            return ok
        if tokens and tokens[0] == "WITH":  # an exception only adds permissions
            del tokens[:2]
        return token in ACCEPTED

    return either() and not tokens


def cargo(*args):
    run = subprocess.run(["cargo", *args, "--locked"], check=True, stdout=subprocess.PIPE)
    return run.stdout.decode("utf-8")


def crates(target):
    """The crates the programs are built from, without those for tests only."""
    # `cargo metadata` has the details, but also lists crates that are not used. Not limited
    # to the target, as build scripts and macros use crates for the computer they run on.
    data = json.loads(cargo("metadata", "--format-version", "1"))
    packages = {(p["name"], p["version"]): p for p in data["packages"] if p["source"]}
    programs = [arg for name in PROGRAMS for arg in ("--package", name)]
    tree = cargo(
        "tree", *programs, "--target", target, "--edges", "normal,build",
        "--prefix", "none", "--no-dedupe", "--format", "{p}",
    )  # fmt: skip
    used = {(n, v) for n, v in re.findall(r"^(\S+) v(\S+)", tree, re.M) if not n.startswith("sde-")}
    return [packages[key] for key in sorted(used)]


def licence_files(folder, declared):
    files = set()
    for path in folder.rglob("*"):
        if not path.is_file() or path.suffix.lower() in NOT_TEXT:
            continue
        if path.parent.name == "LICENSES":
            # One file per licence, also of those not chosen, such as Slint's GPL.
            if path.stem in ACCEPTED:
                files.add(path)
        elif LICENCE_FILE.match(path.name):
            files.add(path)
    if declared:
        files.add(folder / declared)
    return sorted(files)


def host():
    out = subprocess.run(["rustc", "-vV"], check=True, stdout=subprocess.PIPE, text=True).stdout
    return re.search(r"^host: (\S+)", out, re.M).group(1)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("output", type=Path)
    parser.add_argument("--target", help="default: this computer's")
    args = parser.parse_args()
    found = crates(args.target or host())

    refused, texts, without = [], defaultdict(list), []
    originals = {}
    for crate in found:
        label = f"{crate['name']} {crate['version']}"
        licence = crate["license"]
        if licence and not accepted(licence):
            refused.append(f"{label}: {licence}")
        folder = Path(crate["manifest_path"]).parent
        own = {}
        for path in licence_files(folder, crate["license_file"]):
            text = path.read_text(encoding="utf-8", errors="replace").strip("\ufeff\r\n ")
            if text:
                own[" ".join(text.split())] = text
        if not own and not licence:
            refused.append(f"{label}: no licence given")
        if not own:
            without.append(crate)
        for key, text in own.items():
            originals.setdefault(key, text)
            texts[key].append(label)
    if refused:
        sys.exit("Licences not in ACCEPTED:\n  " + "\n  ".join(refused))

    line = "=" * 80
    out = [
        "LICENCES OF THE RUST CRATES IN SHAKEDOWN ENGINEER\n",
        "The programs in this archive are built with the crates below and with the Rust\n"
        "standard library (MIT or Apache-2.0, https://www.rust-lang.org). Some crates are only\n"
        "used while building. Each licence text is a copy of a file the crates come with. For\n"
        "code ported from other projects, see THIRD_PARTY_NOTICES.md.\n",
    ]
    for crate in found:
        where = crate["repository"] or f"https://crates.io/crates/{crate['name']}"
        out.append(f"{crate['name']} {crate['version']}: {crate['license'] or 'see below'}, {where}")
    if without:
        out.append(f"\n{line}\nCrates that come without a licence file\n")
        for crate in without:
            authors = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in crate["authors"])
            who = authors or f"the {crate['name']} authors"
            out.append(f"{crate['name']} {crate['version']}: {crate['license']}, copyright {who}")
        for crate in without:
            # MIT is spelled out below. The others have one text for everybody, which
            # some other crate has to bring.
            licence = crate["license"]
            if re.search(r"\bMIT\b", licence):
                continue
            if not any(n in licence and any(t in k for k in texts) for n, t in STANDARD.items()):
                sys.exit(f"No licence text for {crate['name']} ({licence})")
        out.append("\nThe Apache and Boost licences are among the texts further down.")
        out.append(f"The terms of the MIT License:\n\n{MIT_TERMS}")
    for key, users in sorted(texts.items(), key=lambda item: item[1]):
        out.append(f"\n{line}\nUsed by: {', '.join(users)}\n\n{originals[key]}")
    args.output.write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
    print(f"{args.output}: {len(found)} crates, {len(texts)} texts, {len(without)} without a file")


if __name__ == "__main__":
    main()
