// Embed the ed25519 verification public key, set at build time via
// PHYSIS_SIGNING_PUBKEY_HEX=<64hex>. This tells cargo to rebuild the crate
// whenever the variable changes, so option_env! actually sees fresh values.
// The SIGNING PRIVATE KEY is never touched here — only the public key is
// provided, and it is the only verification material in the product binary.

fn main() {
    println!("cargo:rerun-if-env-changed=PHYSIS_SIGNING_PUBKEY_HEX");
    if let Ok(v) = std::env::var("PHYSIS_SIGNING_PUBKEY_HEX") {
        let v = v.trim();
        if v.len() == 64 {
            println!("cargo:rustc-env=PHYSIS_SIGNING_PUBKEY_HEX={v}");
        } else {
            eprintln!(
                "PHYSIS_SIGNING_PUBKEY_HEX must be 64 hex chars (32 bytes), got {} chars",
                v.len()
            );
            std::process::exit(1);
        }
    }
}
