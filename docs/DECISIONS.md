# Decisions

Every design decision, with the measurements behind it, is a file of its own in [decisions/](decisions/). Each has a date, context, options, measurements and the decision. Decisions without measurements say so.

## Files and ids

- **A decision's file** is `decisions/<date>-<id>.md`, and it starts with `# <id> · <date> · <title>`. The folder lists them oldest first; `python scripts/decisions.py list` prints them newest first, with their titles.
- **Ids:** D-001 to D-075 keep the numbers they were given in order. Every later decision gets a random id of five letters and digits, such as `D-k7m2q`, so branches made at the same time never need to agree on the next number, and never edit the same file to add a decision.
- **Start one** with `python scripts/decisions.py new "<title>"`: it picks an id no file has, writes today's file with the sections, and prints its path. Don't make an id up by hand.
- **CI runs** `python scripts/decisions.py check`. It fails on a file whose name and heading don't match, an id used twice, or a numbered id after D-075.
- **Refer to a decision by its id:** `(D-058)` in code, and `[D-058](decisions/2026-12-08-D-058.md)` in a doc, relative to the doc.
- **When a decision changes an earlier one,** it says so on a line under its heading, such as `**Supersedes:** D-032, its hotkey part.`, and the earlier one gets `**Superseded by:** <id>, …` under its own. The check fails if either line names an id that has no file. D-001 to D-075 say this in their text instead.

## Not yet decided

- Whether D-011's always-visible overlay costs a full-screen app independent flip, which a PresentMon check would show. Until it's measured, D-011 hides the overlay behind full-screen apps.
