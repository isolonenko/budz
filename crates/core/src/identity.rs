use std::path::Path;

use anyhow::Context;
use iroh::{PublicKey, SecretKey, Signature};

/// The user's long-lived keypair. Its public key is the user's id.
///
/// Stored in the OS keychain in release builds (see [`Profile::identity`]).
#[derive(Clone)]
pub struct Identity {
    secret: SecretKey,
}

impl Identity {
    pub fn generate() -> Self {
        Self {
            secret: SecretKey::generate(),
        }
    }

    /// Loads the key at `path`, creating and saving a new one if it doesn't exist.
    pub fn load_or_create(path: &Path) -> anyhow::Result<Self> {
        if path.exists() {
            let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
            let bytes: [u8; 32] = bytes
                .try_into()
                .map_err(|_| anyhow::anyhow!("{} is not a 32-byte key", path.display()))?;
            return Ok(Self {
                secret: SecretKey::from_bytes(&bytes),
            });
        }
        let id = Self::generate();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, id.secret.to_bytes())
            .with_context(|| format!("write {}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(id)
    }

    pub(crate) fn from_secret(secret: [u8; 32]) -> Self {
        Self {
            secret: SecretKey::from_bytes(&secret),
        }
    }

    fn from_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        let bytes: [u8; 32] = bytes
            .try_into()
            .map_err(|_| anyhow::anyhow!("identity key must be 32 bytes"))?;
        Ok(Self {
            secret: SecretKey::from_bytes(&bytes),
        })
    }

    pub fn public(&self) -> PublicKey {
        self.secret.public()
    }

    pub(crate) fn secret(&self) -> &SecretKey {
        &self.secret
    }

    pub(crate) fn sign(&self, data: &[u8]) -> Signature {
        self.secret.sign(data)
    }
}

/// The relay run for GameBudz users. Removable in Settings › Relays.
pub const DEFAULT_RELAY: &str = "https://relay.budz.win";

/// Per-device app data: identity key, display name, configured relays.
///
/// Lives in the OS data dir (e.g. `~/Library/Application Support/dev.budz.budz`),
/// overridable with `BUDZ_DIR` (handy for running two instances on one machine).
pub struct Profile {
    pub dir: std::path::PathBuf,
}

impl Profile {
    pub fn from_env() -> anyhow::Result<Self> {
        let dir = match std::env::var_os("BUDZ_DIR") {
            Some(dir) => dir.into(),
            None => directories::ProjectDirs::from("dev", "budz", "budz")
                .context("no home directory")?
                .data_dir()
                .to_path_buf(),
        };
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    fn use_keychain() -> bool {
        match std::env::var("BUDZ_KEYCHAIN").as_deref() {
            Ok("1") => true,
            Ok("0") => false,
            _ => !cfg!(debug_assertions),
        }
    }

    fn keychain_entry(&self) -> anyhow::Result<keyring::Entry> {
        // One keychain item per profile directory, so test profiles don't collide.
        let account = blake3::hash(self.dir.to_string_lossy().as_bytes()).to_hex()[..16].to_owned();
        keyring::Entry::new("dev.budz.budz", &account).context("open keychain")
    }

    /// Saves a restored identity where [`Profile::identity`] will find it.
    pub fn store_identity(&self, identity: &Identity) -> anyhow::Result<()> {
        let file = self.dir.join("identity.key");
        if Self::use_keychain()
            && self
                .keychain_entry()?
                .set_secret(&identity.secret.to_bytes())
                .is_ok()
        {
            return Ok(());
        }
        std::fs::create_dir_all(&self.dir)?;
        std::fs::write(&file, identity.secret.to_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    }

    /// Whether this profile has no GameBudz data yet (restore is allowed).
    pub fn is_fresh(&self) -> bool {
        !crate::backup::exists(&self.dir)
    }

    /// The device identity.
    ///
    /// Release builds keep it in the OS keychain (macOS Keychain, Windows Credential
    /// Manager, Secret Service), migrating an existing `identity.key` file into it.
    /// Debug builds use the file, because macOS re-prompts for keychain access after
    /// every rebuild of an unsigned binary. `BUDZ_KEYCHAIN=1|0` overrides either way.
    pub fn identity(&self) -> anyhow::Result<Identity> {
        let file = self.dir.join("identity.key");
        if !Self::use_keychain() {
            return Identity::load_or_create(&file);
        }
        let entry = self.keychain_entry()?;
        match entry.get_secret() {
            Ok(bytes) => Identity::from_bytes(&bytes),
            Err(keyring::Error::NoEntry) => {
                // Loads the legacy file or creates one, so the key exists on disk
                // until the keychain has confirmed it holds it.
                let id = Identity::load_or_create(&file)?;
                match entry.set_secret(&id.secret.to_bytes()) {
                    Ok(()) => std::fs::remove_file(&file)?,
                    Err(e) => tracing::warn!(
                        "keychain unavailable ({e}); keeping identity in {}",
                        file.display()
                    ),
                }
                Ok(id)
            }
            // Never replace an identity because the keychain hiccupped.
            Err(e) if file.exists() => {
                tracing::warn!("keychain read failed ({e}); using {}", file.display());
                Identity::load_or_create(&file)
            }
            Err(e) => Err(anyhow::anyhow!("reading identity from keychain: {e}")),
        }
    }

    pub fn name(&self) -> Option<String> {
        let name = std::fs::read_to_string(self.dir.join("name.txt")).ok()?;
        let name = name.trim();
        (!name.is_empty()).then(|| name.to_owned())
    }

    pub fn set_name(&self, name: &str) -> anyhow::Result<()> {
        Ok(std::fs::write(self.dir.join("name.txt"), name.trim())?)
    }

    /// Avatar hue 0–359; derived from the key until the user picks one.
    pub fn hue(&self, identity: &Identity) -> u16 {
        self.pref("hue")
            .and_then(|h| h.parse::<u16>().ok())
            .map(|h| h % 360)
            .unwrap_or_else(|| (u32::from(identity.public().as_bytes()[0]) * 360 / 256) as u16)
    }

    /// A `key=value` preference from `prefs.txt`.
    pub fn pref(&self, key: &str) -> Option<String> {
        let text = std::fs::read_to_string(self.dir.join("prefs.txt")).ok()?;
        text.lines()
            .filter_map(|l| l.split_once('='))
            .find(|(k, _)| k.trim() == key)
            .map(|(_, v)| v.trim().to_owned())
    }

    /// All preferences whose key starts with `prefix`, as (rest of key, value).
    pub fn prefs_with_prefix(&self, prefix: &str) -> Vec<(String, String)> {
        let text = std::fs::read_to_string(self.dir.join("prefs.txt")).unwrap_or_default();
        text.lines()
            .filter_map(|l| l.split_once('='))
            .filter_map(|(k, v)| {
                k.trim()
                    .strip_prefix(prefix)
                    .map(|rest| (rest.to_owned(), v.trim().to_owned()))
            })
            .collect()
    }

    pub fn set_pref(&self, key: &str, value: &str) -> anyhow::Result<()> {
        let path = self.dir.join("prefs.txt");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut lines: Vec<String> = text
            .lines()
            .filter(|l| l.split_once('=').is_none_or(|(k, _)| k.trim() != key))
            .map(str::to_owned)
            .collect();
        lines.push(format!("{key}={value}"));
        Ok(std::fs::write(path, lines.join("\n") + "\n")?)
    }

    pub fn set_relays(&self, relays: &[iroh::RelayUrl]) -> anyhow::Result<()> {
        let text: String = relays.iter().map(|r| format!("{r}\n")).collect();
        Ok(std::fs::write(self.dir.join("relays.txt"), text)?)
    }

    /// Relays from `relays.txt` (one URL per line; [`DEFAULT_RELAY`] if the file
    /// doesn't exist yet) plus `BUDZ_RELAYS` (space-separated).
    pub fn relays(&self) -> Vec<iroh::RelayUrl> {
        // Until the user edits the list (creating relays.txt), use the hosted relay.
        let file = std::fs::read_to_string(self.dir.join("relays.txt"))
            .unwrap_or_else(|_| format!("{DEFAULT_RELAY}\n"));
        let env = std::env::var("BUDZ_RELAYS").unwrap_or_default();
        file.split_whitespace()
            .chain(env.split_whitespace())
            .filter_map(|s| s.parse().ok())
            .collect()
    }
}
