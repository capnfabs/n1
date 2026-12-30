# In syncdraw, only the server draws

Decision-maker: agent (unreviewed)

Browsers send lines to the server, and only show the pixels it sends back, including for their own lines. That keeps one drawing algorithm and one order of events, so all screens agree without any merging. The cost is that your own line appears one round trip late, which hardly shows at home and a little over Tailscale. syncdraw should be easy to build rather than fast.
