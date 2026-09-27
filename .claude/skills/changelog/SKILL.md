---
name: changelog
description: Add player-facing entries to the launcher's unreleased changelog (the gitignored CHANGELOG.md staging file) so the next release can gather them under a new version. Use right after a user-visible change lands, when asked to update/populate the changelog, or to audit commits since the last tag for missing notes. Cutting the release itself is the `release` skill.
---

# Updating the unreleased changelog

`CHANGELOG.md` is local and gitignored. Everything below its `---` becomes, verbatim, the body of the
next release tag, which is what players see in What's new and the update banner; above it is a local
title line that never ships. `dev/release.js` owns the format. A fresh clone has no file — create it:

    printf '# next (unreleased) — since %s\n\n---\n' "$(git describe --tags --abbrev=0)" > CHANGELOG.md

Note in the same session the change lands: a note written later is written from the diff, and that
is how things get missed.

## Add an entry

    node dev/release.js note <added|fixed|changed> '<text>'

- Run it through the **Bash tool with single quotes**. In PowerShell, a backtick inside `"…"` is the
  escape character and silently mangles `` `code` `` spans. An apostrophe in the text: `'\''`.
- `note` files the bullet under the right heading, in the app's section order, and refuses headings
  the app does not render. `node dev/release.js show` prints the result and anything unshippable.
- Anything `note` cannot express (rewording, merging, deleting, a free paragraph under the last
  section) is a direct edit below the `---`, followed by `show`.

## What to write

- Precedent is the shipped tags: `git tag -l --format='%(contents:body)' v1.7.1` (and older).
  One bullet = **a bold sentence saying what the player now sees**, then at most one or two plain
  sentences of consequence.
- Only what a player can notice. Refactors, tests, CI, docs and internals are commit messages.
- The baseline is the **last release**, not the last commit. A bug introduced and fixed within the
  unreleased window was never seen by a player: fold it into the note of the change it belongs to,
  don't add it as `Fixed`. A reverted unreleased change loses its note. A later change to an
  unreleased feature rewrites that feature's note rather than adding a `Changed` bullet.

## Audit for missing notes

When asked to populate the changelog, or before a release:

    git log --format='%h %s' "$(git describe --tags --abbrev=0)"..HEAD

Read each candidate's diff, not just its subject, and compare against what `show` prints. Present
the proposed additions and edits to the user before writing them — the wording is what ships.
