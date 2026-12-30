# spec

some tentative principles:

1. should be as little config by default as possible. e.g.: set up a raspberry pi with Ubuntu 26.04 LTS, ensure you can SSH to it, and then `n1 host setup` does everything else, shouldn't need to ask anything except necessary questions during setup. Bar for "necessary questions" should be really high.
2. things that require extra config: e.g. tailscale -- should be enabled with `n1 host enable-feature tailscale`. It should be possible to disable them again with `n1 host disable-feature`.
