# Tailscale is for reaching apps, not for apps to reach out

Decision-maker: human

With the Tailscale feature on, Tailscale devices can reach the Pi's SSH, proxy and DNS server. Apps can't open connections to other Tailscale devices, over IPv4 or IPv6, whatever their `internet` setting, and neither can their builds. One day we might allow this for individual apps.

The firewall enforces it by app user and network interface. The apps' units can't: builds run outside them, and systemd's address filter can't deny Tailscale's IPv6 range while allowing the private range around it. Matching the interface instead of 100.64.0.0/10 also avoids trusting internet providers that use the same range.
