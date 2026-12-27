use super::Database;
use rusqlite::{params, Transaction};
use std::sync::Arc;
use teloxide::types::{ChatType, InlineQuery, Message};

// Separate, optional rows leave the previous downloads schema usable on rollback.
pub(super) const HISTORY_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS download_context (
    download_id INTEGER PRIMARY KEY REFERENCES downloads(id) ON DELETE CASCADE,
    actor_name TEXT,
    actor_username TEXT,
    sender_chat_id INTEGER,
    chat_id INTEGER,
    chat_kind TEXT NOT NULL,
    chat_title TEXT,
    media_title TEXT,
    cached INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_context_chat ON download_context(chat_id, download_id);
CREATE VIEW IF NOT EXISTS download_history AS
SELECT d.id, datetime(d.created_at, '+3 hours') AS msk,
       COALESCE(c.sender_chat_id,d.user_id) AS actor_id,
       CASE WHEN c.download_id IS NULL THEN u.username ELSE c.actor_username END AS username,
       CASE WHEN c.download_id IS NULL
            THEN trim(COALESCE(u.first_name,'')||' '||COALESCE(u.last_name,''))
            ELSE c.actor_name END AS display_name,
       c.sender_chat_id, c.chat_id, COALESCE(c.chat_kind,'legacy') AS chat_kind,
       c.chat_title, d.video_url,
       CASE WHEN c.download_id IS NULL THEN f.title ELSE c.media_title END AS media_title,
       d.success, d.file_size, d.duration, d.error_message, c.cached
FROM downloads d
LEFT JOIN download_context c ON c.download_id=d.id
LEFT JOIN users u ON d.user_id=u.user_id
LEFT JOIN file_cache f ON f.url=d.video_url;
"#;

#[derive(Clone, Debug)]
pub struct DownloadOrigin {
    pub user_id: i64,
    name: Option<String>,
    username: Option<String>,
    sender_chat_id: Option<i64>,
    chat_id: Option<i64>,
    kind: &'static str,
    chat_title: Option<String>,
    media_title: Option<String>,
    cached: bool,
}

// Preserve the public API for importers that only know the Telegram user ID.
impl From<i64> for DownloadOrigin {
    fn from(user_id: i64) -> Self {
        Self {
            user_id,
            name: None,
            username: None,
            sender_chat_id: None,
            chat_id: None,
            kind: "legacy",
            chat_title: None,
            media_title: None,
            cached: false,
        }
    }
}

impl DownloadOrigin {
    pub fn message(msg: &Message) -> Self {
        let chat = &msg.chat;
        let mut origin = Self::from(msg.from.as_ref().map_or(chat.id.0, |u| u.id.0 as i64));
        origin.chat_id = Some(chat.id.0);
        origin.kind = if chat.is_private() {
            "private"
        } else if chat.is_supergroup() {
            "supergroup"
        } else if chat.is_group() {
            "group"
        } else if chat.is_channel() {
            "channel"
        } else {
            "unknown"
        };
        origin.chat_title = chat.title().map(str::to_owned);
        if let Some(sender) = msg.sender_chat.as_ref() {
            // Telegram doesn't identify a person posting on behalf of a chat.
            origin.sender_chat_id = Some(sender.id.0);
            origin.name = sender.title().map(str::to_owned);
            origin.username = sender.username().map(str::to_owned);
        } else if let Some(u) = &msg.from {
            origin.name = Some(u.full_name());
            origin.username = u.username.clone();
        }
        origin
    }

    pub fn inline(q: &InlineQuery) -> Self {
        let mut origin = Self::from(q.from.id.0 as i64);
        origin.name = Some(q.from.full_name());
        origin.username = q.from.username.clone();
        origin.kind = match q.chat_type {
            Some(ChatType::Group) => "inline:group",
            Some(ChatType::Supergroup) => "inline:supergroup",
            Some(ChatType::Private) => "inline:private",
            Some(ChatType::Sender) => "inline:sender",
            Some(ChatType::Channel) => "inline:channel",
            None => "inline:unknown",
        };
        origin
    }

    pub fn media(mut self, title: Option<&str>, cached: bool) -> Self {
        self.media_title = title.map(|s| s.chars().take(512).collect());
        self.cached = cached;
        self
    }

    pub(super) fn insert(&self, tx: &Transaction<'_>, id: i64) -> rusqlite::Result<()> {
        if self.kind != "legacy" {
            tx.execute(
                "INSERT INTO download_context
                 (download_id,actor_name,actor_username,sender_chat_id,chat_id,chat_kind,
                  chat_title,media_title,cached) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    id,
                    self.name,
                    self.username,
                    self.sender_chat_id,
                    self.chat_id,
                    self.kind,
                    self.chat_title,
                    self.media_title,
                    self.cached
                ],
            )?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Entry {
    pub id: i64,
    pub msk: String,
    pub actor_id: i64,
    pub username: Option<String>,
    pub display_name: Option<String>,
    pub on_behalf: bool,
    pub chat_id: Option<i64>,
    pub kind: String,
    pub chat_title: Option<String>,
    pub url: String,
    pub title: Option<String>,
    pub success: bool,
    pub cached: bool,
    pub duration: Option<i64>,
    pub bytes: Option<i64>,
}

pub const PAGE_SIZE: u32 = 6;
impl Database {
    pub async fn history(&self, youtube: bool, page: u32) -> anyhow::Result<Vec<Entry>> {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<Entry>> {
            let conn = conn.lock().map_err(|_| anyhow::anyhow!("Database unavailable"))?;
            let mut query = conn.prepare(
                "SELECT id,msk,actor_id,username,display_name,sender_chat_id IS NOT NULL,
                        chat_id,chat_kind,chat_title,video_url,media_title,success,
                        COALESCE(cached,0),duration,file_size
                 FROM download_history
                 WHERE ?1=0 OR video_url LIKE 'https://www.youtube.com/%'
                   OR video_url LIKE 'https://youtube.com/%' OR video_url LIKE 'https://youtu.be/%'
                   OR video_url LIKE 'https://m.youtube.com/%' OR video_url LIKE 'https://music.youtube.com/%'
                 ORDER BY id DESC LIMIT ?2 OFFSET ?3"
            )?;
            let offset = i64::from(page.saturating_sub(1)) * i64::from(PAGE_SIZE);
            let rows = query.query_map(params![youtube,PAGE_SIZE+1,offset], |r| Ok(Entry {
                id: r.get(0)?, msk: r.get(1)?, actor_id: r.get(2)?, username: r.get(3)?,
                display_name: r.get(4)?, on_behalf: r.get(5)?, chat_id: r.get(6)?,
                kind: r.get(7)?, chat_title: r.get(8)?, url: r.get(9)?, title: r.get(10)?,
                success: r.get(11)?, cached: r.get(12)?, duration: r.get(13)?, bytes: r.get(14)?,
            }))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        }).await?
    }
}
