# Only support Raspberry Pi 5s on the local network

Decision-maker: human

For now, n1 only targets Raspberry Pi 5s on the same local network as the Mac. So we only build and test for arm64: one embedded agent, and app dependencies only need to exist for arm64 Linux. Apps can be built on the Pi itself, with no cross-compiling, and we don't work around the limits of older or smaller Pis. n1 checks for arm64 but not for the model, because the e2e tests run in an arm64 VM; other arm64 machines may work, but are unsupported.

On the network side, n1 assumes the Mac can reach the Pi directly over SSH, and the firewall only accepts private addresses. Remote access is out of scope: no public ingress, relay or VPN support (Tailscale may partly work: the firewall refuses its IPv4 range, but not its IPv6 one; see `tasks/support-tailscale.md`). App traffic therefore stays plain HTTP, without n1 managing domains or certificates. n1 adds no login either, so anything on the local network can reach an app's declared ports. Revisit this before exposing any app beyond the local network.
