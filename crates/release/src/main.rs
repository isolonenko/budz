//! Release helper.
//!
//!   budz-release keygen <secret-key-path>      # once; prints the public key
//!   budz-release sign <manifest.json>          # UPDATE_SIGNING_KEY env = hex secret
//!   budz-release manifest <version> <dir> <base-url>   # writes latest.json from built assets
//!   budz-release verify <manifest.json> <sig> <public-hex>

use std::{collections::BTreeMap, fs};

use anyhow::{Context, bail};
use budz_core::update::{Asset, Manifest, hex, to_hex, verify};
use ed25519_dalek::{Signer, SigningKey};

/// Platform key → release asset file name (must match site/_redirects).
const ASSETS: &[(&str, &str)] = &[
    ("macos", "GameBudz-macos.dmg"),
    ("windows", "GameBudz-windows-x64.exe"),
    ("linux-appimage", "GameBudz-linux-x86_64.AppImage"),
    ("linux-deb", "GameBudz-linux-amd64.deb"),
];

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["keygen", path] => {
            let key = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
            fs::write(path, to_hex(&key.to_bytes()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            }
            println!("{}", to_hex(key.verifying_key().as_bytes()));
        }
        ["sign", manifest] => {
            let secret =
                std::env::var("UPDATE_SIGNING_KEY").context("UPDATE_SIGNING_KEY not set")?;
            let secret: [u8; 32] = hex(secret.trim())?
                .try_into()
                .map_err(|_| anyhow::anyhow!("secret must be 32 bytes"))?;
            let key = SigningKey::from_bytes(&secret);
            let bytes = fs::read(manifest)?;
            let sig = to_hex(&key.sign(&bytes).to_bytes());
            // Self-check before publishing.
            verify(&bytes, &sig, &to_hex(key.verifying_key().as_bytes()))?;
            fs::write(format!("{manifest}.sig"), sig)?;
        }
        ["manifest", version, dir, base_url] => {
            let mut assets = BTreeMap::new();
            for (platform, file) in ASSETS {
                let path = std::path::Path::new(dir).join(file);
                if !path.exists() {
                    eprintln!("note: {file} missing, not listed");
                    continue;
                }
                let sha256 = sha256_hex(&fs::read(&path)?);
                assets.insert(
                    platform.to_string(),
                    Asset {
                        url: format!("{base_url}/{file}"),
                        sha256,
                    },
                );
            }
            if assets.is_empty() {
                bail!("no assets found in {dir}");
            }
            let manifest = Manifest {
                version: version.trim_start_matches('v').to_owned(),
                notes: std::env::var("RELEASE_NOTES").unwrap_or_default(),
                published: std::env::var("RELEASE_DATE").unwrap_or_default(),
                assets,
            };
            println!("{}", serde_json::to_string_pretty(&manifest)?);
        }
        ["verify", manifest, sig, public] => {
            let m = verify(&fs::read(manifest)?, &fs::read_to_string(sig)?, public)?;
            println!("ok: {} ({} assets)", m.version, m.assets.len());
        }
        _ => bail!(
            "usage: keygen <path> | sign <manifest> | manifest <version> <dir> <base-url> | verify <manifest> <sig> <public-hex>"
        ),
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    to_hex(&sha2::Sha256::digest(bytes))
}
