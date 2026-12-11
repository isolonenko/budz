//! Identity backup: everything needed to be "you" again on a new device.
//!
//! The text (`gbzbackup1…`) holds the identity secret, display name and hue,
//! and for each space its topic, relays, space keys and a few peers to dial.
//! Message history isn't included: it re-syncs from friends after a restore.
//! It is as sensitive as the identity itself; keep it in a password manager.

use std::path::Path;

use anyhow::{Context, bail, ensure};
use iroh::RelayUrl;
use iroh_gossip::TopicId;
use serde::{Deserialize, Serialize};

use crate::{Identity, Profile, crypto, crypto::SpaceKey, store::Store};

const PREFIX: &str = "gbzbackup1";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpaceBackup {
    pub topic: [u8; 32],
    pub relays: Vec<String>,
    pub keys: Vec<(u32, [u8; 32])>,
    pub peers: Vec<[u8; 32]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Backup {
    pub secret: [u8; 32],
    pub name: String,
    pub hue: u16,
    pub spaces: Vec<SpaceBackup>,
}

impl Backup {
    /// `gbzbackup1` + base32(postcard || blake3 checksum[..4]).
    pub fn to_text(&self) -> String {
        let mut bytes =
            postcard::to_stdvec(self).expect("postcard encoding into a Vec is infallible");
        let check = blake3::hash(&bytes);
        bytes.extend_from_slice(&check.as_bytes()[..4]);
        let mut text = data_encoding::BASE32_NOPAD.encode(&bytes);
        text.make_ascii_lowercase();
        format!("{PREFIX}{text}")
    }

    pub fn from_text(text: &str) -> anyhow::Result<Self> {
        let compact: String = text.split_whitespace().collect();
        let body = compact
            .strip_prefix(PREFIX)
            .context("not a GameBudz backup (it should start with gbzbackup1)")?;
        let bytes = data_encoding::BASE32_NOPAD
            .decode(body.to_ascii_uppercase().as_bytes())
            .context("the backup text is damaged")?;
        ensure!(bytes.len() > 4, "the backup text is too short");
        let (data, check) = bytes.split_at(bytes.len() - 4);
        if &blake3::hash(data).as_bytes()[..4] != check {
            bail!("the backup text is incomplete or mistyped");
        }
        Ok(postcard::from_bytes(data)?)
    }

    pub fn identity(&self) -> Identity {
        Identity::from_secret(self.secret)
    }
}

/// Writes a backup into an empty profile: identity, name, hue, spaces and keys.
/// Refuses to overwrite an existing database.
pub fn restore(profile: &Profile, backup: &Backup) -> anyhow::Result<()> {
    let db = profile.dir.join(crate::node::DB_FILE);
    ensure!(
        !db.exists(),
        "this device already has GameBudz data; restore needs a fresh profile"
    );
    let identity = backup.identity();
    profile.store_identity(&identity)?;
    profile.set_name(&backup.name)?;
    profile.set_pref("hue", &(backup.hue % 360).to_string())?;
    let store = Store::open(&db)?;
    let local = crypto::local_key(&identity);
    for s in &backup.spaces {
        let topic = TopicId::from_bytes(s.topic);
        let relays: Vec<RelayUrl> = s.relays.iter().filter_map(|r| r.parse().ok()).collect();
        store.add_space(topic, &relays)?;
        for (epoch, key) in &s.keys {
            store.put_space_key(topic, *epoch, &crypto::seal_local(&local, &SpaceKey(*key)))?;
        }
        for peer in &s.peers {
            if let Ok(peer) = iroh::PublicKey::from_bytes(peer) {
                store.touch_peer(topic, peer)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn exists(dir: &Path) -> bool {
    dir.join(crate::node::DB_FILE).exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Backup {
        Backup {
            secret: [3; 32],
            name: "Tusker".into(),
            hue: 35,
            spaces: vec![SpaceBackup {
                topic: [1; 32],
                relays: vec!["https://relay.example.com".into()],
                keys: vec![(0, [9; 32]), (1, [8; 32])],
                peers: vec![*iroh::SecretKey::generate().public().as_bytes()],
            }],
        }
    }

    #[test]
    fn text_roundtrip_and_checksum() {
        let b = sample();
        let text = b.to_text();
        assert_eq!(Backup::from_text(&text).unwrap(), b);
        // Line breaks from copy/paste are fine.
        let wrapped: String = text
            .chars()
            .enumerate()
            .flat_map(|(i, c)| (i % 60 == 59).then_some('\n').into_iter().chain([c]))
            .collect();
        assert_eq!(Backup::from_text(&wrapped).unwrap(), b);
        // A typo is caught.
        let mut bad = text.clone().into_bytes();
        let i = bad.len() - 10;
        bad[i] = if bad[i] == b'a' { b'b' } else { b'a' };
        assert!(Backup::from_text(std::str::from_utf8(&bad).unwrap()).is_err());
        assert!(Backup::from_text("gbz1nope").is_err());
    }

    #[test]
    fn restore_writes_a_usable_profile() {
        let dir = std::env::temp_dir().join(format!("budz-restore-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let profile = Profile { dir: dir.clone() };
        let b = sample();
        restore(&profile, &b).unwrap();
        assert_eq!(profile.name().as_deref(), Some("Tusker"));
        assert_eq!(profile.identity().unwrap().public(), b.identity().public());
        let store = Store::open(&dir.join(crate::node::DB_FILE)).unwrap();
        assert_eq!(store.spaces().unwrap().len(), 1);
        assert_eq!(
            store
                .space_keys(TopicId::from_bytes([1; 32]))
                .unwrap()
                .len(),
            2
        );
        assert!(
            restore(&profile, &b).is_err(),
            "won't overwrite existing data"
        );
        std::fs::remove_dir_all(dir).ok();
    }
}
