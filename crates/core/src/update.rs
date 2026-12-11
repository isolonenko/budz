//! Signed update manifests.
//!
//! Each release publishes `latest.json` and `latest.json.sig` (hex ed25519
//! signature over the exact JSON bytes). The app only trusts a manifest signed
//! by [`UPDATE_PUBLIC_KEY`], so a compromised website or redirect can't announce
//! a fake update.

use std::collections::BTreeMap;

use anyhow::{Context, anyhow, ensure};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};

/// Public half of the release signing key (hex). The secret half lives only in
/// CI (`UPDATE_SIGNING_KEY`).
pub const UPDATE_PUBLIC_KEY: &str =
    "5726ea613171d99945598df9a203a4a6405134b4035dc2ce0dd4bdeb0ec301e0";

pub const MANIFEST_URL: &str = "https://budz.win/latest.json";
pub const SIGNATURE_URL: &str = "https://budz.win/latest.json.sig";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Asset {
    pub url: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub published: String,
    /// Keyed by platform: `macos`, `windows`, `linux-appimage`, `linux-deb`.
    pub assets: BTreeMap<String, Asset>,
}

/// Verifies `sig_hex` over `manifest` with `public_hex` and parses it.
pub fn verify(manifest: &[u8], sig_hex: &str, public_hex: &str) -> anyhow::Result<Manifest> {
    let key: [u8; 32] = hex(public_hex)?
        .try_into()
        .map_err(|_| anyhow!("public key must be 32 bytes"))?;
    let sig: [u8; 64] = hex(sig_hex.trim())?
        .try_into()
        .map_err(|_| anyhow!("signature must be 64 bytes"))?;
    VerifyingKey::from_bytes(&key)?
        .verify_strict(manifest, &Signature::from_bytes(&sig))
        .context("update manifest signature is invalid")?;
    Ok(serde_json::from_slice(manifest)?)
}

/// `a > b` for dotted numeric versions (`0.10.0 > 0.9.3`). Pre-release suffixes are ignored.
pub fn is_newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.trim_start_matches('v')
            .split(['-', '+'])
            .next()
            .unwrap_or("")
            .split('.')
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    parse(a) > parse(b)
}

/// Fetches and verifies the manifest; `Some` if it announces a newer version.
/// Blocking; call from a background thread.
pub fn check(current: &str) -> anyhow::Result<Option<Manifest>> {
    ensure!(
        !UPDATE_PUBLIC_KEY.starts_with("__"),
        "update checks are disabled in this build"
    );
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(15)))
        .user_agent("GameBudz-update-check")
        .build()
        .new_agent();
    let manifest = agent.get(MANIFEST_URL).call()?.body_mut().read_to_vec()?;
    let sig = agent
        .get(SIGNATURE_URL)
        .call()?
        .body_mut()
        .read_to_string()?;
    let manifest = verify(&manifest, &sig, UPDATE_PUBLIC_KEY)?;
    Ok(is_newer(&manifest.version, current).then_some(manifest))
}

pub fn hex(s: &str) -> anyhow::Result<Vec<u8>> {
    ensure!(s.len().is_multiple_of(2), "odd hex length");
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| anyhow!("bad hex: {e}")))
        .collect()
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    #[test]
    fn verifies_signed_manifest_and_rejects_tampering() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let public = to_hex(key.verifying_key().as_bytes());
        let json = br#"{"version":"0.2.0","assets":{}}"#;
        let sig = to_hex(&key.sign(json).to_bytes());
        assert_eq!(verify(json, &sig, &public).unwrap().version, "0.2.0");

        let tampered = br#"{"version":"9.9.9","assets":{}}"#;
        assert!(verify(tampered, &sig, &public).is_err());
        let other = to_hex(SigningKey::from_bytes(&[8; 32]).verifying_key().as_bytes());
        assert!(verify(json, &sig, &other).is_err());
    }

    #[test]
    fn version_ordering() {
        assert!(is_newer("0.10.0", "0.9.3"));
        assert!(is_newer("v1.0.0", "0.99.0"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
    }
}
