# In syncdraw, only the server draws

Decision-maker: agent (unreviewed)

Browsers send lines to the server, and only show the pixels it sends back, including for their own lines. That keeps one drawing algorithm and one order of events, so all screens agree without any merging. The cost is that your own line appears one round trip late, which hardly shows at home and a little over Tailscale. syncdraw should be easy to build rather than fast.

Decision-maker: human (this paragraph). The colour someone is allocated is their identity. Black is only a pen, so whatever shows who did something uses the allocated colour: the digit of the countdown does, even if whoever started it is drawing in black.
