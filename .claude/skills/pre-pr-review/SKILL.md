---
name: pre-pr-review
description: Review a branch's changes before a pull request is opened, to find what an automated or human reviewer would otherwise send back - stale state, half-finished failure paths, errors reported as success, input edges, tests that can't fail, and docs that claim more than the code does. Use it before opening or submitting any PR, before pushing follow-up fixes to one, and when the user says "review my changes", "is this ready for a PR", "check this before I push" or "what would CodeRabbit say", even if they don't name the skill.
---

# Pre-PR review

Find the problems a careful reviewer would raise, while they are still cheap to fix. The questions below come from sorting several hundred real review comments by cause, and they apply to code, scripts, config and docs alike.

Formatters, linters and tests already cover style and the normal path. What gets past them is mostly one thing: the code is right when everything goes as expected, and nobody asked what happens otherwise. So spend the time there.

## 1. Get the whole change in view

- Diff against the merge base with the target branch, and include uncommitted and untracked files.
- Read the repository's own rules (CLAUDE.md, AGENTS.md, CONTRIBUTING) and any design notes the change touches. A limitation that they, or the change's own description, knowingly accept isn't a finding. Code that breaks a promise they make is, and so is a limitation that turns out wider than they say.
- Run the project's own checks, or confirm they have passed, so the review doesn't repeat them.
- Read whole functions, not just the changed lines, and follow each changed function to its callers and to what it calls. Most real findings need two places to be read together.

## 2. Have it reviewed twice, independently

If you were started as one of the two reviewers below, skip this section and do the review yourself.

One review misses things, and a second one misses different things. When this was tried on past pull requests, a review with the questions in section 3 and a plain one without them each found about three quarters of what the pull request's reviewer had raised. Together they found clearly more than either did alone.

So start two reviewers with fresh context, at the same time. They also read what the code says, where the author tends to read what was meant.

- **With the questions:** point it to this file and ask it to get the change in view as section 1 says, and then to do sections 3 to 5 itself.
- **Without them:** ask for a careful code review that reports the problems a reviewer would raise. Don't mention this file or its questions, and ask it not to load a review skill, because the point is to have someone look in other places.

Give both the repository, the two commits or branches to compare, whether uncommitted and untracked files belong to the change, what it is for, how the project's checks went, and the limits: read only, and no reviewers of their own. Don't pass on your reasoning, your doubts or the other one's findings. For a large change, split it by area and use a pair for each.

Your own part is to merge the reports, not to review the change once more. Join findings with the same cause, and check each one against the code as section 4 says, whichever reviewer it came from. Where one calls something sound and the other reports a problem there, trace the case yourself instead of counting votes.

For a small change, up to about 100 changed lines in one area, the reviewer with the questions is enough. Use both anyway where a mistake could lose data, open a security hole or be hard to undo.

If you can't start other reviewers, do the plain review first and write its findings down. Then go through the questions as a separate review. For a small change, the questions alone are enough.

## 3. Ask these questions

Work from a list, not from an overall impression. For each question:

1. Write down the places in the change that it applies to: every wait, every call that can fail, every constructor, every new test, every claim in the docs.
2. At each place, make up one concrete bad case and trace it through the code, line by line.

Reading the diff once and answering in general terms ends with whole areas called sound that nobody tried to break. Give tests and scripts the same attention as the main code; they are easy to skim, and just as often wrong.

### What could have changed in between?

Look wherever something is read and then acted on after a wait, a callback, a queue, a lock release or a call to another process.

- Is the value still true when it is used? Either check again at that point, or deliberately use the one captured at the start.
- When work is cancelled, paused, replaced or restarted, can a late result, a queued event or an old timer from before be taken for the new one's?
- At start-up, can a change slip in between reading the current state and subscribing to changes? Can a worker run before its initial settings apply?
- Do values that are used together come from the same moment?
- Can something change and change back without being noticed? Code that looks only at the latest value misses an off and on again.
- Is something checked at one moment taken to hold for a whole period?

### What is left behind when a step fails?

Pick each step that can fail, and follow what happens next.

- Is everything that was acquired, started or temporarily changed released on every way out: early return, error, cancel, crash? Does one failing clean-up step skip the others?
- If it stops halfway through several steps, what state is left, and does the next run recover from it? Can the recovery itself be blocked by an earlier check?
- Can a call block forever? Can a retry go on forever, repeat an error that won't go away, or carry its back-off into a fresh start?
- Are "done" flags, caches and last-known values updated only after success, and cleared after a failure?

### Can a failure or an unknown pass for "fine"?

- Where is an error dropped, replaced by a default, or only logged? What do the caller, the exit code and the user then believe?
- Does "couldn't check" look the same as "checked, and there is nothing"? Empty lists, null, zero and false often hide this.
- Does handling meant for one specific error accept every error?
- Is a request that was accepted, queued or sent treated as if it had finished?
- Can the user see the problem and act on it? Is the fallback itself usable, and does a warning go away once the problem is fixed?

### What input breaks it?

- Numbers: zero, negative, huge, NaN and infinity, and overflow when multiplying or converting. Comparisons with NaN are false, so a "reject if below" check lets it through. Wherever the code divides, inverts, adds up or keeps state between calls, work out the result for one extreme but accepted value, and then for the next ordinary one.
- Requirements: what does a function or type say it needs from its caller, such as unique ids, the same order or length, a unit or an origin? Is that checked, or does breaking it give a wrong answer without an error?
- Collections and files: empty, one item, duplicates, another order, missing parts, truncated, or the right size with the wrong layout.
- Options: unknown names, contradictions, and values that make the run do nothing but still succeed.
- The same thing written another valid way: quoting, several lines, relative paths, links, letter case. Prefer the format's real parser to matching text.

Before reporting one of these, check whether something earlier already rules the value out.

### Who else uses this file, setting or process?

- Does a read-change-write lose an edit someone else made in between? Does it change only the part this code owns?
- Are files replaced whole, through a temporary file that no other run shares?
- Does undo or clean-up touch only what this run made? Names and process ids can belong to someone else by then.
- What if two copies run at once?
- Is the thing that was checked or approved the very thing that gets used, or could it be swapped in between? Is any permission, or any data that is logged or shared, wider than it needs to be?

### Do the numbers and reports mean what they say?

For changes that count, measure, log or summarise:

- Which cases are missing from the count or the total: skipped, failed, rejected, or returned early? Is "no data" shown as 0?
- Does the label match what was measured, under which conditions, and actual rather than requested values?

### Would the tests notice a bug?

- For each new test, name the bug that would make it fail. If undoing the change leaves it green, it doesn't test the change. Common reasons: fixtures too uniform to show a mix-up, checks that accept several outcomes, and waits that old data or a fallback can satisfy.
- Can it fail when the code is right? For each wait, write down what has certainly happened when it returns, and what may not have. Started isn't still running, and counted isn't stored. Fixed sleeps and assumptions about which thread runs first belong here too.
- Does it clean up when it fails? Does a fake keep the real one's contract?

### Do the words match the code?

This covers docs, comments, help text, error messages, changelog entries and the PR description, and it is one of the most common findings.

- Check each statement about behaviour against the code. Be suspicious of *always, never, only, every, guarantees, at most* and *first*, and name the exceptions a reader will run into.
- Is a single measurement or an estimate written as a limit? Is something untested presented as known?
- Would the instructions work exactly as written from a clean start, with those names, paths and steps?
- What existing text does this change make untrue?

### Is every other place updated?

- Search for the changed names, and for the pattern that was fixed. Look at other platforms and backends, mocks, examples, scripts, and anything the main build doesn't compile.
- If two places must make the same decision, do they share the code or the exact same rule?

## 4. Prove each finding

For each candidate, write down the concrete case: this input or order of events, through these lines, gives this wrong result. Then try to disprove it by reading the guards before it and the callers.

- Drop it if you can't name a case that can really happen.
- Keep small ones that can. A rare but reachable wrong result is worth a line, as long as it is ranked as minor.
- Say so when you couldn't confirm something, rather than guessing.
- Leave out style preferences, and problems the change neither caused nor made worse. To tell, look at the same place before the change. Mention a serious older one separately, after the findings.

## 5. Report

List the findings with the most harmful first:

```
**<major|minor> - <what to fix, as one sentence>** (path:line)
When <concrete case>, <what goes wrong>. <Smallest fix, or the choice to make.>
```

Call it major if people will meet it in normal use, or if it loses data, opens a security hole or breaks something the docs promise. The rest is minor.

Finish with what you found sound, naming the case you tried for each rather than only the area, and what you could not check, such as behaviour on hardware you don't have. "Handles bad values" is a claim that needs a value traced through it, just like a finding. If there is nothing to report, say that plainly; don't pad the list.

## 6. Fix, then review the fixes

Fix the findings if the user asked for that, or if this review is a step in your own work towards the PR. Leave design choices to the user.

Then have the fixes reviewed the same way as in section 2. Give the reviewers the findings the fixes answer, so they can also check that each one is really solved. Fixes are written quickly and concern the hardest parts of the code, so they are a common source of the next round of comments: the new clean-up that deletes the only backup, the new check that sits after the early return, the doc that still describes the old behaviour. Look for the same mistake elsewhere too. Stop when a pass over the latest fixes finds nothing new.
