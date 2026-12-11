//! Space keys, sealing, and post-quantum key wrapping.
//!
//! - Content: XChaCha20-Poly1305 with a 256-bit space key per epoch (quantum-safe
//!   at 128-bit security under Grover).
//! - Wrapping a space key to a member: X-Wing hybrid KEM (ML-KEM-768 + X25519),
//!   so ciphertext harvested today can't be opened by a future quantum computer.
//! - Member KEM keys and the local storage key are derived from the identity
//!   secret with HKDF, so the keychain holds a single secret.

use anyhow::{Context, anyhow, ensure};
use budz_proto::Sealed;
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use hkdf::Hkdf;
use sha2::Sha256;
use x_wing::{Decapsulate, Decapsulator, Encapsulate, KeyExport};

use crate::Identity;

pub const KEY_LEN: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SpaceKey(pub [u8; KEY_LEN]);

impl std::fmt::Debug for SpaceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SpaceKey(..)")
    }
}

impl SpaceKey {
    pub fn generate() -> Self {
        Self(rand::random())
    }
}

fn derive(ikm: &[u8], info: &[u8]) -> [u8; KEY_LEN] {
    let mut out = [0u8; KEY_LEN];
    Hkdf::<Sha256>::new(Some(b"budz-v1"), ikm)
        .expand(info, &mut out)
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    out
}

fn aead_seal(key: &[u8; KEY_LEN], aad: &[u8], plaintext: &[u8]) -> ([u8; 24], Vec<u8>) {
    let nonce: [u8; 24] = rand::random();
    let ct = XChaCha20Poly1305::new(&(*key).into())
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .expect("XChaCha20-Poly1305 encryption into a Vec cannot fail");
    (nonce, ct)
}

fn aead_open(
    key: &[u8; KEY_LEN],
    nonce: &[u8; 24],
    aad: &[u8],
    ct: &[u8],
) -> anyhow::Result<Vec<u8>> {
    XChaCha20Poly1305::new(&(*key).into())
        .decrypt(&XNonce::from(*nonce), Payload { msg: ct, aad })
        .map_err(|_| anyhow!("decryption failed"))
}

/// Associated data binding a sealed blob to its space, author and (for events) id.
pub fn aad(topic: &[u8; 32], author: &[u8; 32], id: Option<&[u8; 16]>) -> Vec<u8> {
    let mut v = Vec::with_capacity(80);
    v.extend_from_slice(b"budz-seal-v1");
    v.extend_from_slice(topic);
    v.extend_from_slice(author);
    if let Some(id) = id {
        v.extend_from_slice(id);
    }
    v
}

pub fn seal(key: &SpaceKey, epoch: u32, aad: &[u8], plaintext: &[u8]) -> Sealed {
    let (nonce, ct) = aead_seal(&key.0, aad, plaintext);
    Sealed { epoch, nonce, ct }
}

pub fn open(key: &SpaceKey, sealed: &Sealed, aad: &[u8]) -> anyhow::Result<Vec<u8>> {
    aead_open(&key.0, &sealed.nonce, aad, &sealed.ct)
}

/// The member's X-Wing keypair, derived from their identity.
pub struct MemberKem {
    dk: x_wing::DecapsulationKey,
}

impl MemberKem {
    pub fn from_identity(identity: &Identity) -> Self {
        let seed = derive(&identity.secret().to_bytes(), b"x-wing member kem");
        Self {
            dk: x_wing::DecapsulationKey::from(seed),
        }
    }

    pub fn public_bytes(&self) -> Vec<u8> {
        self.dk.encapsulation_key().to_bytes().to_vec()
    }

    pub fn unwrap_key(&self, wrapped: &[u8], aad: &[u8]) -> anyhow::Result<SpaceKey> {
        let key = self.unwrap_bytes(wrapped, aad)?;
        Ok(SpaceKey(
            key.try_into().map_err(|_| anyhow!("bad key length"))?,
        ))
    }

    pub fn unwrap_bytes(&self, wrapped: &[u8], aad: &[u8]) -> anyhow::Result<Vec<u8>> {
        ensure!(
            wrapped.len() > x_wing::CIPHERTEXT_SIZE + 24,
            "wrapped data too short"
        );
        let (ct, rest) = wrapped.split_at(x_wing::CIPHERTEXT_SIZE);
        let ct = x_wing::Ciphertext::try_from(ct).map_err(|_| anyhow!("bad X-Wing ciphertext"))?;
        let ss = self.dk.decapsulate(&ct);
        let (nonce, body) = rest.split_at(24);
        aead_open(&derive(&ss, b"wrap"), nonce.try_into()?, aad, body)
    }
}

/// Wraps `key` to a member's X-Wing public key: `ct(1120) || nonce(24) || aead(key)`.
pub fn wrap_key(member_kem_pk: &[u8], key: &SpaceKey, aad: &[u8]) -> anyhow::Result<Vec<u8>> {
    wrap_bytes(member_kem_pk, &key.0, aad)
}

/// Encrypts `plain` so only the holder of `member_kem_pk`'s secret can read it.
pub fn wrap_bytes(member_kem_pk: &[u8], plain: &[u8], aad: &[u8]) -> anyhow::Result<Vec<u8>> {
    let ek = x_wing::EncapsulationKey::try_from(member_kem_pk)
        .map_err(|_| anyhow!("bad X-Wing public key"))?;
    let (ct, ss) = ek.encapsulate();
    let (nonce, body) = aead_seal(&derive(&ss, b"wrap"), aad, plain);
    Ok([ct.as_slice(), &nonce, &body].concat())
}

/// AAD for a wrapped space key.
pub fn wrap_aad(topic: &[u8; 32], member: &[u8; 32], epoch: u32) -> Vec<u8> {
    [
        b"budz-wrap-v1".as_slice(),
        topic,
        member,
        &epoch.to_be_bytes(),
    ]
    .concat()
}

/// Seals all epoch keys under a key derived from an invite secret.
pub fn seal_invite_keys(
    invite_secret: &[u8; 32],
    topic: &[u8; 32],
    keys: &[(u32, SpaceKey)],
) -> Vec<u8> {
    let plain: Vec<(u32, [u8; 32])> = keys.iter().map(|(e, k)| (*e, k.0)).collect();
    let bytes = postcard::to_stdvec(&plain).expect("postcard encoding into a Vec is infallible");
    let (nonce, ct) = aead_seal(&derive(invite_secret, b"invite keys"), topic, &bytes);
    [nonce.as_slice(), &ct].concat()
}

pub fn open_invite_keys(
    invite_secret: &[u8; 32],
    topic: &[u8; 32],
    blob: &[u8],
) -> anyhow::Result<Vec<(u32, SpaceKey)>> {
    ensure!(blob.len() > 24, "invite key bundle too short");
    let (nonce, ct) = blob.split_at(24);
    let bytes = aead_open(
        &derive(invite_secret, b"invite keys"),
        nonce.try_into()?,
        topic,
        ct,
    )?;
    let plain: Vec<(u32, [u8; 32])> = postcard::from_bytes(&bytes).context("decode invite keys")?;
    Ok(plain.into_iter().map(|(e, k)| (e, SpaceKey(k))).collect())
}

/// Encrypts a file for upload: `nonce(24) || aead(bytes)`, no AAD (the key is per file).
pub fn seal_blob(key: &[u8; KEY_LEN], bytes: &[u8]) -> Vec<u8> {
    let (nonce, ct) = aead_seal(key, b"budz-blob-v1", bytes);
    [nonce.as_slice(), &ct].concat()
}

pub fn open_blob(key: &[u8; KEY_LEN], blob: &[u8]) -> anyhow::Result<Vec<u8>> {
    ensure!(blob.len() > 24, "attachment too short");
    let (nonce, ct) = blob.split_at(24);
    aead_open(key, nonce.try_into()?, b"budz-blob-v1", ct)
}

/// Key used to encrypt space keys at rest in the local database.
pub fn local_key(identity: &Identity) -> [u8; KEY_LEN] {
    derive(&identity.secret().to_bytes(), b"local storage")
}

pub fn seal_local(local: &[u8; KEY_LEN], key: &SpaceKey) -> Vec<u8> {
    let (nonce, ct) = aead_seal(local, b"budz-local-v1", &key.0);
    [nonce.as_slice(), &ct].concat()
}

pub fn open_local(local: &[u8; KEY_LEN], blob: &[u8]) -> anyhow::Result<SpaceKey> {
    ensure!(blob.len() > 24, "stored key too short");
    let (nonce, ct) = blob.split_at(24);
    let key = aead_open(local, nonce.try_into()?, b"budz-local-v1", ct)?;
    Ok(SpaceKey(
        key.try_into().map_err(|_| anyhow!("bad key length"))?,
    ))
}

/// A space's topic is bound to its owner, so nobody else can forge the genesis.
pub fn derive_topic(owner: &[u8; 32], salt: &[u8; 16]) -> [u8; 32] {
    let mut h = blake3::Hasher::new_derive_key("budz space topic v1");
    h.update(owner);
    h.update(salt);
    *h.finalize().as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_roundtrip_and_tamper() {
        let alice = Identity::generate();
        let kem = MemberKem::from_identity(&alice);
        let key = SpaceKey::generate();
        let aad = wrap_aad(&[1; 32], alice.public().as_bytes(), 0);
        let wrapped = wrap_key(&kem.public_bytes(), &key, &aad).unwrap();
        assert_eq!(kem.unwrap_key(&wrapped, &aad).unwrap(), key);

        let other = wrap_aad(&[1; 32], alice.public().as_bytes(), 1);
        assert!(
            kem.unwrap_key(&wrapped, &other).is_err(),
            "aad binds the epoch"
        );
        let bob = MemberKem::from_identity(&Identity::generate());
        assert!(
            bob.unwrap_key(&wrapped, &aad).is_err(),
            "only the recipient can unwrap"
        );
    }

    #[test]
    fn kem_is_deterministic_per_identity() {
        let id = Identity::generate();
        assert_eq!(
            MemberKem::from_identity(&id).public_bytes(),
            MemberKem::from_identity(&id).public_bytes()
        );
        assert_eq!(
            MemberKem::from_identity(&id).public_bytes().len(),
            x_wing::ENCAPSULATION_KEY_SIZE
        );
    }

    #[test]
    fn seal_binds_aad() {
        let key = SpaceKey::generate();
        let s = seal(&key, 0, b"a", b"hello");
        assert_eq!(open(&key, &s, b"a").unwrap(), b"hello");
        assert!(open(&key, &s, b"b").is_err());
    }

    #[test]
    fn invite_bundle_roundtrip() {
        let secret = [9; 32];
        let keys = vec![(0, SpaceKey::generate()), (1, SpaceKey::generate())];
        let blob = seal_invite_keys(&secret, &[2; 32], &keys);
        assert_eq!(open_invite_keys(&secret, &[2; 32], &blob).unwrap(), keys);
        assert!(open_invite_keys(&[8; 32], &[2; 32], &blob).is_err());
    }
}
