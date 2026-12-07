//! physis-license-admin — INTERNAL, never shipped to customers.
//!
//! Issue signed offline perpetual gift licenses. Signing key:
//!   PHYSIS_GIFT_SIGNING_KEY=/path/to/32-byte-hex-seed
//! or PHYSIS_GIFT_SIGNING_KEY_HEX=<hex> for test harnesses.
//! The private key never enters the repository, the product binary, or CI.
//!
//! Usage:
//!   physis-license-admin issue \
//!     --holder "Andrea Gangini" --id GIFT-001 --type founders-gift \
//!     --out andrea.physis-license

use clap::Parser;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::json;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "physis-license-admin",
    version,
    about = "Issue signed offline gift licenses (internal)"
)]
struct Cmd {
    #[command(subcommand)]
    cmd: Sub,
}
#[derive(clap::Subcommand)]
enum Sub {
    Issue {
        #[arg(long)]
        holder: String,
        #[arg(long)]
        id: String,
        #[arg(long, default_value = "founders-gift")]
        r#type: String,
        #[arg(long)]
        out: PathBuf,
    },
}

fn main() -> anyhow::Result<()> {
    let cmd = Cmd::parse();
    let (holder, id, typ, out) = match cmd.cmd {
        Sub::Issue {
            holder,
            id,
            r#type,
            out,
        } => (holder, id, r#type, out),
    };

    let seed_hex = if let Ok(p) = std::env::var("PHYSIS_GIFT_SIGNING_KEY") {
        std::fs::read_to_string(&p)?.trim().to_owned()
    } else if let Ok(h) = std::env::var("PHYSIS_GIFT_SIGNING_KEY_HEX") {
        h.trim().to_owned()
    } else {
        anyhow::bail!("PHYSIS_GIFT_SIGNING_KEY (path to 32-byte hex seed) must be set. This binary must never be shipped; the key never enters the repo, the product binary, or CI.")
    };
    let seed_bytes: [u8; 32] = hex::decode(&seed_hex)
        .ok()
        .and_then(|b| <[u8; 32]>::try_from(b).ok())
        .ok_or_else(|| anyhow::anyhow!("signing key must be 32 bytes hex"))?;
    let sk = SigningKey::from_bytes(&seed_bytes);
    let vk = sk.verifying_key();

    let payload = json!({
        "schema": 1,
        "license_id": id,
        "product": "physis-context",
        "edition": "individual",
        "holder": holder,
        "type": typ,
        "major_version": 1,
        "perpetual": true,
        "issued_at": chrono::Utc::now().to_rfc3339(),
    });
    let sig = sk.sign(payload.to_string().as_bytes());
    let envelope = json!({
        "license": payload,
        "verify_public_keys": [hex::encode(vk.as_bytes())],
        "signature": hex::encode(sig.to_bytes()),
    });
    std::fs::write(&out, serde_json::to_vec_pretty(&envelope)?)?;
    println!("issued {} → {}", holder, out.display());
    println!(
        "verification key (for embedding into the build): {}",
        hex::encode(vk.as_bytes())
    );
    Ok(())
}
