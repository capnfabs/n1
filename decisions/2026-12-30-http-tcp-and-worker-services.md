# Separate `http`, `tcp` and `workers` sections, and n1 picks the ports

Decision-maker: human

`[services.*]` with an optional port became `[http.*]` (reached by hostname) and `[workers.*]` (nothing connects). `[tcp.*]`, with a fixed port that n1 opens, comes later: `tasks/support-tcp-services.md`. The section says how a service is reached, and only accepts the settings that make sense for it. HTTP services no longer choose a port or expose it: the proxy is the only way in, so ports can't clash and don't matter to anyone.

A lone http service is named after the app. With several, each needs a `hostname`; n1 doesn't guess, but the error says how to keep the address that already worked. The change isn't backward compatible, which is fine this early.
