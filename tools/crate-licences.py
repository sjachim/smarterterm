#!/usr/bin/env python3
"""List the Rust crates built into smarterterm's programs, with their licence texts.

    tools/crate-licences.py [--check] > crate-licences.txt

Takes the crates the shipped programs link (normal dependencies, for this machine's target; not
build scripts, procedural macros' own dependencies or test crates), from the workspace and from the
vendored agent helper, and prints for each one its name, version, licence and the licence files its
published source carries. A text several crates share is printed once and named by the others.
Our own crates are left out: they are covered by LICENSE and NOTICE.md.

A crate published without a licence file gets the standard text of its licence (MIT where it is
one of those offered), printed once at the end. With --check, prints nothing, and fails as a run
would: when a crate is missing, or has no licence file and a licence this script has no text for.

Works offline, from the sources cargo has already downloaded: run a build first.
"""

import hashlib
import json
import os
import re
import subprocess
import sys

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# (workspace, the packages whose programs are shipped)
SOURCES = [
    (REPO, ["st-app", "stctl", "stex", "stmd", "st-session", "stlocal"]),
    (os.path.join(REPO, "vendor", "intelligent-terminal", "tools", "wta"), None),
]
MIT_TEXT = """Copyright (c) <year> <copyright holders>

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
associated documentation files (the "Software"), to deal in the Software without restriction,
including without limitation the rights to use, copy, modify, merge, publish, distribute,
sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT
NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES
OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""
LICENCE_FILE = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense)([-_.].*)?$", re.IGNORECASE)


def target():
    out = subprocess.run(["rustc", "-vV"], capture_output=True, text=True, check=True).stdout
    return re.search(r"^host: (\S+)$", out, re.MULTILINE).group(1)


def metadata(workspace, triple):
    out = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--offline", "--filter-platform", triple],
        cwd=workspace, capture_output=True, text=True, check=True,
    ).stdout
    return json.loads(out)


def shipped(meta, roots):
    """Ids of the packages linked into the roots' programs."""
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    members = set(meta["workspace_members"])
    if roots is None:
        start = list(members)
    else:
        start = [i for i in members if packages[i]["name"] in roots]
        missing = set(roots) - {packages[i]["name"] for i in start}
        if missing:
            sys.exit(f"not in the workspace: {', '.join(sorted(missing))}")
    seen, todo = set(), list(start)
    while todo:
        id_ = todo.pop()
        if id_ in seen:
            continue
        seen.add(id_)
        for dep in nodes[id_]["deps"]:
            # A procedural macro runs in the compiler; its code is not in the program.
            if any(k["kind"] is None for k in dep["dep_kinds"]):
                todo.append(dep["pkg"])
    return {i for i in seen if packages[i].get("source")}, packages


def source_root(manifest_dir):
    """Where a crate's licence files may be: its own folder, or the top of the git checkout it
    came from (a crate of a git repository often has the licence only at the top)."""
    dirs = [manifest_dir]
    parts = manifest_dir.split(os.sep)
    if "checkouts" in parts:
        at = parts.index("checkouts")
        top = os.sep.join(parts[: at + 3])
        if top != manifest_dir:
            dirs.append(top)
    return dirs


def licence_files(package):
    for folder in source_root(os.path.dirname(package["manifest_path"])):
        found = sorted(
            name for name in os.listdir(folder)
            if LICENCE_FILE.match(name) and os.path.isfile(os.path.join(folder, name))
        )
        if found:
            return [(name, open(os.path.join(folder, name), encoding="utf-8", errors="replace").read()) for name in found]
    return []


def apache_text(crates):
    """The Apache License 2.0 as a crate of the list carries it (serde's, whichever version)."""
    for (name, _), p in sorted(crates.items()):
        if name == "serde":
            for file, text in licence_files(p):
                if "Apache License" in text and "Version 2.0" in text:
                    return text
    sys.exit("no copy of the Apache License 2.0 found among the crates")


def main():
    check = "--check" in sys.argv[1:]
    triple = target()
    crates = {}
    for workspace, roots in SOURCES:
        ids, packages = shipped(metadata(workspace, triple), roots)
        for id_ in ids:
            p = packages[id_]
            crates[(p["name"], p["version"])] = p
    out = [
        "Rust crates built into smarterterm",
        "==================================",
        "",
        "smarterterm's programs (and the agent helper in /usr/libexec/smarterterm) contain code from",
        f"the {len(crates)} crates below. Each is listed with the licence its Cargo.toml declares and",
        "the licence files of its published source; a text that several crates carry is printed once,",
        "under the first of them, and named by the others.",
        "",
    ]
    printed = {}
    standard = set()
    for (name, version), p in sorted(crates.items()):
        files = licence_files(p)
        out.append("-" * 78)
        out.append(f"{name} {version}")
        out.append(f"Licence: {p.get('license') or ('see ' + p['license_file'] if p.get('license_file') else 'not declared')}")
        if p.get("repository"):
            out.append(f"Source: {p['repository']}")
        if not files:
            # Of the licences offered, MIT where it is one of them; the text is at the end.
            choice = "MIT" if re.search(r"\bMIT\b", p.get("license") or "") else (p.get("license") or "")
            authors = ", ".join(a for a in p.get("authors", []) if a) or f"the authors of {name}"
            standard.add(choice)
            out.append(f"The published crate carries no licence file: the standard {choice} text at the end of")
            out.append(f"this file applies, the copyright being its authors' ({authors}).")
        for file, text in files:
            digest = hashlib.sha256(text.strip().encode()).hexdigest()
            if digest in printed:
                out.append(f"{file}: the same text as {printed[digest]}.")
            else:
                printed[digest] = f"{file} of {name} {version}"
                out += ["", f"--- {file} ---", text.rstrip(), ""]
        out.append("")
    texts = {"MIT": MIT_TEXT, "Apache-2.0": apache_text(crates)}
    if standard:
        out += ["=" * 78, "Standard licence texts, for the crates above that carry no licence file", ""]
        for licence in sorted(standard):
            out += [f"--- {licence} ---", (texts.get(licence) or f"(no text known for {licence})").rstrip(), ""]
        if any(licence not in texts for licence in standard):
            sys.exit("a crate with no licence file has a licence this script has no text for: " + ", ".join(sorted(standard - texts.keys())))
    if check:
        return
    sys.stdout.write("\n".join(out))


if __name__ == "__main__":
    main()
