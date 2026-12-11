//! Local persistence: spaces, signed events, names, known peers. SQLite.

use std::{path::Path, sync::Mutex};

use anyhow::Context;
use budz_proto::{EventBody, RoomKind};
use iroh::{EndpointId, PublicKey, RelayUrl};
use iroh_gossip::TopicId;
use rusqlite::{Connection, OptionalExtension, params};
use ulid::Ulid;

use crate::model::{ChatMessage, Member, Room, SpaceInfo};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS spaces (
    topic   BLOB PRIMARY KEY,
    name    TEXT NOT NULL,
    relays  TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS events (
    topic   BLOB NOT NULL,
    id      BLOB NOT NULL,
    author  BLOB NOT NULL,
    kind    TEXT NOT NULL,
    room    TEXT,
    text    TEXT,
    signed  BLOB NOT NULL,
    PRIMARY KEY (topic, id)
);
CREATE INDEX IF NOT EXISTS events_room ON events (topic, room, id);
CREATE TABLE IF NOT EXISTS rooms (
    topic   BLOB NOT NULL,
    room    TEXT NOT NULL,
    name    TEXT NOT NULL,
    kind    TEXT NOT NULL,
    PRIMARY KEY (topic, room)
);
CREATE TABLE IF NOT EXISTS names (
    topic   BLOB NOT NULL,
    author  BLOB NOT NULL,
    name    TEXT NOT NULL,
    hue     INTEGER,
    PRIMARY KEY (topic, author)
);
CREATE TABLE IF NOT EXISTS peers (
    topic     BLOB NOT NULL,
    peer      BLOB NOT NULL,
    last_seen INTEGER NOT NULL,
    PRIMARY KEY (topic, peer)
);
";

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    pub fn in_memory() -> anyhow::Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> anyhow::Result<Self> {
        conn.execute_batch(SCHEMA)?;
        // Databases created before avatar hues existed lack the column.
        let _ = conn.execute("ALTER TABLE names ADD COLUMN hue INTEGER", []);
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("store mutex poisoned")
    }

    pub fn add_space(&self, topic: TopicId, relays: &[RelayUrl]) -> anyhow::Result<()> {
        let relays = relays
            .iter()
            .map(|r| r.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        self.conn().execute(
            "INSERT INTO spaces (topic, name, relays) VALUES (?1, '', ?2)
             ON CONFLICT (topic) DO UPDATE SET relays = ?2",
            params![topic.as_bytes(), relays],
        )?;
        Ok(())
    }

    pub fn spaces(&self) -> anyhow::Result<Vec<SpaceInfo>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT topic, name, relays FROM spaces ORDER BY rowid")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (topic, name, relays) = row?;
            out.push(SpaceInfo {
                id: topic_from(&topic)?,
                name,
                relays: relays
                    .split_whitespace()
                    .filter_map(|r| r.parse().ok())
                    .collect(),
            });
        }
        Ok(out)
    }

    /// Stores a verified event. Returns `false` if it was already known.
    pub fn insert_event(
        &self,
        topic: TopicId,
        author: EndpointId,
        id: Ulid,
        body: &EventBody,
        signed: &[u8],
    ) -> anyhow::Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let (kind, room, text) = match body {
            EventBody::Chat { room, text } => ("chat", Some(room.as_str()), Some(text.as_str())),
            EventBody::CreateRoom { room, name, .. } => {
                ("create_room", Some(room.as_str()), Some(name.as_str()))
            }
            EventBody::SpaceName { name } => ("space_name", None, Some(name.as_str())),
        };
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO events (topic, id, author, kind, room, text, signed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                topic.as_bytes(),
                id.to_bytes(),
                author.as_bytes(),
                kind,
                room,
                text,
                signed
            ],
        )? == 1;
        if inserted {
            match body {
                // First creation wins; later duplicates of the same room id are ignored.
                EventBody::CreateRoom { room, name, kind } => {
                    tx.execute(
                        "INSERT OR IGNORE INTO rooms (topic, room, name, kind) VALUES (?1, ?2, ?3, ?4)",
                        params![topic.as_bytes(), room, name, kind_str(*kind)],
                    )?;
                }
                // Latest rename wins (by ULID order).
                EventBody::SpaceName { name } => {
                    let newest: Option<Vec<u8>> = tx
                        .query_row(
                            "SELECT id FROM events WHERE topic = ?1 AND kind = 'space_name'
                             ORDER BY id DESC LIMIT 1",
                            params![topic.as_bytes()],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if newest.as_deref() == Some(&id.to_bytes()[..]) {
                        tx.execute(
                            "UPDATE spaces SET name = ?2 WHERE topic = ?1",
                            params![topic.as_bytes(), name],
                        )?;
                    }
                }
                EventBody::Chat { .. } => {}
            }
        }
        tx.commit()?;
        Ok(inserted)
    }

    pub fn event_ids(&self, topic: TopicId) -> anyhow::Result<Vec<Ulid>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id FROM events WHERE topic = ?1")?;
        let rows = stmt.query_map(params![topic.as_bytes()], |r| r.get::<_, Vec<u8>>(0))?;
        rows.map(|r| ulid_from(&r?)).collect()
    }

    /// Signed events of `topic` whose id is not in `have`.
    pub fn events_missing(&self, topic: TopicId, have: &[Ulid]) -> anyhow::Result<Vec<Vec<u8>>> {
        let have: std::collections::HashSet<[u8; 16]> = have.iter().map(Ulid::to_bytes).collect();
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT id, signed FROM events WHERE topic = ?1 ORDER BY id")?;
        let rows = stmt.query_map(params![topic.as_bytes()], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, signed) = row?;
            if !id
                .as_slice()
                .try_into()
                .is_ok_and(|id: [u8; 16]| have.contains(&id))
            {
                out.push(signed);
            }
        }
        Ok(out)
    }

    pub fn rooms(&self, topic: TopicId) -> anyhow::Result<Vec<Room>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT room, name, kind FROM rooms WHERE topic = ?1 ORDER BY kind DESC, name",
        )?;
        let rows = stmt.query_map(params![topic.as_bytes()], |r| {
            Ok(Room {
                id: r.get(0)?,
                name: r.get(1)?,
                kind: kind_from(&r.get::<_, String>(2)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The newest `limit` messages of a room, oldest first.
    pub fn history(
        &self,
        topic: TopicId,
        room: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<ChatMessage>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT e.id, e.author, e.text, n.name, n.hue FROM events e
             LEFT JOIN names n ON n.topic = e.topic AND n.author = e.author
             WHERE e.topic = ?1 AND e.room = ?2 AND e.kind = 'chat'
             ORDER BY e.id DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![topic.as_bytes(), room, limit as i64], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<i64>>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, author, text, author_name, hue) = row?;
            out.push(ChatMessage {
                id: ulid_from(&id)?,
                room: room.to_owned(),
                author: key_from(&author)?,
                author_name,
                author_hue: hue.map(|h| h as u16),
                text,
            });
        }
        out.reverse();
        Ok(out)
    }

    /// Records a display name and avatar hue. Returns `true` if either changed.
    pub fn set_name(
        &self,
        topic: TopicId,
        author: EndpointId,
        name: &str,
        hue: Option<u16>,
    ) -> anyhow::Result<bool> {
        let changed = self.conn().execute(
            "INSERT INTO names (topic, author, name, hue) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (topic, author) DO UPDATE SET name = ?3, hue = ?4
             WHERE name != ?3 OR hue IS NOT ?4",
            params![topic.as_bytes(), author.as_bytes(), name, hue],
        )?;
        Ok(changed == 1)
    }

    pub fn member(&self, topic: TopicId, author: EndpointId) -> anyhow::Result<Option<Member>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT name, hue FROM names WHERE topic = ?1 AND author = ?2",
                params![topic.as_bytes(), author.as_bytes()],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?)),
            )
            .optional()?
            .map(|(name, hue)| Member {
                id: author,
                name,
                hue: hue.map(|h| h as u16),
            }))
    }

    /// Everyone who has announced a name in the space, by name.
    pub fn members(&self, topic: TopicId) -> anyhow::Result<Vec<Member>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT author, name, hue FROM names WHERE topic = ?1 ORDER BY name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map(params![topic.as_bytes()], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<i64>>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (author, name, hue) = row?;
            out.push(Member {
                id: key_from(&author)?,
                name,
                hue: hue.map(|h| h as u16),
            });
        }
        Ok(out)
    }

    pub fn touch_peer(&self, topic: TopicId, peer: EndpointId) -> anyhow::Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs() as i64;
        self.conn().execute(
            "INSERT INTO peers (topic, peer, last_seen) VALUES (?1, ?2, ?3)
             ON CONFLICT (topic, peer) DO UPDATE SET last_seen = ?3",
            params![topic.as_bytes(), peer.as_bytes(), now],
        )?;
        Ok(())
    }

    /// Most recently seen peers of a space, for re-joining after a restart.
    pub fn recent_peers(&self, topic: TopicId, limit: usize) -> anyhow::Result<Vec<EndpointId>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT peer FROM peers WHERE topic = ?1 ORDER BY last_seen DESC LIMIT ?2")?;
        let rows = stmt.query_map(params![topic.as_bytes(), limit as i64], |r| {
            r.get::<_, Vec<u8>>(0)
        })?;
        rows.map(|r| key_from(&r?)).collect()
    }
}

fn kind_str(kind: RoomKind) -> &'static str {
    match kind {
        RoomKind::Text => "text",
        RoomKind::Voice => "voice",
    }
}

fn kind_from(s: &str) -> RoomKind {
    if s == "voice" {
        RoomKind::Voice
    } else {
        RoomKind::Text
    }
}

fn topic_from(bytes: &[u8]) -> anyhow::Result<TopicId> {
    let arr: [u8; 32] = bytes.try_into().context("topic must be 32 bytes")?;
    Ok(TopicId::from_bytes(arr))
}

fn ulid_from(bytes: &[u8]) -> anyhow::Result<Ulid> {
    let arr: [u8; 16] = bytes.try_into().context("ulid must be 16 bytes")?;
    Ok(Ulid::from_bytes(arr))
}

fn key_from(bytes: &[u8]) -> anyhow::Result<EndpointId> {
    let arr: [u8; 32] = bytes.try_into().context("key must be 32 bytes")?;
    Ok(PublicKey::from_bytes(&arr)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(room: &str, text: &str) -> EventBody {
        EventBody::Chat {
            room: room.into(),
            text: text.into(),
        }
    }

    #[test]
    fn dedupes_and_orders_history() {
        let store = Store::in_memory().unwrap();
        let topic = TopicId::from_bytes([1; 32]);
        let me = iroh::SecretKey::generate().public();
        store.add_space(topic, &[]).unwrap();

        let a = Ulid::generate();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = Ulid::generate();
        assert!(
            store
                .insert_event(topic, me, b, &chat("general", "second"), b"b")
                .unwrap()
        );
        assert!(
            store
                .insert_event(topic, me, a, &chat("general", "first"), b"a")
                .unwrap()
        );
        assert!(
            !store
                .insert_event(topic, me, a, &chat("general", "first"), b"a")
                .unwrap()
        );

        let texts: Vec<_> = store
            .history(topic, "general", 10)
            .unwrap()
            .into_iter()
            .map(|m| m.text)
            .collect();
        assert_eq!(texts, ["first", "second"]);
        assert_eq!(
            store.events_missing(topic, &[a]).unwrap(),
            vec![b"b".to_vec()]
        );
    }

    #[test]
    fn latest_space_name_wins_regardless_of_arrival_order() {
        let store = Store::in_memory().unwrap();
        let topic = TopicId::from_bytes([2; 32]);
        let me = iroh::SecretKey::generate().public();
        store.add_space(topic, &[]).unwrap();

        let old = Ulid::generate();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let new = Ulid::generate();
        let name = |n: &str| EventBody::SpaceName { name: n.into() };
        store
            .insert_event(topic, me, new, &name("new"), b"n")
            .unwrap();
        store
            .insert_event(topic, me, old, &name("old"), b"o")
            .unwrap();
        assert_eq!(store.spaces().unwrap()[0].name, "new");
    }
}
