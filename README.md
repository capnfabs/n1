# n1

One-command deploys of small apps to a Raspberry Pi on the local network. In an app's folder:

    n1 push

tests the app, ships the committed code, installs it, runs its check, and goes back to the previous
release if anything fails. Each app is described by one file, `deploy.toml`.

## Install

Needs Rust with the ARM64 Linux target (`rustup target add aarch64-unknown-linux-musl`).

    make install     # installs `n1`, and links the deploy-to-rpi skill into ~/.claude/skills

Set the default Pi in `~/.config/n1/config.toml`: `host = "me@pi.local"`.

## Set up a Pi

Needs 64-bit Ubuntu 26.04, SSH login with a key, and passwordless sudo. For the last one, on the Pi:

    echo "$USER ALL=(ALL) NOPASSWD: ALL" | sudo tee /etc/sudoers.d/90-n1 && sudo chmod 440 /etc/sudoers.d/90-n1

Anyone with your SSH key then has root on the Pi. Then, on the Mac:

    n1 host setup

This turns on the firewall. If the Mac can't open a new SSH connection afterwards, the firewall
turns itself off again within 60 seconds.

## Commands

    n1 init                      write a starter deploy.toml
    n1 push [--paused] [--dirty] deploy; --paused doesn't start anything, --dirty includes uncommitted changes
    n1 status [APP]              all apps, or one with its releases
    n1 logs [APP] [-f] [-n 50]
    n1 run JOB                   run a job now and show its output
    n1 pause / resume [APP]      a paused app stays paused through pushes and reboots
    n1 rollback [APP] [--to R]   also restores that release's settings and secrets
    n1 uninstall [APP]           keeps the data; --purge deletes it too

Without APP, the app in the current folder is used. `--host` or `N1_HOST` picks another Pi.

## deploy.toml

    name = "my-app"                  # lowercase letters, digits, dashes
    host = "me@other-pi.local"       # optional
    test = "make test"               # on the Mac, before every push
    check = "python app.py --check"  # on the Pi, after installing; failure rolls back
    runtime = "python"               # makes .venv from `requirements` (default requirements.txt)
    build = "make"                   # shell command on the Pi, as the app's user
    packages = ["ffmpeg"]            # apt packages; google-chrome-stable also works
    internet = false                 # may the app contact addresses outside the local network?
    timezone = "Europe/Berlin"       # for schedules and the app itself
    secrets = ["API_KEY"]            # values come from ~/.config/n1/my-app.env on the Mac

    [env]
    LOG_LEVEL = "info"

    [jobs.sync]
    command = "python sync.py"
    schedule = ["*-*-* 06:30/5:00"]  # systemd OnCalendar; test with `systemd-analyze calendar`
    jitter = 60                      # random delay in seconds
    timeout = 120                    # default 300
    catch_up = false                 # run after boot if one was missed while off
    systemd = { MemoryMax = "1G" }   # extra [Service] settings

    [jobs.sync-now]                  # no schedule: only runs through `n1 run sync-now`
    command = "python sync.py --now"

    [services.web]
    command = "./server"             # must listen on $PORT, on all addresses
    port = 8101
    health = "/healthz"              # must answer below 400 after a push

In commands, `python` is the app's venv and `./x` is a file in the release. They are not run by a
shell. `$HOME` is the app's data folder, `/var/lib/n1/apps/<name>`, and the only place it
can write besides `/tmp`.

## How it works

- The Mac binary contains a Linux build of itself, which it copies to the Pi. Installs run there
  detached from SSH, so a dropped connection doesn't interrupt them; n1 reconnects.
- Releases are in `/opt/n1/apps/<name>/releases` (the last 3 are kept), secrets in `/etc/n1/secrets`
  (root only), and units are named `n1-<name>.<job>`. Units an app no longer declares are removed.
- During a push, schedules stop, and running jobs are left to finish.
- Each app has its own user and can't see other apps' data or change its own code.

### Network

The firewall drops all inbound traffic except SSH and declared ports, and accepts those only from
private addresses (10/8, 172.16/12, 192.168/16, link-local, and IPv6 fc00::/7). Traffic arriving
straight from the internet is refused, even over a public IPv6 address. A tunnel or proxy that
forwards from inside the network would get around this. App traffic is plain HTTP.

Separately, systemd only lets each app listen on its own port, and without `internet = true` it can
only talk to private addresses.

ufw can't be used at the same time. Docker's published ports are not covered.

## Tests

    make test    # unit tests
    make e2e     # whole life cycle in an Ubuntu 26.04 VM; needs `brew install lima`
