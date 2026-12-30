# App Hostnames

Apps should be able to have their own hostnames. So, for `my-app` hosted on `boxname` something like:


- my-app.local
- my-app.n1.local
- my-app.boxname.local

There are a couple of constraints though:
- I also want it to work if you're using tailscale (maybe .local doesn't work for tailscale)
- I don't want to have to make client changes for discovery
- I don't want to have to make _network_ changes except as an optional extra. That is: I know we could solve a bunch of this with search domains set by DHCP, but I don't want to complicate my network setup by making the raspberry pi the DCHP server and therefore the point of failure (the network is co-maintained).
