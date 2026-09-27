---
name: release
description: Record player-facing changelog notes and cut/publish a Phoenix Launcher release (version bump, annotated tag whose body is the changelog, CI build + seal + publish). Use when a user-visible change lands (to note it), when asked to release/ship/tag/bump the launcher, or when a release run failed and needs recovery.
---

# Releasing the launcher

The mechanics are owned by `dev/release.js` (its header comment). Read it before acting; this skill
is only the procedure and the judgement calls around it. Scope: the launcher only — the mod's notes
ship from the dist repo.

## 1. Notes

The notes are written as work lands — the `changelog` skill. Before cutting, run its audit (commits
since the last tag vs. the staged notes) so nothing player-visible ships unmentioned.

## 2. Cut

1. `node dev/release.js show` — reread the notes as a player would; fix wording in `CHANGELOG.md`.
2. Pick the bump. Precedent: any `Added` → `minor`; only `Fixed`/`Changed` → `patch`; `major` has
   never been used — ask.
3. `node dev/release.js cut <patch|minor|X.Y.Z>` — rehearsal, writes nothing. Every `refused:` line
   is a real defect: fix the cause, never work around the script or hand-roll any step of it.
4. Show the user the rehearsal output and get an explicit go. `--yes` is irreversible in the way
   that matters: a published tag is seen by every client and cannot be taken back.
5. `node dev/release.js cut <same arg> --yes` — bumps, commits `chore: X.Y.Z`, tags, verifies the
   tag body, pushes `main` then the tag, and resets `CHANGELOG.md`.

## 3. Verify the publish

No `gh` on this machine; the repo is public, so the tokenless API works:

    curl -s "https://api.github.com/repos/Pr0j3ctPh03nix/phoenix-launcher/actions/workflows/release.yml/runs?per_page=1" | grep -E '"(head_branch|status|conclusion|html_url)"' | head -4
    curl -s https://api.github.com/repos/Pr0j3ctPh03nix/phoenix-launcher/releases/latest | grep -E '"(tag_name|draft)"|"name": "(phoenix-launcher|manifest)'

Done means: the run for the tag concluded `success`, and `releases/latest` is the new tag, not a
draft, carrying `phoenix-launcher.exe`, `.exe.sha256`, `manifest.json` and `manifest.json.minisig`.
The build is cold (no cache) — expect a long run; poll with a wait, not a tight loop.

## 4. When the run fails

The contract is `.tooling/docs/publishing.md` § Failure modes. In short:

- **Failed at or after "Publish the release"** — an inert draft remains, invisible to clients.
  Re-running the job is free (no serial spent); that needs the run page in a browser.
- **Failed before publishing** (version check, build) — the tag is on origin with no release, and
  `cut` refuses a tag that exists there. Default: fix on `main`, restore the notes into the now-empty
  staging file, and cut the next patch:

      git tag -l --format='%(contents:body)' vX.Y.Z >> CHANGELOG.md

  Deleting and re-pushing the same tag instead is a destructive choice — ask the user.
- **Published with wrong notes or a bad build** — never move or re-tag a published version. Cut a
  new one.
