# Security model

No server decides who is allowed in. Every peer enforces the same rules locally, from data signed by the space's admins.

## Identity

- Each user is an ed25519 keypair generated on first launch; the public key is the user id.
- Users verify each other by display name + a short fingerprint (emoji derived from the key).
- Lost key = lost identity. The app offers export/backup. Multi-device linking later.
- Stored in the OS keychain (`keyring`) from M1.5. M0 uses a plain file with mode 0600.

## Membership

Space state holds signed entries:

```
owner              → creator's key (root of trust)
members/{key}      → { role: admin|member, added_by, sig }
invites/{hash}     → { role, expires, uses_left, created_by, admin_sig, wrapped_space_key }
keys/{epoch}/{key} → space key for that epoch, HPKE-wrapped to the member
```

Enforcement on every peer:
- Incoming connections from keys not in `members/` are refused (iroh exposes the remote key).
- Entries authored by non-members, and membership changes not signed by an admin, are ignored.
- Concurrent admin edits resolve last-writer-wins.

## Invites

1. Admin creates a random secret `X`, stores `hash(X)` with expiry and use limit, **signs the invite**, and wraps the current space key with a key derived from `X`.
2. Ticket = space id + relays + entry peers + `X`.
3. Newcomer connects to any online member (or the always-on node), proves knowledge of `X`, and writes their own `members/` entry carrying the admin-signed invite.
4. Peers verify the chain admin signature → invite → proof. The newcomer unwraps the space key from `X`.

Because the invite is pre-signed, the always-on node redeems invites without holding any keys.

## Encryption

| Layer | Mechanism | Plaintext visible to |
|---|---|---|
| Transport | iroh QUIC / TLS 1.3 (built in) | the two endpoints |
| Content | XChaCha20-Poly1305 with epoch space key | members holding that epoch |
| Voice via SFU | SFrame-style per-sender frame keys | call participants |
| Device | OS keychain for identity + space keys | the local user |

- **Rotation:** kicking a member creates epoch N+1, wrapped only to remaining members. The kicked member keeps old history, cannot read new content.
- **Attachments:** random per-file key, stored inside the encrypted message.

## What leaks

- **Relay:** IP addresses, which keys talk to which, timing and volume.
- **Always-on node:** member list, message counts, sizes, timestamps, room count. Not names or content.
- **Members:** everything, by design.

## Known gaps

- No forward secrecy within an epoch; a stolen device exposes the epochs it held. Upgrade path: MLS (`openmls`) behind a `GroupCrypto` trait.
- M0 has none of the above beyond transport encryption and signed messages: anyone with a ticket can join.

Crates: `chacha20poly1305`, `hpke`, `ed25519-dalek` / `x25519-dalek`, `keyring`. Only standard primitives, composed.
