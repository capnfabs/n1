---
name: deploy-to-rpi
description: Deploy an app to the user's Raspberry Pi with the n1 tool, and manage apps already there. Use when the user wants to deploy, host, install, schedule or run something on the Pi or on their home server, or to upgrade, roll back, pause, uninstall or debug an app there, or when a repo has a deploy.toml.
---

# Deploy to the Raspberry Pi

`n1` does the work; this skill is about configuring it well. The reference for `deploy.toml` and all
commands is the `README.md` at the root of the n1 repo. Read it before writing a config. This skill's
folder is normally a link into a checkout of that repo, so this prints the root:

    git -C <this skill's folder> rev-parse --show-toplevel

If that isn't an n1 checkout, use https://github.com/capnfabs/n1. If the `n1` command is missing, run
`make install` in the checkout.

Don't change the Pi by hand over SSH: the next push would undo or conflict with it. If n1 lacks
something, say so and suggest improving n1. Read-only SSH commands for debugging are fine.

## A new app

1. Look at the repo: language, how it starts, tests, dependencies, state it writes, secrets, ports,
   schedule, existing deploy files or cron entries. Run `n1 status` for the hostnames already in use.
2. Ask only what the repo doesn't answer. Usually:
   - Does it need the internet, or only the local network? (`internet`)
   - Which values are secret? They go in `~/.config/n1/<name>.env`, never in the repo.
   - Is a copy running elsewhere that must stop, and should its data move?
3. Run `n1 init` and edit `deploy.toml`. Then check:
   - It writes only below `$HOME` (`/var/lib/n1/apps/<name>`; use `$HOME`, not the path itself) or `/tmp`.
   - A web app is an `[http.NAME]` section and listens on `$PORT`, which n1 picks. Listening on localhost
     is enough. It opens at `http://<hostname>.local`; the hostname is the app's name unless set.
   - The app accepts that hostname (some frameworks have a list of allowed hosts).
   - Something that runs all the time without being connected to is a `[workers.NAME]` section.
   - Dependencies are pinned, and exist for ARM64 Linux.
   - Code that uses local time matches `timezone`.
   - `check` proves the app can start on the Pi (dependencies, config, data folder) without side
     effects such as sending notifications. Add a small self-check mode if there is none.
   - Jobs without a `schedule` run only through `n1 run JOB`. Offer these for a full run right now or
     a test notification, so the user can see the whole chain working.
   - `test` runs the repo's tests. Consider a test that the schedule is what the app expects.
4. Have the user fill in the secrets file (`chmod 600`). Don't print its values.
5. Commit when the user agrees; `n1 push` ships only committed code.
6. If going live has side effects or replaces another copy, use `n1 push --paused`, then `n1 run JOB`
   if that is harmless, and ask the user before `n1 resume`.
7. Verify with `n1 status <name>` and `n1 logs`. For a web app, also open
   the address that `n1 push` prints from the Mac. Report what you saw.
8. Replace old install instructions in the app's README with the n1 commands.

## Existing apps

- Upgrade, or change a schedule, setting or secret: edit, commit, `n1 push`. Removed or renamed jobs
  are cleaned up by the push.
- Undo: `n1 rollback`. It also restores the old secrets, so a revoked key would come back.
- Remove: `n1 uninstall` keeps the data. Use `--purge` only if the user asked to delete the data.
- n1 sends no alerts. A job that fails is only visible in `n1 status` and `n1 logs`.

## When something fails

- "needs passwordless sudo" or "isn't set up yet": see "Set up a Pi" in the README. The user has to
  run the sudo step on the Pi.
- The push rolled back: the output above "Failed:" has the app's own error.
- `Operation not permitted` on bind: the app listens on another port than `$PORT`.
- "502 Bad Gateway": the app isn't running, or is paused. "No app has this address": wrong hostname.
- Connections time out or are refused: `internet = true` is missing. Other Tailscale devices can't be
  reached at all, on purpose.
- `Read-only file system` or `Permission denied`: it writes outside its data folder.
- Works by hand but not under n1: the sandbox. Relax one setting through `systemd = { … }` for that
  job, and explain why in a comment. Don't turn the sandbox off as a whole.
- Never open the firewall by hand or forward a router port: these apps must stay off the internet.
