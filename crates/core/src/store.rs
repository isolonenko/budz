//! Local persistence: spaces, signed events, names, known peers. SQLite.

use std::{path::Path, sync::Mutex};

use anyhow::Context;
use budz_proto::{Content, FileRef, RoomKind};
use iroh::{EndpointId, PublicKey, RelayUrl};
use iroh_gossip::TopicId;
use rusqlite::{Connection, OptionalExtension, params};
use ulid::Ulid;

use crate::model::{ChatMessage, Reaction, ReplyPreview, Room, SpaceInfo};

/// A display name someone announced in a space.
#[derive(Debug, Clone)]
pub struct NameRecord {
    pub id: EndpointId,
    pub name: String,
    pub hue: Option<u16>,
}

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
CREATE TABLE IF NOT EXISTS space_keys (
    topic   BLOB NOT NULL,
    epoch   INTEGER NOT NULL,
    sealed  BLOB NOT NULL,
    PRIMARY KEY (topic, epoch)
);
CREATE TABLE IF NOT EXISTS my_invites (
    topic   BLOB NOT NULL,
    invite  BLOB NOT NULL,
    sealed  BLOB NOT NULL,
    created INTEGER NOT NULL,
    PRIMARY KEY (topic, invite)
);
CREATE TABLE IF NOT EXISTS reactions (
    topic   BLOB NOT NULL,
    target  BLOB NOT NULL,
    author  BLOB NOT NULL,
    emoji   TEXT NOT NULL,
    id      BLOB NOT NULL,
    active  INTEGER NOT NULL,
    PRIMARY KEY (topic, target, author, emoji)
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
        // Attachment metadata (postcard FileRef) for chat rows.
        let _ = conn.execute("ALTER TABLE events ADD COLUMN extra BLOB", []);
        // Direct-message spaces remember the other person.
        let _ = conn.execute("ALTER TABLE spaces ADD COLUMN dm BLOB", []);
        // Edits and deletes point at the message they change.
        let _ = conn.execute("ALTER TABLE events ADD COLUMN target BLOB", []);
        conn.execute(
            "CREATE INDEX IF NOT EXISTS events_target ON events (topic, target)",
            [],
        )?;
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
        let mut stmt = conn.prepare("SELECT topic, name, relays, dm FROM spaces ORDER BY rowid")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<Vec<u8>>>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (topic, name, relays, dm) = row?;
            out.push(SpaceInfo {
                id: topic_from(&topic)?,
                dm: dm.map(|d| key_from(&d)).transpose()?,
                name,
                relays: relays
                    .split_whitespace()
                    .filter_map(|r| r.parse().ok())
                    .collect(),
            });
        }
        Ok(out)
    }

    pub fn set_dm(&self, topic: TopicId, peer: EndpointId) -> anyhow::Result<()> {
        self.conn().execute(
            "UPDATE spaces SET dm = ?2 WHERE topic = ?1",
            params![topic.as_bytes(), peer.as_bytes()],
        )?;
        Ok(())
    }

    /// Stores a signature-verified event. `kind` is a membership kind, `sealed` for
    /// content we can't decrypt yet, or `content` when `content` is given.
    /// Returns `false` if it was already known.
    pub fn insert_event(
        &self,
        topic: TopicId,
        author: EndpointId,
        id: Ulid,
        kind: &str,
        content: Option<&Content>,
        signed: &[u8],
    ) -> anyhow::Result<bool> {
        let inserted = self.conn().execute(
            "INSERT OR IGNORE INTO events (topic, id, author, kind, signed) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![topic.as_bytes(), id.to_bytes(), author.as_bytes(), kind, signed],
        )? == 1;
        if inserted && let Some(content) = content {
            self.set_content(topic, id, content)?;
        }
        Ok(inserted)
    }

    /// Records the decrypted content of an event and updates the room/name caches.
    pub fn set_content(&self, topic: TopicId, id: Ulid, content: &Content) -> anyhow::Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let extra = match content {
            Content::Attachment { file, .. } => Some(budz_proto::Wire::encode(file)),
            _ => None,
        };
        let target = match content {
            Content::Edit { target, .. }
            | Content::Delete { target }
            | Content::React { target, .. }
            | Content::Reply {
                reply_to: target, ..
            } => Some(target.to_bytes().to_vec()),
            _ => None,
        };
        let (kind, room, text) = match content {
            Content::Chat { room, text } => ("chat", Some(room.as_str()), Some(text.as_str())),
            Content::Attachment { room, caption, .. } => {
                ("chat", Some(room.as_str()), Some(caption.as_str()))
            }
            Content::CreateRoom { room, name, .. } => {
                ("create_room", Some(room.as_str()), Some(name.as_str()))
            }
            Content::SpaceName { name } => ("space_name", None, Some(name.as_str())),
            Content::Relays { .. } => ("relays", None, None),
            Content::Edit { text, .. } => ("edit", None, Some(text.as_str())),
            Content::Delete { .. } => ("delete", None, None),
            Content::Reply { room, text, .. } => ("chat", Some(room.as_str()), Some(text.as_str())),
            Content::React { emoji, .. } => ("react", None, Some(emoji.as_str())),
            Content::DmInvite { .. } => ("dm_invite", None, None),
        };
        tx.execute(
            "UPDATE events SET kind = ?3, room = ?4, text = ?5, extra = ?6, target = ?7
             WHERE topic = ?1 AND id = ?2",
            params![
                topic.as_bytes(),
                id.to_bytes(),
                kind,
                room,
                text,
                extra,
                target
            ],
        )?;
        match content {
            // First creation wins; later duplicates of the same room id are ignored.
            Content::CreateRoom { room, name, kind } => {
                tx.execute(
                    "INSERT OR IGNORE INTO rooms (topic, room, name, kind) VALUES (?1, ?2, ?3, ?4)",
                    params![topic.as_bytes(), room, name, kind_str(*kind)],
                )?;
            }
            // Latest rename wins (by ULID order).
            Content::SpaceName { name } => {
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
            // Each person's newest toggle per emoji wins.
            Content::React { target, emoji, on } => {
                tx.execute(
                    "INSERT INTO reactions (topic, target, author, emoji, id, active)
                     SELECT ?1, ?2, author, ?3, ?4, ?5 FROM events WHERE topic = ?1 AND id = ?4
                     ON CONFLICT (topic, target, author, emoji) DO UPDATE
                       SET id = excluded.id, active = excluded.active
                       WHERE excluded.id > reactions.id",
                    params![
                        topic.as_bytes(),
                        target.to_bytes(),
                        emoji,
                        id.to_bytes(),
                        *on
                    ],
                )?;
            }
            Content::Chat { .. }
            | Content::Attachment { .. }
            | Content::Relays { .. }
            | Content::Edit { .. }
            | Content::Delete { .. }
            | Content::Reply { .. }
            | Content::DmInvite { .. } => {}
        }
        tx.commit()?;
        Ok(())
    }

    /// Every attachment in the space, with its author.
    pub fn attachments(&self, topic: TopicId) -> anyhow::Result<Vec<(FileRef, EndpointId)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT author, extra FROM events WHERE topic = ?1 AND extra IS NOT NULL ORDER BY id",
        )?;
        let rows = stmt.query_map(params![topic.as_bytes()], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (author, extra) = row?;
            if let Ok(file) = <FileRef as budz_proto::Wire>::decode(&extra) {
                out.push((file, key_from(&author)?));
            }
        }
        Ok(out)
    }

    /// Ids and authors of events of `kind`, newest first.
    pub fn events_of_kind_desc(
        &self,
        topic: TopicId,
        kind: &str,
    ) -> anyhow::Result<Vec<(Ulid, EndpointId)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, author FROM events WHERE topic = ?1 AND kind = ?2 ORDER BY id DESC",
        )?;
        let rows = stmt.query_map(params![topic.as_bytes(), kind], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, author) = row?;
            out.push((ulid_from(&id)?, key_from(&author)?));
        }
        Ok(out)
    }

    /// Author and kind of a stored event, if we have it.
    pub fn event_meta(
        &self,
        topic: TopicId,
        id: Ulid,
    ) -> anyhow::Result<Option<(EndpointId, String)>> {
        let row: Option<(Vec<u8>, String)> = self
            .conn()
            .query_row(
                "SELECT author, kind FROM events WHERE topic = ?1 AND id = ?2",
                params![topic.as_bytes(), id.to_bytes()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        row.map(|(a, k)| Ok((key_from(&a)?, k))).transpose()
    }

    /// Messages whose current text contains `query` (case-insensitive), newest
    /// first, in one space or all. Returns (space, id, room, author).
    pub fn search(
        &self,
        topic: Option<TopicId>,
        query: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<(TopicId, Ulid, String, EndpointId)>> {
        let escaped = query
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("%{escaped}%");
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT e.topic, e.id, e.room, e.author FROM events e
             WHERE e.kind = 'chat' AND (?1 IS NULL OR e.topic = ?1)
               AND COALESCE((SELECT x.text FROM events x
                      WHERE x.topic = e.topic AND x.kind = 'edit' AND x.target = e.id
                        AND x.author = e.author ORDER BY x.id DESC LIMIT 1), e.text)
                   LIKE ?2 ESCAPE '\\'
               AND NOT EXISTS (SELECT 1 FROM events d
                      WHERE d.topic = e.topic AND d.kind = 'delete' AND d.target = e.id
                        AND (d.author = e.author OR d.text = 'admin'))
             ORDER BY e.id DESC LIMIT ?3",
        )?;
        let topic = topic.map(|t| t.as_bytes().to_vec());
        let rows = stmt.query_map(params![topic, pattern, limit as i64], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Vec<u8>>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (t, id, room, author) = row?;
            out.push((topic_from(&t)?, ulid_from(&id)?, room, key_from(&author)?));
        }
        Ok(out)
    }

    /// How many chat messages in a room are at or after `id`.
    pub fn count_since(&self, topic: TopicId, room: &str, id: Ulid) -> anyhow::Result<usize> {
        let n: i64 = self.conn().query_row(
            "SELECT COUNT(*) FROM events WHERE topic = ?1 AND room = ?2 AND kind = 'chat' AND id >= ?3",
            params![topic.as_bytes(), room, id.to_bytes()],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    /// Active reactions on a message, grouped by emoji in order of first use.
    pub fn reactions(&self, topic: TopicId, target: Ulid) -> anyhow::Result<Vec<Reaction>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT emoji, author FROM reactions WHERE topic = ?1 AND target = ?2 AND active = 1
             ORDER BY id",
        )?;
        let rows = stmt.query_map(params![topic.as_bytes(), target.to_bytes()], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        let mut out: Vec<Reaction> = Vec::new();
        for row in rows {
            let (emoji, author) = row?;
            let author = key_from(&author)?;
            match out.iter_mut().find(|r| r.emoji == emoji) {
                Some(r) => r.by.push(author),
                None => out.push(Reaction {
                    emoji,
                    by: vec![author],
                }),
            }
        }
        Ok(out)
    }

    /// The replied-to message's author and (edited) text, unless it's missing or deleted.
    pub fn reply_preview(&self, topic: TopicId, target: Ulid) -> anyhow::Result<ReplyPreview> {
        let row: Option<(Vec<u8>, String, Option<String>)> = self
            .conn()
            .query_row(
                "SELECT e.author, e.text, n.name FROM events e
                 LEFT JOIN names n ON n.topic = e.topic AND n.author = e.author
                 WHERE e.topic = ?1 AND e.id = ?2 AND e.kind = 'chat'",
                params![topic.as_bytes(), target.to_bytes()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let missing = ReplyPreview {
            id: target,
            author: None,
            author_name: None,
            text: String::new(),
        };
        let Some((author, text, name)) = row else {
            return Ok(missing);
        };
        let author = key_from(&author)?;
        if self.is_deleted(topic, target, author)? {
            return Ok(missing);
        }
        let text = self
            .latest_edit(topic, target, author)?
            .map(|(_, t)| t)
            .unwrap_or(text);
        Ok(ReplyPreview {
            id: target,
            author: Some(author),
            author_name: name,
            text: text.chars().take(140).collect(),
        })
    }

    /// Whether a valid delete for message `target` (by `author`) is stored.
    pub fn is_deleted(
        &self,
        topic: TopicId,
        target: Ulid,
        author: EndpointId,
    ) -> anyhow::Result<bool> {
        Ok(self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE topic = ?1 AND kind = 'delete'
               AND target = ?2 AND (author = ?3 OR text = 'admin'))",
            params![topic.as_bytes(), target.to_bytes(), author.as_bytes()],
            |r| r.get(0),
        )?)
    }

    /// Records that a delete was sent by an admin (so it applies to anyone's message).
    pub fn mark_admin_delete(&self, topic: TopicId, id: Ulid) -> anyhow::Result<()> {
        self.conn().execute(
            "UPDATE events SET text = 'admin' WHERE topic = ?1 AND id = ?2 AND kind = 'delete'",
            params![topic.as_bytes(), id.to_bytes()],
        )?;
        Ok(())
    }

    /// The newest edit text by `author` for message `target`, if any.
    pub fn latest_edit(
        &self,
        topic: TopicId,
        target: Ulid,
        author: EndpointId,
    ) -> anyhow::Result<Option<(Ulid, String)>> {
        let row: Option<(Vec<u8>, String)> = self
            .conn()
            .query_row(
                "SELECT id, text FROM events WHERE topic = ?1 AND kind = 'edit' AND target = ?2
                   AND author = ?3 ORDER BY id DESC LIMIT 1",
                params![topic.as_bytes(), target.to_bytes(), author.as_bytes()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        row.map(|(id, t)| Ok((ulid_from(&id)?, t))).transpose()
    }

    /// Signed bytes of events of the given kinds, in id order.
    pub fn events_of_kinds(&self, topic: TopicId, kinds: &[&str]) -> anyhow::Result<Vec<Vec<u8>>> {
        let placeholders = vec!["?"; kinds.len()].join(",");
        let sql = format!(
            "SELECT signed FROM events WHERE topic = ? AND kind IN ({placeholders}) ORDER BY id"
        );
        let conn = self.conn();
        let mut stmt = conn.prepare(&sql)?;
        let mut params: Vec<&dyn rusqlite::ToSql> = vec![topic.as_bytes()];
        for k in kinds {
            params.push(k);
        }
        let rows = stmt.query_map(params.as_slice(), |r| r.get::<_, Vec<u8>>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn put_space_key(&self, topic: TopicId, epoch: u32, sealed: &[u8]) -> anyhow::Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO space_keys (topic, epoch, sealed) VALUES (?1, ?2, ?3)",
            params![topic.as_bytes(), epoch, sealed],
        )?;
        Ok(())
    }

    pub fn space_keys(&self, topic: TopicId) -> anyhow::Result<Vec<(u32, Vec<u8>)>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT epoch, sealed FROM space_keys WHERE topic = ?1 ORDER BY epoch")?;
        let rows = stmt.query_map(params![topic.as_bytes()], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn put_my_invite(
        &self,
        topic: TopicId,
        invite: &[u8; 32],
        sealed_secret: &[u8],
    ) -> anyhow::Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs() as i64;
        self.conn().execute(
            "INSERT OR REPLACE INTO my_invites (topic, invite, sealed, created) VALUES (?1, ?2, ?3, ?4)",
            params![topic.as_bytes(), invite, sealed_secret, now],
        )?;
        Ok(())
    }

    /// My invites for a space, newest first: (invite public key, sealed secret).
    pub fn my_invites(&self, topic: TopicId) -> anyhow::Result<Vec<([u8; 32], Vec<u8>)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT invite, sealed FROM my_invites WHERE topic = ?1 ORDER BY created DESC",
        )?;
        let rows = stmt.query_map(params![topic.as_bytes()], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (invite, sealed) = row?;
            out.push((
                invite
                    .as_slice()
                    .try_into()
                    .context("invite key must be 32 bytes")?,
                sealed,
            ));
        }
        Ok(out)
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
            // Latest edit by the same author wins; deletes by the author or an
            // admin (marked 'admin' when applied) hide the message.
            "SELECT e.id, e.author, e.text, n.name, n.hue, e.extra, e.target,
                    (SELECT x.text FROM events x
                      WHERE x.topic = e.topic AND x.kind = 'edit' AND x.target = e.id
                        AND x.author = e.author
                      ORDER BY x.id DESC LIMIT 1)
             FROM events e
             LEFT JOIN names n ON n.topic = e.topic AND n.author = e.author
             WHERE e.topic = ?1 AND e.room = ?2 AND e.kind = 'chat'
               AND NOT EXISTS (SELECT 1 FROM events d
                      WHERE d.topic = e.topic AND d.kind = 'delete' AND d.target = e.id
                        AND (d.author = e.author OR d.text = 'admin'))
             ORDER BY e.id DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![topic.as_bytes(), room, limit as i64], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, Option<Vec<u8>>>(5)?,
                r.get::<_, Option<Vec<u8>>>(6)?,
                r.get::<_, Option<String>>(7)?,
            ))
        })?;
        let mut out = Vec::new();
        let rows: Vec<_> = rows.collect::<Result<_, _>>()?;
        drop(stmt);
        drop(conn);
        for row in rows {
            let (id, author, text, author_name, hue, extra, target, edit) = row;
            let id = ulid_from(&id)?;
            let reply_to = match target {
                Some(t) => Some(self.reply_preview(topic, ulid_from(&t)?)?),
                None => None,
            };
            out.push(ChatMessage {
                reactions: self.reactions(topic, id)?,
                reply_to,
                id,
                room: room.to_owned(),
                author: key_from(&author)?,
                author_name,
                author_hue: hue.map(|h| h as u16),
                edited: edit.is_some(),
                text: edit.unwrap_or(text),
                file: extra
                    .and_then(|b| <budz_proto::FileRef as budz_proto::Wire>::decode(&b).ok()),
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

    pub fn member(&self, topic: TopicId, author: EndpointId) -> anyhow::Result<Option<NameRecord>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT name, hue FROM names WHERE topic = ?1 AND author = ?2",
                params![topic.as_bytes(), author.as_bytes()],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?)),
            )
            .optional()?
            .map(|(name, hue)| NameRecord {
                id: author,
                name,
                hue: hue.map(|h| h as u16),
            }))
    }

    /// Everyone who has announced a name in the space, by name.
    pub fn members(&self, topic: TopicId) -> anyhow::Result<Vec<NameRecord>> {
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
            out.push(NameRecord {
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

    fn chat(room: &str, text: &str) -> Content {
        Content::Chat {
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
                .insert_event(
                    topic,
                    me,
                    b,
                    "content",
                    Some(&chat("general", "second")),
                    b"b"
                )
                .unwrap()
        );
        assert!(
            store
                .insert_event(
                    topic,
                    me,
                    a,
                    "content",
                    Some(&chat("general", "first")),
                    b"a"
                )
                .unwrap()
        );
        assert!(
            !store
                .insert_event(
                    topic,
                    me,
                    a,
                    "content",
                    Some(&chat("general", "first")),
                    b"a"
                )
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
        let name = |n: &str| Content::SpaceName { name: n.into() };
        store
            .insert_event(topic, me, new, "content", Some(&name("new")), b"n")
            .unwrap();
        store
            .insert_event(topic, me, old, "content", Some(&name("old")), b"o")
            .unwrap();
        assert_eq!(store.spaces().unwrap()[0].name, "new");
    }
}
