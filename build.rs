//! Embeds the Linux build of n1 in the Mac build, so that one file is all you need.
use std::{env, fs, path::PathBuf};

fn main() {
    let agent = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("target/aarch64-unknown-linux-musl/release/n1");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("agent.bin");
    println!("cargo:rerun-if-changed={}", agent.display());
    println!("cargo:rerun-if-changed=build.rs");
    let is_client = env::var("CARGO_CFG_TARGET_OS").unwrap() != "linux";
    let bytes = if is_client { fs::read(&agent).unwrap_or_default() } else { Vec::new() };
    if is_client && bytes.is_empty() {
        println!("cargo:warning=no Linux build found; run `make build` for a usable n1");
    }
    fs::write(out, bytes).unwrap();
}
