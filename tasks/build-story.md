# Come up with a better story about where builds happen

Rust builds (today) happen on the Raspberry Pi which imo is fine for now, but not ideal. We probably need an opinionated policy about the builds, e.g. "n1 only ever deploys binaries" or something - which allows us to be more opinionated about device support and toolchain requirements (i.e. if it's a complete pain to do cross-compilation than the tradeoff might be worth it but if cross-compilation is easy than we can make devices smaller which is _awesome_ given memory acquisition issues right now).
