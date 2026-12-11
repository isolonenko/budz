use std::{fmt, str::FromStr};

use iroh::{EndpointAddr, RelayUrl};
use iroh_gossip::TopicId;
use serde::{Deserialize, Serialize};

const PREFIX: &str = "gbz1";

/// Everything a newcomer needs to reach a space.
///
/// The topic, a few members to dial, the relays to use, and the invite secret
/// that proves the holder may join (see docs/SECURITY.md).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpaceTicket {
    pub topic: TopicId,
    pub peers: Vec<EndpointAddr>,
    pub relays: Vec<RelayUrl>,
    pub invite: Option<[u8; 32]>,
}

impl fmt::Display for SpaceTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bytes = postcard::to_stdvec(self).map_err(|_| fmt::Error)?;
        let mut text = data_encoding::BASE32_NOPAD.encode(&bytes);
        text.make_ascii_lowercase();
        write!(f, "{PREFIX}{text}")
    }
}

impl FromStr for SpaceTicket {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> anyhow::Result<Self> {
        let body = s
            .trim()
            .strip_prefix(PREFIX)
            .ok_or_else(|| anyhow::anyhow!("not a budz ticket (expected prefix {PREFIX})"))?;
        let bytes = data_encoding::BASE32_NOPAD.decode(body.to_ascii_uppercase().as_bytes())?;
        Ok(postcard::from_bytes(&bytes)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let t = SpaceTicket {
            topic: TopicId::from_bytes([7; 32]),
            peers: vec![EndpointAddr::new(iroh::SecretKey::generate().public())],
            relays: vec!["https://relay.example.com".parse().unwrap()],
            invite: Some([4; 32]),
        };
        let parsed: SpaceTicket = t.to_string().parse().unwrap();
        assert_eq!(parsed.topic, t.topic);
        assert_eq!(parsed.peers, t.peers);
        assert_eq!(parsed.relays, t.relays);
        assert_eq!(parsed.invite, t.invite);
    }
}
