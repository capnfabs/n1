# Explore HTTPS support

Browsers need it for installable offline apps, camera and clipboard. Not urgent: Tailscale already encrypts its own traffic.

The hard part: today everything at home works without internet, and that should stay. Saved certificates keep working offline until they expire, but renewing them needs internet, and so does looking up a real domain unless something at home answers for it. Neither `.local` nor `.<pi>` names can get trusted certificates.

Options so far:

- **Own domain**, such as `*.pi.example.com`, with a wildcard certificate. One DNS record, then nothing per app. It could point at the Pi's Tailscale address, or at its home address (one URL everywhere, if the Pi also shares that address over Tailscale and it never changes). Routers may block public names that point into the home network; not tested.
- **Tailscale Services**: automatic certificates, but only for Tailscale devices. The Pi must be tagged, each app must be defined in the admin console, and the personal plan allows 10.
- **Only over Tailscale**, with plain HTTP staying at home. Avoids the offline problem; works with either option above.

In n1, another domain is one more ending in `src/proxy.rs`, and the firewall needs port 443. See `decisions/2026-12-30-app-hostnames.md`.

My preference right now is an own / wildcard domain; it's possible to use [Certbot w/ plugins](https://eff-certbot.readthedocs.io/en/stable/using.html#third-party-plugins) to do this just for my own machine. Maybe we'd eventually want to create a way of provisioning these easily for people in the future by hosting a full domain. We'd want it to be a short domain, but could also do some clever things with redirects to make it more ergonomic.
