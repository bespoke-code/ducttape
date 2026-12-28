# Guidelines

## Before you change something
- Prevent double work. When you find a problem or get a task, first run `git fetch` and look at the newest `origin/main`: the problem can be solved there already.
- Then look at the open pull requests (`gh pr list`, `gh pr diff <number>`). If one of them handles the problem, do not fix it again; tell the user which one. Do both checks again before you open a pull request.

## Code
- Desktop app for Linux and macOS on x86-64 and ARM; no cloud.
- Prefer the standard library; add a crate only when it clearly pays off.
- Keep the architecture map current. Start each new file with a `//!` comment whose first sentence says what it does. When you add, move or remove a file or crate, or change what files import, run the generator of the `architecture-map` skill: it must report nothing under "Correct in map.json". When you add a crate or change which crates may depend on each other, update the architecture tests too.
- Performance first: fast, low memory, responsive UI; use threads and parallelism.
- Avoid comment bloat.
- Fix the root cause of a bug, never the symptom. Ask "why" until the root cause is clear, five times at most, and stop earlier when you find it. Prefer a fix that makes this kind of bug impossible.
- Tests check structure and behavior: state, types, API boundaries and lint configuration. Never test by matching strings in source or UI text; such tests go stale and add no value.
- Tests never write or delete files outside their own temporary folder. Code that deletes the files it finds takes its folder as a parameter; its tests give it a temporary folder, never a shared one such as the system temp folder or `$HOME`.
- Run mutation tests only isolated from the host, never directly on it, and never on push.
- Run, click through and photograph the app only in the `app-sandbox` skill (`.claude/skills/app-sandbox/`), never on the desktop of the user. Each agent, subagent or session that does this gets its own sandbox with its own virtual screen.
- Before you ask the user for more permissions, always look for a skill that can help with what you want to do, first in `.claude/skills/` on the latest main.
- Clean up after yourself and respect disk space. Remove the files, folders, containers and volumes your work creates once you no longer need them, also when a run stops early.
- Naming: model code uses film digitization and panorama stitching terms (roll, frame, scan, preview, panorama, canvas, corners, crop, film base), never generic jargon such as `quad`. UI code uses Apple HIG component terms (toolbar, sidebar, inspector, segmented control, disclosure group, popover, HUD panel, sheet, pull-down button).

## UI
- Follow the Apple Human Interface Guidelines; read the actual pages. On Linux, use the GNOME equivalent where macOS has none, such as a header-bar main menu.
- Show photos, controls and results only. Stitching internals (matches, inliers, reprojection error, timings, canvas scale, tuning, layout) go to the log, and to the screen only with Show Stitching Details. Dialogs carry no explanatory or diagnostic text.

## Product
- A scanned film roll is the unit of work: its name is in the window title, frames count from 1 in import order, and export writes one folder named after the roll. The export prefix `FSC` means Film Stills Camera, after `DSC`; keep it.
- A roll holds several panoramas, each a sidebar group; Stitch All stitches every group, and a drag's drop target decides grouping. Never show or ask for the panorama layout (row, 2×2, 3×2); the stitcher handles grids as it is.

## Commits and pull requests
- Conventional commits. The message body explains WHY, then up to 10 bullets on what changed.
- A pull request description gives only why, what changed, and how to test when that is not obvious.
- A pull request description must include screenshots when the change affects the UI, or when a picture explains the behavior more easily than text.
- Pictures in pull requests show only photos that are already public in `docs/`, never private scans.
- In descriptions and commit messages, never write internal work details (base commit, other pull requests, merge or rebase notes, agent notes, chat context), and never repeat what the diff shows (names of tests, functions, types, fields or files). Describe behavior, reason and effect.
- Run `just install-hooks` once per clone: it checks every push and removes merged branches and worktrees after every pull.

## Docs
- ASD-STE100 for technical texts.
- Do not modify top-level Markdown files without prior approval.
- README.md stays short and current: the WHY of the product, then example input and output photos, then installation.
- TODOs and later work go to `docs/draft/TODOs.md`.
