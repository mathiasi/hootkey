# Security policy

Hootkey sees a lot. It hooks the keyboard, reads other apps through accessibility and from the screen, and clicks for you. A flaw in it could leak what you type or see, or let another program drive it. If you find one, please report it privately.

## Reporting a vulnerability

Use GitHub's private reporting: the repository's **Security** tab, then **Report a vulnerability** ([direct link](https://github.com/mathiasi/hootkey/security/advisories/new)). Only the maintainer sees the report.

Please don't open a public issue, pull request or discussion about it.

Include what you can:
- the Hootkey version or commit, and the operating system and its version;
- what an attacker could do, and what they would need first;
- the steps to reproduce it, or a proof of concept.

## What happens next

- Hootkey has one maintainer, so a reply may take a few days.
- The report stays private while a fix is made. You're kept up to date in the advisory.
- Once a release has the fix, the advisory is published, crediting you unless you'd rather not be named.

## Supported versions

Fixes go into `main` and the next release. Older releases don't get them, so update to the latest.

## Known, and not vulnerabilities

- The Windows build isn't code-signed, and the macOS build isn't notarised. The [README](README.md#installing) says what that means when you install.
- On macOS, Hootkey asks for Accessibility and, as optional, for Screen Recording. On Windows, the released build runs with your own rights, without administrator rights or `uiAccess`. The signed `uiAccess` build in [D-048](docs/decisions/2026-12-03-D-048.md) is one you make and install yourself.
