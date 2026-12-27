# Run apps as native systemd units, not containers

Decision-maker: agent (reviewed)

Each app gets its own system user, release folder and generated systemd units. We chose this over Podman, or a mix of both: it is lighter and suits scheduled jobs, while Chrome (needed by termin-checker, the first app, and other website explorers that impersonate the user) makes for a big image with extra settings and slower builds. The cost is weaker isolation, and system packages shared between apps. Docker is out of the question for now; it would also add a root daemon outside systemd, and we'd have to take steps to lock down the ports it exposes.

Snap was considered on 2026-12-27 and passed over on the agent's advice: it needs a `snapcraft` build for every push, has the same Chrome problem, and would still need n1 for shipping, secrets and the firewall. If an app ever needs its own bundled environment, look at Podman first, since systemd can run its containers as ordinary units.
