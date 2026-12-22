#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""The licences of the Rust code built into Hootkey, for the release zips:

    python scripts/crate-notices.py write <folder> [<target>]
    python scripts/crate-notices.py check

`write` makes two files in the folder, for the toolchain's own target or the
one given:

- THIRD_PARTY_CRATES.txt: every crate `hootkey` is built from there, from
  `cargo tree --locked` and so from Cargo.lock, with all the licence files the
  crate ships and the copyright comments in its source.
- RUST_STANDARD_LIBRARY.html: the Rust project's own notices for the standard
  library, from the toolchain that builds Hootkey.

`check` is what CI runs: the same for both released targets, writing nothing.
Both fail, and name the crate, when one has no text for a licence that
deny.toml allows. assets/crate-licenses/ has the texts that crates leave out;
KEPT and STD_KEPT below say which, and fail once they are out of date.
"""

import functools
import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TEXTS = ROOT / "assets" / "crate-licenses"
TARGETS = ("x86_64-pc-windows-msvc", "aarch64-apple-darwin")

# Crates published without a licence file: the licence they declare, the text
# kept for them, and where that is from.
OBJC2 = (
    "objc2.txt",
    "https://github.com/madsmtm/objc2/blob/ee9a7ada2131f5944b8750428e265c15632f2a19/LICENSE-MIT.txt",
)
UIAUTOMATION = (
    "uiautomation.txt",
    "https://github.com/leexgone/uiautomation-rs/blob/bcabe14f9750d85e5ce98be3b3d344f7c8c03ca8/LICENSE",
)
TRIO = "Zlib OR Apache-2.0 OR MIT"
KEPT = {
    "block2": ("MIT", *OBJC2),
    "dispatch2": (TRIO, *OBJC2),
    "objc2": ("MIT", *OBJC2),
    "objc2-app-kit": (TRIO, *OBJC2),
    "objc2-application-services": (TRIO, *OBJC2),
    "objc2-av-foundation": (TRIO, *OBJC2),
    "objc2-core-foundation": (TRIO, *OBJC2),
    "objc2-core-graphics": (TRIO, *OBJC2),
    "objc2-core-media": (TRIO, *OBJC2),
    "objc2-core-text": (TRIO, *OBJC2),
    "objc2-core-video": (TRIO, *OBJC2),
    "objc2-encode": ("MIT", *OBJC2),
    "objc2-foundation": ("MIT", *OBJC2),
    "objc2-quartz-core": (TRIO, *OBJC2),
    "objc2-screen-capture-kit": (TRIO, *OBJC2),
    "objc2-vision": (TRIO, *OBJC2),
    "uiautomation": ("Apache-2.0", *UIAUTOMATION),
    "uiautomation_derive": ("Apache-2.0", *UIAUTOMATION),
}

# The standard library's own crates, which its notices cover as a whole.
STD_OWN = {
    "alloc",
    "core",
    "panic_abort",
    "panic_unwind",
    "proc_macro",
    "profiler_builtins",
    "rustc_std_workspace_alloc",
    "rustc_std_workspace_core",
    "rustc_std_workspace_std",
    "std",
    "std_detect",
    "sysroot",
    "test",
    "unwind",
}
# Its notices only name the licences of those. The toolchain has the texts.
STD_LICENCES = ("Apache-2.0", "BSD-2-Clause", "MIT", "Unicode-3.0")
# Crates in it that its notices leave out: the texts kept for them, and where
# those are from.
BUILTINS = "https://github.com/rust-lang/rust/blob/1.99.1/library/compiler-builtins"
STD_KEPT = {
    "addr2line": [("addr2line.txt", "https://crates.io/crates/addr2line/0.27.1")],
    "compiler_builtins": [
        ("compiler_builtins.txt", f"{BUILTINS}/LICENSE.txt"),
        ("libm.txt", f"{BUILTINS}/libm/LICENSE.txt"),
    ],
    "object": [("object.txt", "https://crates.io/crates/object/0.39.1")],
}

LICENCE_FILE = re.compile(r"licen[cs]e|copying|copyright|notice", re.I)
# Folders of a crate that aren't built into what uses it.
NOT_BUILT = {"benches", "examples", "tests"}
# How to know a licence's text, with its spaces and line breaks made one.
KNOWN_BY = {
    "MIT": "permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files",
    "Apache-2.0": "apache license version 2.0, january 2004",
    "Apache-2.0 WITH LLVM-exception": "llvm exceptions to the apache 2.0 license",
    "BSD-2-Clause": "redistribution and use in source and binary forms, with or without modification, are permitted",
    "BSD-3-Clause": "may be used to endorse or promote products derived from this software",
    "ISC": "permission to use, copy, modify, and/or distribute this software for any purpose with or without fee is hereby granted, provided that",
    "Zlib": "the origin of this software must not be misrepresented",
    "0BSD": "permission to use, copy, modify, and/or distribute this software for any purpose with or without fee is hereby granted. the software",
    "CC0-1.0": "cc0 1.0 universal",
    "Unicode-3.0": "unicode license v3",
    "BSL-1.0": "boost software license - version 1.0",
}
# A run of comment lines, or a block comment.
COMMENT = re.compile(
    r"(?:^[ \t]*//(?!/)[^\n]*\n?)+|(?:^[ \t]*///[^\n]*\n?)+|^[ \t]*/\*.*?\*/", re.M | re.S
)
COPYRIGHT = re.compile(r"\bcopyright\b|©", re.I)
# An item's documentation can be about a copyright, so there it takes more.
DOCUMENTATION = re.compile(r"\s*(?:///|/\*\*(?!\*))")
COPYRIGHT_LINE = re.compile(r"(?:\bcopyright|©)\s*(?:\(c\)|©|\d{4})", re.I)


def run(*args):
    done = subprocess.run(
        args, cwd=ROOT, stdout=subprocess.PIPE, encoding="utf-8", check=False
    )
    if done.returncode != 0:
        sys.exit(f"error: `{' '.join(args)}` failed")
    return done.stdout


def text_of(data):
    return data.decode("utf-8", errors="replace").replace("\r\n", "\n")


def read(path):
    return text_of(path.read_bytes())


def plain(text):
    return " ".join(text.split()).lower()


def covered(expression, texts, allowed):
    """Whether the texts have what the licence expression asks for, counting
    only licences deny.toml allows: all of an AND, one of an OR."""
    whole = plain("\n".join(texts))
    # crates.io's old way to write OR.
    tokens = re.findall(r"[()]|[^\s()/]+|/", expression)
    tokens = ["OR" if t == "/" else t for t in tokens]

    def either():
        found = both()
        while tokens and tokens[0] == "OR":
            tokens.pop(0)
            found = both() or found
        return found

    def both():
        found = one()
        while tokens and tokens[0] == "AND":
            tokens.pop(0)
            found = one() and found
        return found

    def one():
        name = tokens.pop(0) if tokens else ""
        if name == "(":
            found = either()
            if not tokens or tokens.pop(0) != ")":
                raise ValueError
            return found
        if name in ("", ")", "AND", "OR", "WITH"):
            raise ValueError
        if tokens and tokens[0] == "WITH":
            name = " ".join([name, tokens.pop(0), tokens.pop(0) if tokens else ""])
        return name in allowed and name in KNOWN_BY and KNOWN_BY[name] in whole

    try:
        found = either()
    except ValueError:
        return False
    return found and not tokens


@functools.cache
def host():
    return re.search(r"^host: (.+)$", run("rustc", "-vV"), re.M).group(1)


def crates(target):
    """The crates `hootkey` is built from for the target, Hootkey's own left
    out: normal dependencies, with the macros that write some of its code.
    Those run on this computer, so its own crates are looked up too."""
    metadata = json.loads(
        run(
            *("cargo", "metadata", "--locked", "--format-version=1"),
            *("--filter-platform", target, "--filter-platform", host()),
        )
    )
    own = set(metadata["workspace_members"])
    packages = {(p["name"], p["version"]): p for p in metadata["packages"]}
    tree = run(
        *("cargo", "tree", "--locked", "-p", "hootkey", "-e", "normal"),
        *("--target", target, "--prefix", "none", "-f", "{p}"),
    )
    names = set()
    for line in tree.splitlines():
        name, version = line.split()[:2]
        names.add((name, version.removeprefix("v")))
    found = [packages[n] for n in sorted(names)]
    return [p for p in found if p["id"] not in own]


@functools.cache
def shipped(manifest):
    """The licence files in the crate, and the copyright comments in its
    source, as (where from, text)."""
    folder = Path(manifest).parent
    files = []
    comments = []
    for path in sorted(folder.rglob("*")):
        parts = path.relative_to(folder).parts
        if not path.is_file() or parts[0] in NOT_BUILT:
            continue
        where = "/".join(parts)
        if path.suffix == ".rs":
            data = path.read_bytes()
            # Skips most of the 280 MB of source quickly.
            if b"copyright" not in data.lower() and "©".encode() not in data:
                continue
            for comment in COMMENT.findall(text_of(data)):
                about = COPYRIGHT_LINE if DOCUMENTATION.match(comment) else COPYRIGHT
                if about.search(comment):
                    comments.append((where, comment))
        elif LICENCE_FILE.search(where):
            files.append((where, read(path)))
    return files, comments


def its_own(files):
    """The texts that are the crate's own licence: not those of code copied
    into it, in a folder further down or in a file for third parties."""
    others = re.compile(r"/|third|3rd", re.I)
    return [t for where, t in files if not others.search(where)]


def crate_notices(target, allowed, errors, used):
    """The target's crates, each with its texts."""
    found = []
    for p in crates(target):
        name = f"{p['name']} {p['version']}"
        licence = p["license"] or ""
        own, comments = shipped(p["manifest_path"])
        files = list(own)
        kept = KEPT.get(p["name"])
        if covered(licence, its_own(files), allowed):
            pass
        elif kept and kept[0] == licence:
            used.add(p["name"])
            text = read(TEXTS / kept[1])
            if covered(licence, [*its_own(files), text], allowed):
                files.append((kept[2], text))
            else:
                errors.add(f"{name}: {kept[1]} isn't a text of its licence, {licence}")
        elif kept:
            used.add(p["name"])
            errors.add(f"{name} is under '{licence}', but KEPT says '{kept[0]}'")
        else:
            errors.add(
                f"{name} has no text for its licence, '{licence}', counting only those "
                "in deny.toml's `allow` (its `exceptions` aren't read here). If `allow` has "
                "it, add the text to assets/crate-licenses/ and to KEPT"
            )
        found.append((p, name, licence, files + comments))
    return found


def std_named(html, errors):
    """The crates in the standard library that Rust's notices have a text for.
    Notes an error if its own code is under a licence not in STD_LICENCES."""
    own = re.search(r">In-tree files</h2>(.*?)<h2", html, re.S)
    licences = set()
    for expression in re.findall(r"<b>License:</b>([^<]+)<", own.group(1) if own else ""):
        licences |= set(re.findall(r"[^\s()]+(?: WITH [^\s()]+)?", expression))
    licences -= {"AND", "OR"}
    if not licences:
        errors.add("can't find the standard library's own licences in Rust's notices")
    for licence in sorted(licences - set(STD_LICENCES)):
        errors.add(f"Rust's standard library has code under {licence}: add it to STD_LICENCES")
    crates_in_it = re.findall(r"<h3>\W*([\w-]+?)-\d[^<]*</h3>(.*?)(?=<h3>|$)", html, re.S)
    return {name.replace("-", "_") for name, body in crates_in_it if "<pre" in body}


def std_notices(target, notices, allowed, errors, used):
    """The Rust project's notices for the standard library, and the texts they
    leave out: the licences they name, and those of some crates in it."""
    sysroot = Path(run("rustc", "--print", "sysroot").strip())
    path = sysroot / "share" / "doc" / "rust" / "COPYRIGHT-library.html"
    if not path.is_file():
        errors.add(f"the Rust toolchain has no {path}")
        return "", []
    html = read(path)
    named = std_named(html, errors)
    named |= {p["name"].replace("-", "_") for p, *_ in notices}
    libraries = sysroot / "lib" / "rustlib" / target / "lib"
    inside = {f.name[3:].rsplit("-", 1)[0] for f in libraries.glob("lib*.rlib")}
    if "std" not in inside:
        errors.add(f"no standard library here: run `rustup target add {target}`")
    texts = []
    for licence in STD_LICENCES:
        where = f"licenses/{licence}.txt"
        file = path.parent / where
        text = read(file) if file.is_file() else ""
        if licence not in allowed:
            errors.add(f"Rust's standard library is under {licence}, not in deny.toml's `allow`")
        elif covered(licence, [text], allowed):
            texts.append(("as the Rust project has it", where, text))
        else:
            errors.add(f"the Rust toolchain has no text of {licence} in {file}")
    for name in sorted(inside - STD_OWN - named):
        if name not in STD_KEPT:
            errors.add(
                f"{name}, in Rust's standard library for {target}, isn't in Rust's "
                "notices: add its text to assets/crate-licenses/ and to STD_KEPT"
            )
            continue
        for file, source in STD_KEPT[name]:
            text = read(TEXTS / file)
            if not covered("MIT", [text], allowed):
                errors.add(f"{name}: {file} isn't an MIT text")
            texts.append((name, source, text))
        used.add(name)
    return html, texts


def document(target, notices, std_texts):
    rule = "=" * 78
    out = [
        "THE RUST CODE BUILT INTO HOOTKEY",
        "",
        "Hootkey itself is licensed under GPL-3.0-or-later (see LICENSE). It is",
        "built from the crates below, by other people and under their own",
        "licences. Every licence file a crate ships follows, with the copyright",
        "comments in its source. For a crate that ships none, there is a text from",
        "its project instead, for one of the licences it offers. A text that",
        "several crates share is given once.",
        "",
        "It also has Rust's standard library in it: see",
        "RUST_STANDARD_LIBRARY.html. The licences that file only names, and those",
        "of crates it leaves out, are at the end of this one.",
        "",
        f"Built for {target}. Made by scripts/crate-notices.py.",
        "",
        rule,
        "",
    ]
    for p, name, licence, _ in notices:
        out.append(f"{name}: {licence}")
        out.append(f"    https://crates.io/crates/{p['name']}/{p['version']}")
    # Each text once, with where it is from.
    shared = {}
    for _, name, _, texts in notices:
        for where, text in texts:
            places = shared.setdefault(plain(text), (text, {}))[1]
            places.setdefault(name, []).append(where)
    for name, source, text in std_texts:
        places = shared.setdefault(plain(text), (text, {}))[1]
        places.setdefault(f"Rust's standard library, {name}", []).append(source)
    for text, places in shared.values():
        out += ["", rule]
        for name, where in places.items():
            more = f" and {len(where) - 1} more" if len(where) > 1 else ""
            out.append(f"{name}: {where[0]}{more}")
        out += ["", text.strip("\n")]
    return "\n".join(out) + "\n"


def make(target, errors, used):
    with (ROOT / "deny.toml").open("rb") as f:
        allowed = set(tomllib.load(f)["licenses"]["allow"])
    for name in sorted(allowed - KNOWN_BY.keys()):
        errors.add(f"deny.toml allows {name}: add how to know its text to KNOWN_BY")
    notices = crate_notices(target, allowed, errors, used)
    html, std_texts = std_notices(target, notices, allowed, errors, used)
    return document(target, notices, std_texts), html, len(notices)


def stop_on(errors):
    for e in sorted(errors):
        print(f"error: {e}", file=sys.stderr)
    if errors:
        sys.exit(1)


def cmd_write(args):
    if len(args) not in (1, 2):
        sys.exit("usage: crate-notices.py write <folder> [<target>]")
    if len(args) == 2:
        target = args[1]
    else:
        target = host()
    if target not in TARGETS:
        sys.exit(f"error: Hootkey isn't released for {target}")
    errors = set()
    text, html, count = make(target, errors, set())
    stop_on(errors)
    folder = Path(args[0])
    folder.mkdir(parents=True, exist_ok=True)
    for name, content in (
        ("THIRD_PARTY_CRATES.txt", text),
        ("RUST_STANDARD_LIBRARY.html", html),
    ):
        (folder / name).write_text(content, encoding="utf-8", newline="\n")
    print(f"{count} crates' notices for {target}, in {folder}")


def cmd_check(args):
    if args:
        sys.exit("usage: crate-notices.py check")
    errors = set()
    used = set()
    counts = [f"{make(t, errors, used)[2]} for {t}" for t in TARGETS]
    # First: after an error, not everything has been looked at.
    stop_on(errors)
    for name in sorted((KEPT.keys() | STD_KEPT.keys()) - used):
        errors.add(f"{name} isn't built in, or needs no kept text, any more: take it out")
    files = {v[1] for v in KEPT.values()} | {f for v in STD_KEPT.values() for f, _ in v}
    for path in sorted(TEXTS.iterdir()):
        if path.name not in files:
            errors.add(f"{path.name} in assets/crate-licenses/ isn't used")
    stop_on(errors)
    print(f"every crate has its notices: {', '.join(counts)}")


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    commands = {"write": cmd_write, "check": cmd_check}
    if len(sys.argv) < 2 or sys.argv[1] not in commands:
        sys.exit(__doc__)
    commands[sys.argv[1]](sys.argv[2:])


if __name__ == "__main__":
    main()
