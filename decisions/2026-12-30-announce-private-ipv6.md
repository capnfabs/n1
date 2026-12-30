# Announce the Pi's private IPv6 address, or else its link-local one

Decision-maker: human

App names get an IPv6 address next to their IPv4 one, because Macs wait 5 seconds for an answer about IPv6 before they open a `.local` name. It's the Pi's private address (fc00::/7) if the router hands those out. If not, it's the link-local one (fe80::/10), which exists whenever IPv6 is on and reaches as far as `.local` names normally do. Private goes first because link-local addresses only work together with a network interface, and some clients may lose track of that and have to fall back to IPv4.

The public address is never announced: clients would connect from their own public address, which the firewall refuses.

I didn't _super_ understand what's going on here but it seems to work ok and hopefully hasn't added any security holes.
