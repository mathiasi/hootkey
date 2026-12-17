#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""The decision log in docs/decisions/, one file per decision
(docs/DECISIONS.md has the rules):

    python scripts/decisions.py new "<title>"   start one, with a fresh id
    python scripts/decisions.py list            newest first, with titles
    python scripts/decisions.py check           what CI runs

A file is named <date>-<id>.md and starts with "# <id> · <date> · <title>".
D-001 to D-075 keep the numbers they were given in order; every later
decision gets a random id, such as D-k7m2q, so branches made at the same
time never need to agree on the next number.
"""

import datetime
import re
import secrets
import sys
from pathlib import Path

DIR = Path(__file__).resolve().parent.parent / "docs" / "decisions"

# The last decision numbered in order. Later ones get a random id.
LAST_NUMBERED = 75
# Lowercase letters and digits, without the look-alikes 0, 1, i, l and o.
LETTERS = "abcdefghjkmnpqrstuvwxyz"
ALPHABET = LETTERS + "23456789"

ID = r"D-(?:\d{3}|[a-hj-km-np-z][a-hj-km-np-z2-9]{4})"
NAME = re.compile(rf"^(\d{{4}}-\d{{2}}-\d{{2}})-({ID})\.md$")
HEADING = re.compile(rf"^# ({ID}) · (\d{{4}}-\d{{2}}-\d{{2}}) · (\S.*)$")
LINK_LINE = re.compile(r"^\*\*(Supersedes|Superseded by):\*\* (.+)$")
ANY_ID = re.compile(ID)

TEMPLATE = """\
# {id} · {date} · {title}

- **Context:**
- **Options:**
- **Measurements:**
- **Decision:**
- **Not measured:**
"""


def files():
    return sorted(p for p in DIR.iterdir() if p.is_file())


def heading(path):
    with path.open(encoding="utf-8") as f:
        return f.readline().rstrip("\n")


def new_id(taken):
    while True:
        rest = "".join(secrets.choice(ALPHABET) for _ in range(4))
        did = "D-" + secrets.choice(LETTERS) + rest
        if did not in taken:
            return did


def cmd_new(args):
    if len(args) != 1 or not args[0].strip():
        sys.exit('usage: decisions.py new "<title>"')
    taken = set()
    for p in files():
        m = NAME.match(p.name)
        if m:
            taken.add(m.group(2))
    did = new_id(taken)
    date = datetime.date.today().isoformat()
    path = DIR / f"{date}-{did}.md"
    text = TEMPLATE.format(id=did, date=date, title=args[0].strip())
    path.write_text(text, encoding="utf-8", newline="\n")
    print(path.relative_to(DIR.parent.parent).as_posix())


def cmd_list(args):
    rows = []
    for p in files():
        m = HEADING.match(heading(p))
        if m:
            rows.append((m.group(2), p.name, m.group(1), m.group(3)))
    for date, _, did, title in sorted(rows, reverse=True):
        print(f"{date}  {did:<8}  {title}")


def cmd_check(args):
    errors = []
    ids = {}
    links = []
    for p in files():
        m = NAME.match(p.name)
        if not m:
            errors.append(f"{p.name}: not named <date>-<id>.md")
            continue
        date, did = m.groups()
        h = HEADING.match(heading(p))
        if not h:
            errors.append(f"{p.name}: doesn't start with '# {did} · {date} · <title>'")
        elif h.group(1) != did or h.group(2) != date:
            errors.append(f"{p.name}: its heading says {h.group(1)} · {h.group(2)}")
        if did[2:].isdigit() and int(did[2:]) > LAST_NUMBERED:
            errors.append(
                f"{p.name}: numbered ids end at D-{LAST_NUMBERED:03d}; "
                'start a decision with: python scripts/decisions.py new "<title>"'
            )
        if did in ids:
            errors.append(f"{p.name}: {did} is also {ids[did]}")
        ids[did] = p.name
        for line in p.read_text(encoding="utf-8").split("\n"):
            lm = LINK_LINE.match(line)
            if lm:
                links += [(p.name, lm.group(1), x) for x in ANY_ID.findall(lm.group(2))]
    for name, kind, did in links:
        if did not in ids:
            errors.append(f"{name}: '{kind}' names {did}, which has no file")
    for e in errors:
        print(e)
    if errors:
        sys.exit(1)
    print(f"{len(ids)} decisions, all named and headed right, no id twice")


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    commands = {"new": cmd_new, "list": cmd_list, "check": cmd_check}
    if len(sys.argv) < 2 or sys.argv[1] not in commands:
        sys.exit(__doc__)
    commands[sys.argv[1]](sys.argv[2:])


if __name__ == "__main__":
    main()
