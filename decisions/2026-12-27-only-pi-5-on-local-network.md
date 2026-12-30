# Only support Raspberry Pi 5s on the local network

Decision-maker: human

For now, n1 only targets Raspberry Pi 5s on the same local network as the Mac. So we only build and test for arm64: one embedded agent, and app dependencies only need to exist for arm64 Linux. Apps can be built on the Pi itself, with no cross-compiling, and we don't work around the limits of older or smaller Pis. n1 checks for arm64 but not for the model, because the e2e tests run in an arm64 VM; other arm64 machines may work, but are unsupported.

On the network side, n1 assumes the Mac can reach the Pi directly over SSH, and the firewall only accepts private addresses. The only remote access is Tailscale, as an optional feature since 2026-12-30 (`2026-12-30-tailscale-is-inbound-only.md`); there is no public ingress or relay. App traffic stays plain HTTP, without n1 managing domains or certificates (see `tasks/explore-https.md`). n1 adds no login either, so anything on the local network, and any Tailscale device that the account allows, can open the apps. Revisit this before exposing any app beyond the local network.
