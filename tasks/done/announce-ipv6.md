# Announce IPv6 addresses for app names

Looking up `syncdraw.local` on a Mac takes 5 seconds, but 0.01 with `curl -4`. Likely cause: `src/publish-names.sh` only announces an IPv4 address, so the question for an IPv6 one goes unanswered. `discobox.local`, which has both, is fast. Measured with `curl`; browsers not checked.

- Announce the Pi's private address (fc00::/7), not its public one: clients would probably connect from their own public address, which the firewall refuses.
- Open question: networks without private IPv6 addresses. Maybe the link-local address; not tested.
- Add an e2e test that asks for the IPv6 address of a `.local` name.
