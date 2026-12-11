use std::path::Path;

use anyhow::Context;
use iroh::{PublicKey, SecretKey, Signature};

/// The user's long-lived keypair. Its public key is the user's id.
///
/// M0 stores the secret key as a plain file; M1.5 moves it to the OS keychain.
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

    pub fn identity(&self) -> anyhow::Result<Identity> {
        Identity::load_or_create(&self.dir.join("identity.key"))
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

    /// Relays from `relays.txt` (one URL per line) and `BUDZ_RELAYS` (space-separated).
    pub fn relays(&self) -> Vec<iroh::RelayUrl> {
        let file = std::fs::read_to_string(self.dir.join("relays.txt")).unwrap_or_default();
        let env = std::env::var("BUDZ_RELAYS").unwrap_or_default();
        file.split_whitespace()
            .chain(env.split_whitespace())
            .filter_map(|s| s.parse().ok())
            .collect()
    }
}
