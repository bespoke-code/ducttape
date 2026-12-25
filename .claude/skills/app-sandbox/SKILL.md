---
name: app-sandbox
description: Run, click through and take screenshots of ducttape in a container with its own virtual screen, away from the desktop of the user. Use it whenever you start the app, check a change in the running app, or need before and after pictures for a pull request, and give each subagent or session that does this its own sandbox.
---

# App sandbox

`sandbox.sh` starts a container with a virtual screen of 1600×1000, a window
manager, a mouse and a keyboard. The checkout is read-only in it, and the
settings and the agent socket of the user are out of reach. It needs Docker.

## Steps

1. Start a sandbox with a name of your own and build the app:

   ```bash
   .claude/skills/app-sandbox/sandbox.sh up crop
   .claude/skills/app-sandbox/sandbox.sh build crop
   ```

   To compare with main, start a second one: `sandbox.sh up crop-before <checkout of main>`.

2. Start the app. Without photos, it opens the example photos that are public in `docs/`:

   ```bash
   .claude/skills/app-sandbox/sandbox.sh start crop
   ```

   Wait a few seconds until the photos show. The app log is `/tmp/app.log` in the sandbox. After a change of the code, run
   `build` and `start` again.

3. Click and type with `xdotool`, and look at each picture before you rely on it:

   ```bash
   .claude/skills/app-sandbox/sandbox.sh run crop 'xdotool mousemove 897 80 click 1'
   .claude/skills/app-sandbox/sandbox.sh shot crop after.png
   ```

   To drag, use `mousedown 1`, two or more `mousemove`, then `mouseup 1`, with
   `sleep 0.4` between them. The app needs a frame for each step.

4. Remove the sandbox when you finish, also when you stop early:

   ```bash
   .claude/skills/app-sandbox/sandbox.sh down crop
   ```

   Remove only your own. `sandbox.sh list` shows them all.

## Several agents

- Give each agent that runs the app its own sandbox and its own worktree. Put the
  name of the sandbox and this skill in its instructions.
- A sandbox uses up to 3 GB of memory and 4 CPUs. Look at
  `docker info --format '{{.MemTotal}}'` before you start more than two.
- Do not measure performance while other sandboxes build.

## Screenshots for a pull request

- The repository is public. Show only photos that are already public in `docs/`,
  never the scans in `docs/draft`.
- Take the same view before and after the change.
- Write `![what the picture shows](./after.png)` in the description and attach
  the file: `gh pr create --body-file body.md --attach ./after.png`.

## Limits

The sandbox runs the Linux app on X11 with software rendering. It cannot show the
macOS menu bar, the macOS file panels or Wayland. Say in the pull request what
you could not check.
