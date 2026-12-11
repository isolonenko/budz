//! Who belongs to a space, derived by replaying signed membership events in ULID order.
//!
//! Every peer runs the same fold over the same events, so they agree without a server.

use std::collections::{BTreeMap, HashMap};

use budz_proto::{EventBody, Role, join_proof_message};
use iroh::{EndpointId, PublicKey, Signature};
use ulid::Ulid;

use crate::crypto::derive_topic;

#[derive(Debug, Clone)]
pub struct MemberState {
    pub role: Role,
    pub kem_pk: Vec<u8>,
    pub joined: Ulid,
    pub removed: Option<Ulid>,
}

impl MemberState {
    pub fn active_at(&self, id: Ulid) -> bool {
        self.joined <= id && self.removed.is_none_or(|r| id < r)
    }

    pub fn active(&self) -> bool {
        self.removed.is_none()
    }
}

#[derive(Debug, Clone)]
pub struct InviteState {
    pub role: Role,
    pub expires_ms: u64,
    pub uses_left: u16,
    pub epoch: u32,
    pub keys: Vec<u8>,
    pub revoked: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Membership {
    pub owner: Option<EndpointId>,
    pub members: HashMap<EndpointId, MemberState>,
    pub invites: HashMap<[u8; 32], InviteState>,
    pub epoch: Option<u32>,
    /// Wrapped space keys per epoch, per member.
    pub wrapped: HashMap<u32, HashMap<EndpointId, Vec<u8>>>,
    /// When each epoch began (id of its `Epoch` event).
    pub epoch_started: BTreeMap<u32, Ulid>,
}

/// Content sealed with the previous epoch is still accepted this long after a
/// rotation, so messages racing the rotation aren't lost.
pub const ROTATION_GRACE_MS: u64 = 60_000;

impl Membership {
    /// Replays events (any order; sorted here by id).
    pub fn fold(topic: &[u8; 32], mut events: Vec<(Ulid, EndpointId, EventBody)>) -> Self {
        events.sort_by_key(|(id, ..)| *id);
        let mut m = Self::default();
        for (id, author, body) in &events {
            if let Err(reason) = m.apply(topic, *author, *id, body) {
                tracing::debug!("ignoring membership event {id}: {reason}");
            }
        }
        m
    }

    pub fn is_admin(&self, who: &EndpointId) -> bool {
        self.members
            .get(who)
            .is_some_and(|m| m.active() && m.role >= Role::Admin)
    }

    pub fn is_active(&self, who: &EndpointId) -> bool {
        self.members.get(who).is_some_and(MemberState::active)
    }

    pub fn active_at(&self, who: &EndpointId, id: Ulid) -> bool {
        self.members.get(who).is_some_and(|m| m.active_at(id))
    }

    pub fn is_owner(&self, who: &EndpointId) -> bool {
        self.owner.as_ref() == Some(who)
    }

    /// Someone who was a member and has been removed.
    pub fn is_removed(&self, who: &EndpointId) -> bool {
        self.members.get(who).is_some_and(|m| m.removed.is_some())
    }

    /// The epoch in effect at `id`.
    pub fn epoch_at(&self, id: Ulid) -> Option<u32> {
        self.epoch_started
            .iter()
            .rev()
            .find(|(_, start)| **start <= id)
            .map(|(e, _)| *e)
    }

    /// Whether content sealed with `epoch` by `author` at `id` is acceptable:
    /// the author was a member then, and `epoch` was in effect (or had just
    /// been rotated out).
    pub fn content_valid(&self, author: &EndpointId, id: Ulid, epoch: u32) -> bool {
        if !self.active_at(author, id) {
            return false;
        }
        match self.epoch_at(id) {
            Some(e) if e == epoch => true,
            Some(e) if e == epoch + 1 => self
                .epoch_started
                .get(&e)
                .is_some_and(|start| id.timestamp_ms() <= start.timestamp_ms() + ROTATION_GRACE_MS),
            _ => false,
        }
    }

    pub fn active_members(&self) -> impl Iterator<Item = (&EndpointId, &MemberState)> {
        self.members.iter().filter(|(_, m)| m.active())
    }

    /// Checks `body` against the current state and applies it.
    pub fn apply(
        &mut self,
        topic: &[u8; 32],
        author: EndpointId,
        id: Ulid,
        body: &EventBody,
    ) -> Result<(), &'static str> {
        match body {
            EventBody::Genesis { salt, kem_pk } => {
                if self.owner.is_some() {
                    return Err("space already has a genesis");
                }
                if derive_topic(author.as_bytes(), salt) != *topic {
                    return Err("genesis does not match the topic");
                }
                self.owner = Some(author);
                self.members.insert(
                    author,
                    MemberState {
                        role: Role::Owner,
                        kem_pk: kem_pk.clone(),
                        joined: id,
                        removed: None,
                    },
                );
            }
            EventBody::Invite {
                invite,
                role,
                expires_ms,
                uses,
                epoch,
                keys,
            } => {
                if !self.is_admin(&author) {
                    return Err("only admins can invite");
                }
                if *role == Role::Owner {
                    return Err("cannot invite an owner");
                }
                if Some(*epoch) != self.epoch {
                    return Err("invite for a stale epoch");
                }
                self.invites.entry(*invite).or_insert(InviteState {
                    role: *role,
                    expires_ms: *expires_ms,
                    uses_left: *uses,
                    epoch: *epoch,
                    keys: keys.clone(),
                    revoked: false,
                });
            }
            EventBody::RevokeInvite { invite } => {
                if !self.is_admin(&author) {
                    return Err("only admins can revoke invites");
                }
                if let Some(inv) = self.invites.get_mut(invite) {
                    inv.revoked = true;
                }
            }
            EventBody::Join {
                invite,
                proof,
                kem_pk,
            } => {
                if self.is_active(&author) {
                    return Err("already a member");
                }
                let epoch = self.epoch;
                let inv = self.invites.get_mut(invite).ok_or("unknown invite")?;
                if inv.revoked || inv.uses_left == 0 {
                    return Err("invite used up or revoked");
                }
                if id.timestamp_ms() > inv.expires_ms {
                    return Err("invite expired");
                }
                if Some(inv.epoch) != epoch {
                    return Err("invite predates a key rotation");
                }
                let invite_pk = PublicKey::from_bytes(invite).map_err(|_| "bad invite key")?;
                let sig: [u8; 64] = proof
                    .as_slice()
                    .try_into()
                    .map_err(|_| "bad proof length")?;
                invite_pk
                    .verify(
                        &join_proof_message(topic, author.as_bytes()),
                        &Signature::from_bytes(&sig),
                    )
                    .map_err(|_| "bad invite proof")?;
                inv.uses_left -= 1;
                let role = inv.role;
                self.members.insert(
                    author,
                    MemberState {
                        role,
                        kem_pk: kem_pk.clone(),
                        joined: id,
                        removed: None,
                    },
                );
            }
            EventBody::Remove { member } => {
                let target = PublicKey::from_bytes(member).map_err(|_| "bad member key")?;
                // Membership changes are single-writer: only the owner removes others.
                // (An admin could otherwise backdate removals to before their own.)
                if target != author && !self.is_owner(&author) {
                    return Err("only the owner can remove others");
                }
                if Some(target) == self.owner {
                    return Err("the owner cannot be removed");
                }
                let m = self.members.get_mut(&target).ok_or("not a member")?;
                if !m.active() {
                    return Err("already removed");
                }
                m.removed = Some(id);
            }
            EventBody::Epoch { epoch, keys } => {
                if !self.is_owner(&author) {
                    return Err("only the owner can rotate keys");
                }
                let expected = self.epoch.map_or(0, |e| e + 1);
                if *epoch != expected {
                    return Err("epoch out of sequence");
                }
                self.epoch = Some(*epoch);
                let mut per_member = HashMap::new();
                for (who, wrapped) in keys {
                    if let Ok(pk) = PublicKey::from_bytes(who) {
                        per_member.insert(pk, wrapped.clone());
                    }
                }
                self.wrapped.insert(*epoch, per_member);
                self.epoch_started.insert(*epoch, id);
            }
            EventBody::Content(_) => return Err("not a membership event"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Identity;

    fn ulid_after(prev: Ulid) -> Ulid {
        Ulid::from_parts(prev.timestamp_ms() + 1, 0)
    }

    #[test]
    fn genesis_invite_join_remove() {
        let owner = Identity::generate();
        let salt = [5; 16];
        let topic = derive_topic(owner.public().as_bytes(), &salt);
        let invite_key = iroh::SecretKey::generate();
        let newcomer = Identity::generate();

        let t0 = Ulid::from_parts(1_000, 0);
        let t1 = ulid_after(t0);
        let t2 = ulid_after(t1);
        let t3 = ulid_after(t2);
        let t4 = ulid_after(t3);
        let proof = invite_key.sign(&join_proof_message(&topic, newcomer.public().as_bytes()));
        let events = vec![
            (
                t0,
                owner.public(),
                EventBody::Genesis {
                    salt,
                    kem_pk: vec![1],
                },
            ),
            (
                t1,
                owner.public(),
                EventBody::Epoch {
                    epoch: 0,
                    keys: vec![],
                },
            ),
            (
                t2,
                owner.public(),
                EventBody::Invite {
                    invite: *invite_key.public().as_bytes(),
                    role: Role::Member,
                    expires_ms: u64::MAX,
                    uses: 1,
                    epoch: 0,
                    keys: vec![],
                },
            ),
            (
                t3,
                newcomer.public(),
                EventBody::Join {
                    invite: *invite_key.public().as_bytes(),
                    proof: proof.to_bytes().to_vec(),
                    kem_pk: vec![2],
                },
            ),
        ];
        let m = Membership::fold(&topic, events.clone());
        assert!(m.is_active(&newcomer.public()));
        assert_eq!(m.invites.values().next().unwrap().uses_left, 0);

        // A second join with the same single-use invite is rejected.
        let other = Identity::generate();
        let proof2 = invite_key.sign(&join_proof_message(&topic, other.public().as_bytes()));
        let mut more = events.clone();
        more.push((
            t4,
            other.public(),
            EventBody::Join {
                invite: *invite_key.public().as_bytes(),
                proof: proof2.to_bytes().to_vec(),
                kem_pk: vec![3],
            },
        ));
        assert!(!Membership::fold(&topic, more).is_active(&other.public()));

        // A non-admin can't remove the owner or others.
        let mut kick = events.clone();
        kick.push((
            t4,
            newcomer.public(),
            EventBody::Remove {
                member: *owner.public().as_bytes(),
            },
        ));
        assert!(Membership::fold(&topic, kick).is_active(&owner.public()));

        // The owner can remove the newcomer; their earlier messages stay attributable.
        let mut kick = events;
        kick.push((
            t4,
            owner.public(),
            EventBody::Remove {
                member: *newcomer.public().as_bytes(),
            },
        ));
        let m = Membership::fold(&topic, kick);
        assert!(!m.is_active(&newcomer.public()));
        assert!(m.active_at(&newcomer.public(), t3));
    }

    #[test]
    fn forged_genesis_is_rejected() {
        let owner = Identity::generate();
        let attacker = Identity::generate();
        let salt = [1; 16];
        let topic = derive_topic(owner.public().as_bytes(), &salt);
        let m = Membership::fold(
            &topic,
            vec![(
                Ulid::from_parts(1, 0),
                attacker.public(),
                EventBody::Genesis {
                    salt,
                    kem_pk: vec![],
                },
            )],
        );
        assert!(m.owner.is_none());
    }
}
