# Security model

No server decides who is allowed in. Every peer replays the same signed membership events and enforces the result locally. Relays and anyone else in the path see only ciphertext.

Status: implemented in M1.5 unless marked *planned*. Reviewed against automated findings on 2026-12-11 (backdated content and membership events, cross-space gossip).

## Identity

- Each device generates an ed25519 keypair; the public key is the user id (iroh `EndpointId`).
- Release builds keep the secret in the OS keychain (macOS Keychain, Windows Credential Manager, Secret Service) and migrate an older `identity.key` file into it. Debug builds use the file, because macOS re-prompts for keychain access after every rebuild of an unsigned binary. `BUDZ_KEYCHAIN=1|0` overrides.
- Everything else secret is derived from it with HKDF-SHA256: the member's X-Wing keypair and the local key that encrypts space keys at rest.
- **Backup** (Settings › Backup): a `gbzbackup1…` text code with a checksum holding the identity secret, name, avatar hue, and per space the topic, relays, every space key and up to 8 peers to dial. It's as sensitive as the identity and is meant for a password manager; the copy on the clipboard is wiped after 90 s if unchanged. Restore is offered only on a fresh profile (first run). Message history isn't included; it re-syncs from friends.
- A restored space has keys but no membership history until it syncs, so until then the connection gate also admits the peers saved in the backup for that space.
- *Planned:* multi-device linking.

## Spaces and membership

A space's topic is `blake3_derive("budz space topic v1", owner_pubkey || salt)`. The owner's `Genesis { salt }` event proves ownership; nobody else can produce a matching genesis.

Membership events, folded in ULID order (`crates/core/src/membership.rs`):

| Event | Who may author it | Effect |
|---|---|---|
| `Genesis` | owner (must match topic) | owner becomes a member |
| `Invite` | admin | publishes an invite public key, role, expiry, uses, epoch, sealed key bundle |
| `RevokeInvite` | admin | invite stops working |
| `Join` | newcomer | valid if the invite exists, isn't revoked/expired/used up, belongs to the current epoch, and the proof verifies |
| `Remove` | owner, or the member themselves | member leaves; the owner can't be removed |
| `Epoch` | owner | next space key, wrapped to each active member |

Enforcement on every peer:
- **Connections:** gossip and sync connections from keys that aren't active members of any of our spaces are closed (`Gated` handler). Only the join protocol is open to non-members.
- **Sync:** served only to active members of the requested space.
- **Removed authors:** nothing new is accepted from someone who has been removed, whatever timestamp they put on it.
- **Content:** stored and shown only if its author was an active member at the event's time *and* it is sealed with the epoch in effect then (60 s grace after a rotation). Checked before anything is stored or cached.
- **Voice:** a voice connection is accepted only from an active member who has announced that same room in their encrypted presence (no invisible listeners). Voice connections are closed when the peer leaves the room, goes silent past the presence timeout, or stops being a member.
- **Single writer for removals and rotations:** ULIDs are author-chosen, so if admins could remove or rotate, a removed admin could backdate those events to before their own removal. Only the owner can, so there is no conflicting writer. Admin invites stay safe because every removal rotates the key and a join must match the current epoch.

## Invites

1. An admin generates an invite keypair and publishes `Invite { invite_pubkey, expires: 7 days, uses: 10, epoch, keys }`. `keys` is every space key so far, sealed under a key derived from the invite secret.
2. The ticket (`gbz1…`) carries the topic, entry peers, relays and the invite **secret**.
3. The newcomer signs `("budz-join-v1", topic, newcomer_pubkey)` with the invite secret and sends a signed `Join` to any member over `budz/join/1`.
4. The member dry-runs the join against current membership, checks expiry against its own clock, stores and broadcasts it, and replies with the space's events. Everyone else validates the same `Join` independently.
5. The newcomer opens the key bundle with the invite secret, so they can read history from before they joined.

"New ticket" revokes our outstanding invites and issues a fresh one. A key rotation invalidates all invites made for the previous epoch. Only admins can invite.

## Encryption

| Layer | Mechanism | Who can read it |
|---|---|---|
| Transport | QUIC/TLS 1.3, key exchange **X25519MLKEM768 only** (hybrid post-quantum); classical-only peers are refused | the two endpoints |
| Content and presence | XChaCha20-Poly1305 under the epoch's 256-bit space key; AAD binds topic, author and event id | members holding that epoch |
| Space key distribution | **X-Wing** hybrid KEM (ML-KEM-768 + X25519) per member, AAD binds topic, member and epoch | that member |
| Space keys at rest | XChaCha20-Poly1305 under a key derived from the identity | the device holding the identity |

Post-quantum notes:
- Everything an attacker could record today (transport, sealed content, wrapped keys) is protected by ML-KEM in hybrid with X25519, so it stays confidential even if X25519 is broken later. Symmetric 256-bit keys keep 128-bit security against Grover.
- Signatures (identity, membership, invite proofs) are still ed25519. A quantum attacker would need to forge them *live*; recorded signatures give no advantage. *Planned:* hybrid ed25519 + ML-DSA signatures for membership events.
- Tests: `crypto::tests::*` (wrap, AAD binding, recipient-only unwrap), `node::tests::classical_only_peers_are_refused` (a classical-only peer can't handshake; the control with a hybrid-capable peer succeeds).

**Removal and rotation:** removing a member publishes `Remove` and then `Epoch(n+1)`, wrapped only to the remaining members. The removed member keeps history they already had and can't read anything new (`node::tests::invite_join_chat_and_remove`).

## What leaks

- **Relay:** IP addresses, which keys talk to which, timing and volume.
- **Anyone who obtains a space's events without keys** (e.g. a future always-on node): the member list, invite metadata, message counts, sizes and timestamps. Not names, rooms or content.
- **Members:** everything, by design.
- **The local database** caches decrypted messages, room names and display names in plaintext for members (signed events stay sealed). *Planned:* encrypt the database (SQLCipher) under the identity-derived local key.

## Known gaps

- Gossip admission is per endpoint, not per space: someone who shares *another* space with us and knows this space's topic (e.g. a former member) can join its gossip swarm and see ciphertext and metadata. They can't inject anything (every author is checked against this space's membership). A removed peer's existing gossip connections also stay open until they reconnect. *Planned:* per-topic admission or separate endpoints per space.
- If the owner's device is lost, nobody can remove members or rotate keys. *Planned:* owner transfer / recovery.

- No forward secrecy within an epoch: a stolen identity exposes the epochs it held. *Upgrade path:* MLS (`openmls`) behind a group-crypto trait.
- Invite expiry is checked against the accepting member's clock and the join's ULID timestamp, which the newcomer chooses.
- Two members accepting joins on the same invite at the same moment can briefly exceed `uses`; the fold settles it deterministically and the later join loses.

Crates: `x-wing`, `chacha20poly1305`, `hkdf` + `sha2`, `blake3`, `keyring`, iroh/rustls for TLS. Standard primitives only, composed.

## Relay rotation and the always-on member

- **Shared relay lists** travel as sealed content, so only members see which relays a space uses. Only admins' lists are applied, only the newest one counts, and only https URLs (at most 8) are accepted. A malicious admin could point a space at their own relay; relays only ever see encrypted traffic, so the worst they can do is drop it.
- **`budz-member`** is an ordinary member with its own identity key, stored as a 0600 file because servers have no keychain. It can read everything members can, so its server is as sensitive as a member's device. It stores attachment blobs still encrypted and never decrypts them. Remove it like any member.
- **`install.sh`** verifies the relay binary against SHA-256 hashes pinned in the script. The member binary comes from this project's GitHub releases over HTTPS and is not separately signed yet.

## Everyday features

- **Edits, deletes, reactions, replies** are sealed content validated on every peer: only the author edits, the author or an admin deletes, the newest action wins, and forged ones are ignored.
- **Direct messages** are private two-person spaces. The invite travels through a shared space, encrypted to the recipient's X-Wing key with the sender, recipient and space bound in as AAD. The recipient's app joins only if the inviter owns the new space and nobody else is in it.
- **Screen sharing** streams JPEG frames over a members-only QUIC connection (TLS with X25519MLKEM768), like voice. Capture starts only when you press Share.
- **Now playing** detection runs locally. A game name leaves the device only after you choose Share (or Always for that game), as an encrypted signal to members.
- **Notifications** show message text in the OS notification center; turn them off or limit to mentions in Settings.
- **Global shortcuts** register only the combinations you set; plain letters are refused so other apps keep their keys.

