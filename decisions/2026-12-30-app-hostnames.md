# Reach apps at my-app.local, and at my-app.<pi> over Tailscale

Decision-maker: human

Apps get hostnames that need no setup on clients and no change to the home network, which is co-maintained: the Pi must not become its DNS or DHCP server. `my-app.local` (mDNS) works for every device at home, also without internet, but Tailscale doesn't carry mDNS. `my-app.<pi>` works everywhere with Tailscale, but not at home without it, because the router doesn't know names below the Pi's. So we support both, and a proxy treats them the same. Nested names such as `my-app.<pi>.local` were passed over because Windows and Linux don't resolve them reliably.

For Tailscale, a DNS server on the Pi answers for everything below the Pi's name, and one setting in the user's account (split DNS) sends those queries there. New apps then need nothing. Tailscale Services would need steps in the admin console for each app, and an own domain needs internet DNS and makes longer names; a domain could be added later as one more ending. The user adds the setting by hand: Tailscale's command line can't, and an API credential for it could change all DNS settings of the account.
