use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::error::{BiliError, Result};
use crate::models::{
    AnnualTag, BiliCollection, ListeningRankEntry, ListeningStats, PlayMode, Playlist,
    QueueSnapshot, Track,
};

pub const LIKED_PLAYLIST_ID: i64 = 1;
const BUILTIN_LIKED_NAME: &str = "我喜欢的";
const HISTORY_MAX_ENTRIES: usize = 500;
const WEEKLY_WINDOW_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const WEEKLY_TOP_LIMIT: usize = 10;
const ALL_TIME_TOP_LIMIT: usize = 100;
const SCHEMA_VERSION: i64 = 3;

const SCHEMA_V3: &str = "
CREATE TABLE IF NOT EXISTS play_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    bvid TEXT NOT NULL,
    cid TEXT NOT NULL,
    track_json TEXT NOT NULL,
    artist_name TEXT NOT NULL DEFAULT '',
    played_at_ms INTEGER NOT NULL,
    listened_ms INTEGER NOT NULL,
    local_hour INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_play_events_played_at
    ON play_events (played_at_ms DESC);

CREATE INDEX IF NOT EXISTS idx_play_events_track
    ON play_events (bvid, cid);
";

const SCHEMA_V2: &str = "
CREATE TABLE IF NOT EXISTS saved_collections (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    owner TEXT NOT NULL,
    collection_json TEXT NOT NULL,
    saved_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_saved_collections_order
    ON saved_collections (saved_at_ms DESC);
";

const SCHEMA_V1: &str = "
CREATE TABLE IF NOT EXISTS playlists (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    is_builtin_liked INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS playlist_tracks (
    playlist_id INTEGER NOT NULL,
    bvid TEXT NOT NULL,
    cid TEXT NOT NULL,
    track_json TEXT NOT NULL,
    position INTEGER NOT NULL,
    added_at_ms INTEGER NOT NULL,
    PRIMARY KEY (playlist_id, bvid, cid),
    FOREIGN KEY (playlist_id) REFERENCES playlists(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_playlist_tracks_order
    ON playlist_tracks (playlist_id, position, added_at_ms);

CREATE TABLE IF NOT EXISTS play_history (
    bvid TEXT NOT NULL,
    cid TEXT NOT NULL,
    track_json TEXT NOT NULL,
    played_at_ms INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    PRIMARY KEY (bvid, cid)
);

CREATE INDEX IF NOT EXISTS idx_play_history_order
    ON play_history (seq DESC, played_at_ms DESC);

CREATE TABLE IF NOT EXISTS queue_snapshot (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    current_index INTEGER,
    position_ms INTEGER NOT NULL,
    play_mode TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS queue_snapshot_items (
    position INTEGER PRIMARY KEY,
    bvid TEXT NOT NULL,
    cid TEXT NOT NULL,
    track_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS lyric_offsets (
    bvid TEXT NOT NULL,
    cid TEXT NOT NULL,
    offset_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (bvid, cid)
);
";

/// SQLite-backed local store for playlists, likes, play history, queue snapshots, and lyric offsets.
pub struct LibraryStore {
    conn: Connection,
}

impl LibraryStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path).map_err(sqlite_err)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(sqlite_err)?;
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().map_err(sqlite_err)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(sqlite_err)?;
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    pub fn list_playlists(&self) -> Result<Vec<Playlist>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT p.id, p.name, p.is_builtin_liked, COUNT(pt.bvid) AS track_count
                 FROM playlists p
                 LEFT JOIN playlist_tracks pt ON pt.playlist_id = p.id
                 GROUP BY p.id, p.name, p.is_builtin_liked, p.created_at_ms
                 ORDER BY p.is_builtin_liked DESC, p.id ASC",
            )
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], |row| {
                let count: i64 = row.get(3)?;
                Ok(Playlist {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    is_builtin_liked: row.get::<_, i64>(2)? != 0,
                    track_count: usize::try_from(count).unwrap_or(0),
                })
            })
            .map_err(sqlite_err)?;

        let mut playlists = Vec::new();
        for row in rows {
            playlists.push(row.map_err(sqlite_err)?);
        }
        Ok(playlists)
    }

    pub fn create_playlist(&self, name: &str) -> Result<Playlist> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(BiliError::InvalidArgument(
                "playlist name must not be empty".into(),
            ));
        }

        let tx = self.immediate_tx()?;
        tx.execute(
            "INSERT INTO playlists (name, is_builtin_liked, created_at_ms) VALUES (?1, 0, ?2)",
            params![trimmed, now_ms()],
        )
        .map_err(sqlite_err)?;
        let id = tx.last_insert_rowid();
        tx.commit().map_err(sqlite_err)?;

        Ok(Playlist {
            id,
            name: trimmed.to_string(),
            is_builtin_liked: false,
            track_count: 0,
        })
    }

    pub fn rename_playlist(&self, playlist_id: i64, new_name: &str) -> Result<Playlist> {
        if playlist_id == LIKED_PLAYLIST_ID {
            return Err(BiliError::PermissionDenied(
                "默认「我喜欢的」歌单不可重命名".into(),
            ));
        }
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Err(BiliError::InvalidArgument(
                "歌单名称不能为空".into(),
            ));
        }

        let tx = self.immediate_tx()?;
        let updated = tx
            .execute(
                "UPDATE playlists SET name = ?1 WHERE id = ?2",
                params![trimmed, playlist_id],
            )
            .map_err(sqlite_err)?;
        if updated == 0 {
            return Err(BiliError::NotFound(format!(
                "playlist {playlist_id} not found"
            )));
        }
        let track_count: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM playlist_tracks WHERE playlist_id = ?1",
                params![playlist_id],
                |row| row.get(0),
            )
            .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)?;

        Ok(Playlist {
            id: playlist_id,
            name: trimmed.to_string(),
            is_builtin_liked: false,
            track_count: usize::try_from(track_count).unwrap_or(0),
        })
    }

    pub fn move_track_between_playlists(
        &self,
        from_playlist_id: i64,
        to_playlist_id: i64,
        track: &Track,
    ) -> Result<bool> {
        if from_playlist_id == to_playlist_id {
            return Err(BiliError::InvalidArgument(
                "目标歌单与当前歌单相同".into(),
            ));
        }
        let tx = self.immediate_tx()?;
        ensure_playlist_exists(&tx, from_playlist_id)?;
        ensure_playlist_exists(&tx, to_playlist_id)?;
        let inserted = insert_playlist_track(&tx, to_playlist_id, track)?;
        tx.execute(
            "DELETE FROM playlist_tracks
             WHERE playlist_id = ?1 AND bvid = ?2 AND (cid = ?3 OR ?3 = '' OR cid = '')",
            params![from_playlist_id, &track.id.bvid, &track.id.cid],
        )
        .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(inserted)
    }

    pub fn list_saved_collections(&self) -> Result<Vec<BiliCollection>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT collection_json FROM saved_collections
                 ORDER BY saved_at_ms DESC",
            )
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(sqlite_err)?;
        let mut collections = Vec::new();
        for row in rows {
            let raw = row.map_err(sqlite_err)?;
            let col: BiliCollection = serde_json::from_str(&raw).map_err(|err| {
                BiliError::Internal(format!("failed to deserialize saved collection: {err}"))
            })?;
            collections.push(col);
        }
        Ok(collections)
    }

    pub fn toggle_saved_collection(&self, collection: &BiliCollection) -> Result<bool> {
        let tx = self.immediate_tx()?;
        let deleted = tx
            .execute(
                "DELETE FROM saved_collections WHERE id = ?1",
                params![&collection.id],
            )
            .map_err(sqlite_err)?;
        let saved = if deleted > 0 {
            false
        } else {
            let json = serde_json::to_string(collection).map_err(|err| {
                BiliError::Internal(format!("failed to serialize collection: {err}"))
            })?;
            tx.execute(
                "INSERT INTO saved_collections (id, title, owner, collection_json, saved_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    &collection.id,
                    &collection.title,
                    &collection.owner.name,
                    json,
                    now_ms()
                ],
            )
            .map_err(sqlite_err)?;
            true
        };
        tx.commit().map_err(sqlite_err)?;
        Ok(saved)
    }

    pub fn remove_saved_collection(&self, collection_id: &str) -> Result<bool> {
        let deleted = self
            .conn
            .execute(
                "DELETE FROM saved_collections WHERE id = ?1",
                params![collection_id],
            )
            .map_err(sqlite_err)?;
        Ok(deleted > 0)
    }

    pub fn delete_playlist(&self, playlist_id: i64) -> Result<()> {
        if playlist_id == LIKED_PLAYLIST_ID {
            return Err(BiliError::PermissionDenied(
                "cannot delete built-in liked playlist".into(),
            ));
        }

        let tx = self.immediate_tx()?;
        let deleted = tx
            .execute("DELETE FROM playlists WHERE id = ?1", params![playlist_id])
            .map_err(sqlite_err)?;
        if deleted == 0 {
            return Err(BiliError::NotFound(format!(
                "playlist {playlist_id} not found"
            )));
        }
        tx.commit().map_err(sqlite_err)?;
        Ok(())
    }

    pub fn playlist_tracks(&self, playlist_id: i64) -> Result<Vec<Track>> {
        let tx = self.read_tx()?;
        ensure_playlist_exists(&tx, playlist_id)?;
        let mut stmt = tx
            .prepare(
                "SELECT track_json FROM playlist_tracks
                 WHERE playlist_id = ?1
                 ORDER BY position ASC, added_at_ms ASC",
            )
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![playlist_id], |row| row.get::<_, String>(0))
            .map_err(sqlite_err)?;

        let mut tracks = Vec::new();
        for row in rows {
            tracks.push(decode_track(&row.map_err(sqlite_err)?)?);
        }
        Ok(tracks)
    }

    pub fn add_to_playlist(&self, playlist_id: i64, track: &Track) -> Result<bool> {
        let tx = self.immediate_tx()?;
        ensure_playlist_exists(&tx, playlist_id)?;
        let inserted = insert_playlist_track(&tx, playlist_id, track)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(inserted)
    }

    pub fn remove_from_playlist(&self, playlist_id: i64, bvid: &str, cid: &str) -> Result<bool> {
        let deleted = self
            .conn
            .execute(
                "DELETE FROM playlist_tracks
                 WHERE playlist_id = ?1 AND bvid = ?2 AND cid = ?3",
                params![playlist_id, bvid, cid],
            )
            .map_err(sqlite_err)?;
        Ok(deleted > 0)
    }

    pub fn toggle_like(&self, track: &Track) -> Result<bool> {
        let tx = self.immediate_tx()?;
        let deleted = tx
            .execute(
                "DELETE FROM playlist_tracks
                 WHERE playlist_id = ?1 AND bvid = ?2 AND cid = ?3",
                params![LIKED_PLAYLIST_ID, &track.id.bvid, &track.id.cid],
            )
            .map_err(sqlite_err)?;
        let liked = if deleted > 0 {
            false
        } else {
            insert_playlist_track(&tx, LIKED_PLAYLIST_ID, track)?
        };
        tx.commit().map_err(sqlite_err)?;
        Ok(liked)
    }

    pub fn is_liked(&self, bvid: &str, cid: &str) -> Result<bool> {
        self.conn
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM playlist_tracks
                    WHERE playlist_id = ?1 AND bvid = ?2 AND cid = ?3
                )",
                params![LIKED_PLAYLIST_ID, bvid, cid],
                |row| row.get(0),
            )
            .map_err(sqlite_err)
    }

    pub fn record_history(&self, track: &Track) -> Result<()> {
        let track_json = encode_track(track)?;
        let tx = self.immediate_tx()?;
        let next_seq: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM play_history",
                [],
                |row| row.get(0),
            )
            .map_err(sqlite_err)?;
        tx.execute(
            "INSERT INTO play_history (bvid, cid, track_json, played_at_ms, seq)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(bvid, cid) DO UPDATE SET
                 track_json = excluded.track_json,
                 played_at_ms = excluded.played_at_ms,
                 seq = excluded.seq",
            params![&track.id.bvid, &track.id.cid, track_json, now_ms(), next_seq],
        )
        .map_err(sqlite_err)?;
        tx.execute(
            "DELETE FROM play_history
             WHERE seq NOT IN (
                 SELECT seq FROM play_history
                 ORDER BY seq DESC, played_at_ms DESC
                 LIMIT ?1
             )",
            params![i64::try_from(HISTORY_MAX_ENTRIES).unwrap_or(500)],
        )
        .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(())
    }

    pub fn get_history(&self, limit: usize) -> Result<Vec<Track>> {
        let capped = limit.min(HISTORY_MAX_ENTRIES);
        if capped == 0 {
            return Ok(Vec::new());
        }

        let mut stmt = self
            .conn
            .prepare(
                "SELECT track_json FROM play_history
                 ORDER BY seq DESC, played_at_ms DESC
                 LIMIT ?1",
            )
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![i64::try_from(capped).unwrap_or(500)], |row| {
                row.get::<_, String>(0)
            })
            .map_err(sqlite_err)?;

        let mut tracks = Vec::new();
        for row in rows {
            tracks.push(decode_track(&row.map_err(sqlite_err)?)?);
        }
        Ok(tracks)
    }

    pub fn record_play_event_now(&self, track: &Track, listened_ms: u64) -> Result<()> {
        let local_hour: i64 = self
            .conn
            .query_row(
                "SELECT CAST(strftime('%H', 'now', 'localtime') AS INTEGER)",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        self.record_play_event(track, listened_ms, now_ms(), local_hour.rem_euclid(24) as u8)
    }

    pub fn get_listening_stats_now(&self) -> Result<ListeningStats> {
        self.get_listening_stats(now_ms())
    }

    pub fn record_play_event(
        &self,
        track: &Track,
        listened_ms: u64,
        played_at_ms: i64,
        local_hour: u8,
    ) -> Result<()> {
        let track_json = encode_track(track)?;
        let artist_name = track.artist.name.trim();
        let tx = self.immediate_tx()?;
        tx.execute(
            "INSERT INTO play_events (bvid, cid, track_json, artist_name, played_at_ms, listened_ms, local_hour)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                &track.id.bvid,
                &track.id.cid,
                track_json,
                artist_name,
                played_at_ms,
                i64::try_from(listened_ms).unwrap_or(i64::MAX),
                i64::from(local_hour % 24),
            ],
        )
        .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(())
    }

    pub fn get_listening_stats(&self, now_ms_val: i64) -> Result<ListeningStats> {
        let (total_listened_ms, total_plays, unique_tracks): (u64, u64, u64) = self
            .conn
            .query_row(
                "SELECT
                    COALESCE(SUM(listened_ms), 0),
                    COUNT(*),
                    COUNT(DISTINCT bvid || ':' || cid)
                 FROM play_events",
                [],
                |row| {
                    let ms: i64 = row.get(0)?;
                    let plays: i64 = row.get(1)?;
                    let uniq: i64 = row.get(2)?;
                    Ok((
                        u64::try_from(ms).unwrap_or(0),
                        u64::try_from(plays).unwrap_or(0),
                        u64::try_from(uniq).unwrap_or(0),
                    ))
                },
            )
            .map_err(sqlite_err)?;

        let since_ms = now_ms_val.saturating_sub(WEEKLY_WINDOW_MS);
        let weekly_top = self.query_rank_entries(Some(since_ms), WEEKLY_TOP_LIMIT)?;
        let all_time_top = self.query_rank_entries(None, ALL_TIME_TOP_LIMIT)?;
        let annual_tags = self.compute_annual_tags(
            total_listened_ms,
            total_plays,
            unique_tracks,
            &all_time_top,
        )?;
        let weekly_daily_counts = self.query_weekly_daily_counts(since_ms)?;
        let time_distribution_pct = self.query_time_distribution_pct(total_plays)?;

        Ok(ListeningStats {
            total_listened_ms,
            total_plays,
            unique_tracks,
            weekly_top,
            all_time_top,
            annual_tags,
            weekly_daily_counts,
            time_distribution_pct,
        })
    }

    fn query_weekly_daily_counts(&self, since_ms: i64) -> Result<[u64; 7]> {
        let mut counts = [0u64; 7]; // 0=周一 .. 6=周日
        let mut stmt = self
            .conn
            .prepare(
                "SELECT CAST(strftime('%w', played_at_ms / 1000, 'unixepoch', 'localtime') AS INTEGER) AS wd,
                        COUNT(*)
                 FROM play_events
                 WHERE played_at_ms >= ?1
                 GROUP BY wd",
            )
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![since_ms], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(sqlite_err)?;
        for row in rows {
            let (wd, cnt) = row.map_err(sqlite_err)?;
            // SQLite %w: 0=Sun, 1=Mon, ..., 6=Sat -> map to 0=Mon .. 6=Sun
            let idx = if wd == 0 {
                6
            } else {
                ((wd - 1).clamp(0, 5)) as usize
            };
            counts[idx] = counts[idx].saturating_add(u64::try_from(cnt).unwrap_or(0));
        }
        Ok(counts)
    }

    fn query_time_distribution_pct(&self, total_plays: u64) -> Result<[u8; 4]> {
        if total_plays == 0 {
            return Ok([0; 4]);
        }
        let mut buckets = [0u64; 4]; // 0: 晨(5-10), 1: 昼(11-17), 2: 昏(18-21), 3: 夜(22-4)
        let mut stmt = self
            .conn
            .prepare("SELECT local_hour, COUNT(*) FROM play_events GROUP BY local_hour")
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))
            .map_err(sqlite_err)?;
        for row in rows {
            let (h, cnt) = row.map_err(sqlite_err)?;
            let idx = match h.rem_euclid(24) {
                5..=10 => 0,
                11..=17 => 1,
                18..=21 => 2,
                _ => 3,
            };
            buckets[idx] += u64::try_from(cnt).unwrap_or(0);
        }
        let mut pct = [0u8; 4];
        let mut sum = 0u8;
        let mut max_idx = 0usize;
        for i in 0..4 {
            let v = ((buckets[i].saturating_mul(100) + total_plays / 2) / total_plays).min(100) as u8;
            pct[i] = v;
            sum = sum.saturating_add(v);
            if buckets[i] > buckets[max_idx] {
                max_idx = i;
            }
        }
        if sum != 100 && total_plays > 0 {
            if sum > 100 {
                pct[max_idx] = pct[max_idx].saturating_sub(sum - 100);
            } else {
                pct[max_idx] = pct[max_idx].saturating_add(100 - sum);
            }
        }
        Ok(pct)
    }

    fn query_rank_entries(
        &self,
        since_ms: Option<i64>,
        limit: usize,
    ) -> Result<Vec<ListeningRankEntry>> {
        let sql = if since_ms.is_some() {
            "SELECT
                (SELECT pe2.track_json FROM play_events pe2
                 WHERE pe2.bvid = pe.bvid AND pe2.cid = pe.cid
                 ORDER BY pe2.played_at_ms DESC, pe2.id DESC LIMIT 1) AS latest_track,
                COUNT(*) AS play_count,
                COALESCE(SUM(pe.listened_ms), 0) AS total_ms
             FROM play_events pe
             WHERE pe.played_at_ms >= ?1
             GROUP BY pe.bvid, pe.cid
             ORDER BY play_count DESC, total_ms DESC, MAX(pe.played_at_ms) DESC
             LIMIT ?2"
        } else {
            "SELECT
                (SELECT pe2.track_json FROM play_events pe2
                 WHERE pe2.bvid = pe.bvid AND pe2.cid = pe.cid
                 ORDER BY pe2.played_at_ms DESC, pe2.id DESC LIMIT 1) AS latest_track,
                COUNT(*) AS play_count,
                COALESCE(SUM(pe.listened_ms), 0) AS total_ms
             FROM play_events pe
             GROUP BY pe.bvid, pe.cid
             ORDER BY play_count DESC, total_ms DESC, MAX(pe.played_at_ms) DESC
             LIMIT ?1"
        };

        let parse_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<(String, i64, i64)> {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        };
        let mut stmt = self.conn.prepare(sql).map_err(sqlite_err)?;
        let lim = i64::try_from(limit).unwrap_or(100);
        let rows = if let Some(since) = since_ms {
            stmt.query_map(params![since, lim], parse_row)
                .map_err(sqlite_err)?
        } else {
            stmt.query_map(params![lim], parse_row)
                .map_err(sqlite_err)?
        };

        let mut out = Vec::new();
        for row in rows {
            let (track_json, plays, ms) = row.map_err(sqlite_err)?;
            out.push(ListeningRankEntry {
                track: decode_track(&track_json)?,
                play_count: u64::try_from(plays).unwrap_or(0),
                total_listened_ms: u64::try_from(ms).unwrap_or(0),
            });
        }
        Ok(out)
    }

    fn compute_annual_tags(
        &self,
        total_listened_ms: u64,
        total_plays: u64,
        unique_tracks: u64,
        all_time_top: &[ListeningRankEntry],
    ) -> Result<Vec<AnnualTag>> {
        if total_plays == 0 {
            return Ok(Vec::new());
        }
        let mut tags = Vec::with_capacity(4);

        // 1. Listening time-of-day tag
        let mut bucket_counts = [0u64; 4]; // 0: 深夜(0-4), 1: 早晨(5-10), 2: 午后(11-17), 3: 夜晚(18-23)
        let mut stmt = self
            .conn
            .prepare("SELECT local_hour, COUNT(*) FROM play_events GROUP BY local_hour")
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))
            .map_err(sqlite_err)?;
        for row in rows {
            let (h, cnt) = row.map_err(sqlite_err)?;
            let idx = match h.rem_euclid(24) {
                0..=4 => 0,
                5..=10 => 1,
                11..=17 => 2,
                _ => 3,
            };
            bucket_counts[idx] += u64::try_from(cnt).unwrap_or(0);
        }
        let best_bucket = bucket_counts
            .iter()
            .enumerate()
            .max_by_key(|&(_, &c)| c)
            .map(|(i, _)| i)
            .unwrap_or(3);
        let time_label = match best_bucket {
            0 => "深夜循环派",
            1 => "早安元气党",
            2 => "午后摸鱼听众",
            _ => "夜幕沉浸派",
        };
        tags.push(AnnualTag {
            label: time_label.into(),
            category: "time".into(),
        });

        // 2. Listening habit tag
        if total_plays >= 3 {
            let top1_plays = all_time_top.first().map(|e| e.play_count).unwrap_or(0);
            let habit_label = if top1_plays.saturating_mul(100) / total_plays >= 30 {
                "单曲循环死忠粉"
            } else if unique_tracks.saturating_mul(100) / total_plays >= 70 {
                "宝藏音乐探索家"
            } else {
                "品味专一听众"
            };
            tags.push(AnnualTag {
                label: habit_label.into(),
                category: "habit".into(),
            });
        }

        // 3. Favorite artist / UP tag
        let top_artist: Option<(String, i64)> = self
            .conn
            .query_row(
                "SELECT artist_name, COUNT(*) AS cnt
                 FROM play_events
                 WHERE TRIM(artist_name) != ''
                 GROUP BY artist_name
                 ORDER BY cnt DESC, SUM(listened_ms) DESC
                 LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sqlite_err)?;
        if let Some((artist, cnt)) = top_artist {
            if cnt >= 2 {
                let short: String = artist.chars().take(8).collect();
                tags.push(AnnualTag {
                    label: format!("{short}头号粉丝"),
                    category: "artist".into(),
                });
            }
        }

        // 4. Total listening hours milestone tag
        let hours = total_listened_ms / 3_600_000;
        let milestone_label = if hours >= 50 {
            "年度耳机焊死达人"
        } else if hours >= 10 {
            "重度音乐依赖"
        } else if hours >= 1 {
            "旋律常客"
        } else {
            "初入乐海"
        };
        tags.push(AnnualTag {
            label: milestone_label.into(),
            category: "milestone".into(),
        });

        Ok(tags)
    }

    pub fn save_queue_snapshot(&self, snapshot: &QueueSnapshot) -> Result<()> {
        let current_index = match snapshot.current_index {
            Some(idx) => Some(
                i64::try_from(idx)
                    .map_err(|_| BiliError::InvalidArgument("queue current_index overflow".into()))?,
            ),
            None => None,
        };
        let position_ms = i64::try_from(snapshot.position_ms)
            .map_err(|_| BiliError::InvalidArgument("queue position_ms overflow".into()))?;
        let mut encoded_items = Vec::with_capacity(snapshot.items.len());
        for (idx, track) in snapshot.items.iter().enumerate() {
            let position = i64::try_from(idx)
                .map_err(|_| BiliError::InvalidArgument("queue item index overflow".into()))?;
            encoded_items.push((position, &track.id.bvid, &track.id.cid, encode_track(track)?));
        }

        let tx = self.immediate_tx()?;
        tx.execute("DELETE FROM queue_snapshot_items", [])
            .map_err(sqlite_err)?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO queue_snapshot_items (position, bvid, cid, track_json)
                     VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(sqlite_err)?;
            for (position, bvid, cid, track_json) in encoded_items {
                stmt.execute(params![position, bvid, cid, track_json])
                    .map_err(sqlite_err)?;
            }
        }
        tx.execute(
            "INSERT INTO queue_snapshot (id, current_index, position_ms, play_mode, updated_at_ms)
             VALUES (1, ?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
                 current_index = excluded.current_index,
                 position_ms = excluded.position_ms,
                 play_mode = excluded.play_mode,
                 updated_at_ms = excluded.updated_at_ms",
            params![
                current_index,
                position_ms,
                play_mode_to_str(snapshot.play_mode),
                now_ms()
            ],
        )
        .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(())
    }

    pub fn load_queue_snapshot(&self) -> Result<Option<QueueSnapshot>> {
        let tx = self.read_tx()?;
        let meta = tx
            .query_row(
                "SELECT current_index, position_ms, play_mode
                 FROM queue_snapshot WHERE id = 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, Option<i64>>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(sqlite_err)?;
        let Some((current_index, position_ms, play_mode_raw)) = meta else {
            return Ok(None);
        };

        let current_index = match current_index {
            Some(idx) => Some(
                usize::try_from(idx)
                    .map_err(|_| BiliError::Internal("negative queue current_index in db".into()))?,
            ),
            None => None,
        };
        let position_ms = u64::try_from(position_ms)
            .map_err(|_| BiliError::Internal("negative queue position_ms in db".into()))?;
        let play_mode = play_mode_from_str(&play_mode_raw)?;

        let mut stmt = tx
            .prepare("SELECT track_json FROM queue_snapshot_items ORDER BY position ASC")
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(sqlite_err)?;
        let mut items = Vec::new();
        for row in rows {
            items.push(decode_track(&row.map_err(sqlite_err)?)?);
        }

        Ok(Some(QueueSnapshot {
            items,
            current_index,
            position_ms,
            play_mode,
        }))
    }

    pub fn get_lyric_offset(&self, bvid: &str, cid: &str) -> Result<i64> {
        let offset = self
            .conn
            .query_row(
                "SELECT offset_ms FROM lyric_offsets WHERE bvid = ?1 AND cid = ?2",
                params![bvid, cid],
                |row| row.get(0),
            )
            .optional()
            .map_err(sqlite_err)?;
        Ok(offset.unwrap_or(0))
    }

    pub fn set_lyric_offset(&self, bvid: &str, cid: &str, offset_ms: i64) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO lyric_offsets (bvid, cid, offset_ms, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(bvid, cid) DO UPDATE SET
                     offset_ms = excluded.offset_ms,
                     updated_at_ms = excluded.updated_at_ms",
                params![bvid, cid, offset_ms, now_ms()],
            )
            .map_err(sqlite_err)?;
        Ok(())
    }

    fn migrate(&self) -> Result<()> {
        let tx = self.immediate_tx()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                 version INTEGER PRIMARY KEY,
                 applied_at_ms INTEGER NOT NULL
             );",
        )
        .map_err(sqlite_err)?;

        let current_version: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                [],
                |row| row.get(0),
            )
            .map_err(sqlite_err)?;

        if current_version < 1 {
            tx.execute_batch(SCHEMA_V1).map_err(sqlite_err)?;
            tx.execute(
                "INSERT OR IGNORE INTO playlists (id, name, is_builtin_liked, created_at_ms)
                 VALUES (?1, ?2, 1, ?3)",
                params![LIKED_PLAYLIST_ID, BUILTIN_LIKED_NAME, now_ms()],
            )
            .map_err(sqlite_err)?;
            tx.execute(
                "INSERT OR IGNORE INTO schema_migrations (version, applied_at_ms) VALUES (1, ?1)",
                params![now_ms()],
            )
            .map_err(sqlite_err)?;
        }

        if current_version < 2 {
            tx.execute_batch(SCHEMA_V2).map_err(sqlite_err)?;
            tx.execute(
                "INSERT OR IGNORE INTO schema_migrations (version, applied_at_ms) VALUES (2, ?1)",
                params![now_ms()],
            )
            .map_err(sqlite_err)?;
        }

        if current_version < SCHEMA_VERSION {
            tx.execute_batch(SCHEMA_V3).map_err(sqlite_err)?;
            tx.execute(
                "INSERT OR IGNORE INTO schema_migrations (version, applied_at_ms) VALUES (?1, ?2)",
                params![SCHEMA_VERSION, now_ms()],
            )
            .map_err(sqlite_err)?;
        }

        tx.commit().map_err(sqlite_err)?;
        Ok(())
    }

    fn immediate_tx(&self) -> Result<Transaction<'_>> {
        Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate).map_err(sqlite_err)
    }

    fn read_tx(&self) -> Result<Transaction<'_>> {
        Transaction::new_unchecked(&self.conn, TransactionBehavior::Deferred).map_err(sqlite_err)
    }
}

fn ensure_playlist_exists(tx: &Transaction<'_>, playlist_id: i64) -> Result<()> {
    let exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM playlists WHERE id = ?1)",
            params![playlist_id],
            |row| row.get(0),
        )
        .map_err(sqlite_err)?;
    if !exists {
        return Err(BiliError::NotFound(format!(
            "playlist {playlist_id} not found"
        )));
    }
    Ok(())
}

fn insert_playlist_track(tx: &Transaction<'_>, playlist_id: i64, track: &Track) -> Result<bool> {
    let track_json = encode_track(track)?;
    if track.id.cid.is_empty() {
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM playlist_tracks
                    WHERE playlist_id = ?1 AND bvid = ?2
                )",
                params![playlist_id, &track.id.bvid],
                |row| row.get(0),
            )
            .map_err(sqlite_err)?;
        if exists {
            return Ok(false);
        }
    } else {
        let exact_exists: bool = tx
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM playlist_tracks
                    WHERE playlist_id = ?1 AND bvid = ?2 AND cid = ?3
                )",
                params![playlist_id, &track.id.bvid, &track.id.cid],
                |row| row.get(0),
            )
            .map_err(sqlite_err)?;
        if exact_exists {
            return Ok(false);
        }
        // Upgrade an existing empty-cid entry for the same bvid instead of inserting a duplicate.
        let upgraded = tx
            .execute(
                "UPDATE playlist_tracks
                 SET cid = ?3, track_json = ?4
                 WHERE playlist_id = ?1 AND bvid = ?2 AND cid = ''",
                params![playlist_id, &track.id.bvid, &track.id.cid, &track_json],
            )
            .map_err(sqlite_err)?;
        if upgraded > 0 {
            return Ok(false);
        }
    }

    let inserted = tx
        .execute(
            "INSERT OR IGNORE INTO playlist_tracks
                 (playlist_id, bvid, cid, track_json, position, added_at_ms)
             VALUES (
                 ?1, ?2, ?3, ?4,
                 COALESCE((SELECT MAX(position) + 1 FROM playlist_tracks WHERE playlist_id = ?1), 0),
                 ?5
             )",
            params![playlist_id, &track.id.bvid, &track.id.cid, track_json, now_ms()],
        )
        .map_err(sqlite_err)?;
    Ok(inserted > 0)
}

fn encode_track(track: &Track) -> Result<String> {
    serde_json::to_string(track)
        .map_err(|err| BiliError::Internal(format!("failed to serialize track: {err}")))
}

fn decode_track(raw: &str) -> Result<Track> {
    serde_json::from_str(raw)
        .map_err(|err| BiliError::Internal(format!("failed to deserialize track: {err}")))
}

fn play_mode_to_str(mode: PlayMode) -> &'static str {
    match mode {
        PlayMode::Sequential => "sequential",
        PlayMode::LoopAll => "loop_all",
        PlayMode::LoopOne => "loop_one",
        PlayMode::Shuffle => "shuffle",
    }
}

fn play_mode_from_str(raw: &str) -> Result<PlayMode> {
    match raw {
        "sequential" => Ok(PlayMode::Sequential),
        "loop_all" => Ok(PlayMode::LoopAll),
        "loop_one" => Ok(PlayMode::LoopOne),
        "shuffle" => Ok(PlayMode::Shuffle),
        other => Err(BiliError::Internal(format!(
            "unknown play_mode in db: {other}"
        ))),
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn sqlite_err(err: rusqlite::Error) -> BiliError {
    BiliError::Internal(format!("sqlite error: {err}"))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use rusqlite::Connection;

    use super::*;
    use crate::error::BiliError;
    use crate::models::{Artist, PlayMode, TrackId};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            Self(std::env::temp_dir().join(format!(
                "bilimusic-storage-{label}-{}-{nanos}",
                std::process::id()
            )))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_track(bvid: &str, cid: &str, title: &str) -> Track {
        Track {
            id: TrackId::new(bvid, cid),
            title: title.into(),
            artist: Artist {
                id: Some("1001".into()),
                name: "Test Artist".into(),
            },
            duration_secs: 215,
            cover_url: "https://i0.hdslb.com/bfs/archive/test.jpg".into(),
            page_count: 2,
            part_title: Some(format!("Part {cid}")),
        }
    }

    #[test]
    fn open_creates_parent_dirs_enables_wal_and_runs_idempotent_migrations() {
        let dir = TempDir::new("wal-migrations");
        let db_path = dir.0.join("nested").join("library.db");

        let store = LibraryStore::open(&db_path).unwrap();
        let playlists = store.list_playlists().unwrap();
        assert_eq!(playlists.len(), 1);
        assert_eq!(playlists[0].id, LIKED_PLAYLIST_ID);
        assert_eq!(playlists[0].name, "我喜欢的");
        assert!(playlists[0].is_builtin_liked);
        assert_eq!(playlists[0].track_count, 0);
        drop(store);

        // Reopen to confirm migrations and built-in playlist seeding are idempotent.
        let reopened = LibraryStore::open(&db_path).unwrap();
        let playlists = reopened.list_playlists().unwrap();
        assert_eq!(playlists.len(), 1);
        drop(reopened);

        let conn = Connection::open(&db_path).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "wal");
        let migration_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(migration_count, SCHEMA_VERSION);
        let version: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn builtin_liked_playlist_is_protected_and_user_playlists_crud() {
        let store = LibraryStore::open_in_memory().unwrap();

        assert!(matches!(
            store.create_playlist(""),
            Err(BiliError::InvalidArgument(_))
        ));
        assert!(matches!(
            store.create_playlist("   \t\n  "),
            Err(BiliError::InvalidArgument(_))
        ));

        let created = store.create_playlist("  深夜歌单  ").unwrap();
        assert_ne!(created.id, LIKED_PLAYLIST_ID);
        assert_eq!(created.name, "深夜歌单");
        assert!(!created.is_builtin_liked);
        assert_eq!(created.track_count, 0);

        let t1 = make_track("BV1a", "1", "Song 1");
        assert!(store.add_to_playlist(created.id, &t1).unwrap());

        let lists = store.list_playlists().unwrap();
        assert_eq!(lists.len(), 2);
        assert_eq!(lists[0].id, LIKED_PLAYLIST_ID);
        assert_eq!(lists[0].track_count, 0);
        assert_eq!(lists[1].id, created.id);
        assert_eq!(lists[1].track_count, 1);

        assert!(matches!(
            store.delete_playlist(LIKED_PLAYLIST_ID),
            Err(BiliError::PermissionDenied(_))
        ));
        assert!(matches!(
            store.delete_playlist(9999),
            Err(BiliError::NotFound(_))
        ));

        store.delete_playlist(created.id).unwrap();
        assert_eq!(store.list_playlists().unwrap().len(), 1);
        assert!(matches!(
            store.playlist_tracks(created.id),
            Err(BiliError::NotFound(_))
        ));
    }

    #[test]
    fn playlist_tracks_deduplicate_by_bvid_and_cid_and_preserve_order() {
        let store = LibraryStore::open_in_memory().unwrap();
        let pl = store.create_playlist("Anime").unwrap();

        let t1 = make_track("BV1multi", "101", "OP");
        let t1_dup = make_track("BV1multi", "101", "OP Renamed");
        let t2 = make_track("BV1multi", "102", "ED");
        let t3 = make_track("BV1other", "101", "Insert");

        assert!(store.add_to_playlist(pl.id, &t1).unwrap());
        assert!(!store.add_to_playlist(pl.id, &t1_dup).unwrap());
        assert!(store.add_to_playlist(pl.id, &t2).unwrap());
        assert!(store.add_to_playlist(pl.id, &t3).unwrap());

        let tracks = store.playlist_tracks(pl.id).unwrap();
        assert_eq!(tracks, vec![t1.clone(), t2.clone(), t3.clone()]);

        assert!(store.remove_from_playlist(pl.id, "BV1multi", "102").unwrap());
        assert!(!store.remove_from_playlist(pl.id, "BV1multi", "102").unwrap());
        let tracks = store.playlist_tracks(pl.id).unwrap();
        assert_eq!(tracks, vec![t1, t3]);

        assert!(matches!(
            store.add_to_playlist(9999, &t2),
            Err(BiliError::NotFound(_))
        ));
    }

    #[test]
    fn toggle_like_updates_liked_playlist_atomically() {
        let store = LibraryStore::open_in_memory().unwrap();
        let p1 = make_track("BV1like", "1", "Part 1");
        let p2 = make_track("BV1like", "2", "Part 2");

        assert!(!store.is_liked("BV1like", "1").unwrap());
        assert!(store.toggle_like(&p1).unwrap());
        assert!(store.is_liked("BV1like", "1").unwrap());
        assert!(!store.is_liked("BV1like", "2").unwrap());

        assert!(store.toggle_like(&p2).unwrap());
        assert_eq!(store.list_playlists().unwrap()[0].track_count, 2);
        assert_eq!(
            store.playlist_tracks(LIKED_PLAYLIST_ID).unwrap(),
            vec![p1.clone(), p2.clone()]
        );

        assert!(!store.toggle_like(&p1).unwrap());
        assert!(!store.is_liked("BV1like", "1").unwrap());
        assert!(store.is_liked("BV1like", "2").unwrap());
        assert_eq!(store.list_playlists().unwrap()[0].track_count, 1);
        assert_eq!(store.playlist_tracks(LIKED_PLAYLIST_ID).unwrap(), vec![p2]);
    }

    #[test]
    fn history_orders_newest_first_deduplicates_and_caps_at_500() {
        let store = LibraryStore::open_in_memory().unwrap();

        let a = make_track("BV1a", "1", "A");
        let b = make_track("BV1b", "2", "B");
        store.record_history(&a).unwrap();
        store.record_history(&b).unwrap();
        store.record_history(&a).unwrap();

        assert_eq!(store.get_history(10).unwrap(), vec![a.clone(), b.clone()]);
        assert_eq!(store.get_history(1).unwrap(), vec![a]);
        assert!(store.get_history(0).unwrap().is_empty());

        for i in 0..550 {
            let track = make_track(&format!("BV{i:04}"), &i.to_string(), &format!("Track {i}"));
            store.record_history(&track).unwrap();
        }

        let all = store.get_history(600).unwrap();
        assert_eq!(all.len(), 500);
        assert_eq!(all[0].id.bvid, "BV0549");
        assert_eq!(all[499].id.bvid, "BV0050");
    }

    #[test]
    fn queue_snapshot_round_trips_and_persists_across_reopen() {
        let dir = TempDir::new("queue-snapshot");
        let db_path = dir.0.join("library.db");

        let store = LibraryStore::open(&db_path).unwrap();
        assert_eq!(store.load_queue_snapshot().unwrap(), None);

        let snap1 = QueueSnapshot {
            items: vec![
                make_track("BV1q1", "11", "First"),
                make_track("BV1q2", "22", "Second"),
            ],
            current_index: Some(1),
            position_ms: 48_500,
            play_mode: PlayMode::Shuffle,
        };
        store.save_queue_snapshot(&snap1).unwrap();
        drop(store);

        let reopened = LibraryStore::open(&db_path).unwrap();
        assert_eq!(reopened.load_queue_snapshot().unwrap(), Some(snap1));

        let snap2 = QueueSnapshot {
            items: vec![],
            current_index: None,
            position_ms: 0,
            play_mode: PlayMode::LoopOne,
        };
        reopened.save_queue_snapshot(&snap2).unwrap();
        assert_eq!(reopened.load_queue_snapshot().unwrap(), Some(snap2));
    }

    #[test]
    fn lyric_offsets_default_to_zero_and_persist_per_bvid_cid() {
        let dir = TempDir::new("lyric-offsets");
        let db_path = dir.0.join("library.db");

        let store = LibraryStore::open(&db_path).unwrap();
        assert_eq!(store.get_lyric_offset("BV1lyr", "1").unwrap(), 0);

        store.set_lyric_offset("BV1lyr", "1", -350).unwrap();
        store.set_lyric_offset("BV1lyr", "2", 1200).unwrap();
        drop(store);

        let reopened = LibraryStore::open(&db_path).unwrap();
        assert_eq!(reopened.get_lyric_offset("BV1lyr", "1").unwrap(), -350);
        assert_eq!(reopened.get_lyric_offset("BV1lyr", "2").unwrap(), 1200);
        assert_eq!(reopened.get_lyric_offset("BV1lyr", "3").unwrap(), 0);

        reopened.set_lyric_offset("BV1lyr", "1", 0).unwrap();
        assert_eq!(reopened.get_lyric_offset("BV1lyr", "1").unwrap(), 0);
    }

    #[test]
    fn playlist_rename_move_and_empty_cid_dedup_work() {
        let store = LibraryStore::open_in_memory().unwrap();
        let pl_a = store.create_playlist("歌单A").unwrap();
        let pl_b = store.create_playlist("歌单B").unwrap();

        // Rename custom playlist works; built-in liked playlist cannot be renamed.
        let renamed = store.rename_playlist(pl_a.id, "工作歌单").unwrap();
        assert_eq!(renamed.name, "工作歌单");
        assert!(store.rename_playlist(LIKED_PLAYLIST_ID, "新名字").is_err());

        // Adding search track (empty cid) then resolved track (same bvid, non-empty cid) deduplicates.
        let t_search = make_track("BV1dup", "", "重复歌曲");
        let t_resolved = make_track("BV1dup", "998877", "重复歌曲");
        assert!(store.add_to_playlist(pl_a.id, &t_search).unwrap());
        assert!(!store.add_to_playlist(pl_a.id, &t_resolved).unwrap());
        assert!(!store.add_to_playlist(pl_a.id, &t_search).unwrap());
        let tracks_a = store.playlist_tracks(pl_a.id).unwrap();
        assert_eq!(tracks_a.len(), 1);
        assert_eq!(tracks_a[0].id.cid, "998877");

        // Move track from pl_a to pl_b.
        assert!(
            store
                .move_track_between_playlists(pl_a.id, pl_b.id, &t_resolved)
                .unwrap()
        );
        assert!(store.playlist_tracks(pl_a.id).unwrap().is_empty());
        assert_eq!(store.playlist_tracks(pl_b.id).unwrap().len(), 1);
    }

    #[test]
    fn saved_collections_toggle_list_and_remove() {
        let store = LibraryStore::open_in_memory().unwrap();
        let col = BiliCollection {
            id: "season:42".into(),
            kind: crate::models::CollectionKind::UgcSeason,
            title: "华语精选合集".into(),
            owner: crate::models::Artist {
                id: Some("1".into()),
                name: "音乐UP".into(),
            },
            cover_url: String::new(),
            tracks: vec![make_track("BV1c1", "11", "曲一")],
        };

        assert!(store.list_saved_collections().unwrap().is_empty());
        assert!(store.toggle_saved_collection(&col).unwrap());
        let listed = store.list_saved_collections().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "season:42");

        // Toggling again removes it.
        assert!(!store.toggle_saved_collection(&col).unwrap());
        assert!(store.list_saved_collections().unwrap().is_empty());

        // Save again and remove explicitly.
        assert!(store.toggle_saved_collection(&col).unwrap());
        assert!(store.remove_saved_collection("season:42").unwrap());
        assert!(store.list_saved_collections().unwrap().is_empty());
    }

    #[test]
    fn listening_stats_aggregates_weekly_all_time_and_annual_tags() {
        let store = LibraryStore::open_in_memory().unwrap();
        let now = 1_800_000_000_000i64;
        let ten_days_ago = now - 10 * 24 * 60 * 60 * 1000;
        let one_day_ago = now - 24 * 60 * 60 * 1000;

        let t1 = make_track("BV1top", "1", "最爱单曲");
        let t2 = make_track("BV1old", "2", "十天前的老歌");

        // 3 recent plays of t1 at 2 AM (深夜)
        for i in 0..3 {
            store
                .record_play_event(&t1, 1_500_000, one_day_ago + i * 1000, 2)
                .unwrap();
        }
        // 4 old plays of t2 (outside 7-day window, but #1 all-time!)
        for i in 0..4 {
            store
                .record_play_event(&t2, 60_000, ten_days_ago + i * 1000, 2)
                .unwrap();
        }

        let stats = store.get_listening_stats(now).unwrap();
        assert_eq!(stats.total_plays, 7);
        assert_eq!(stats.unique_tracks, 2);
        assert_eq!(stats.total_listened_ms, 3 * 1_500_000 + 4 * 60_000);
        // Weekly top should only contain t1 (3 plays)
        assert_eq!(stats.weekly_top.len(), 1);
        assert_eq!(stats.weekly_top[0].track.id, t1.id);
        assert_eq!(stats.weekly_top[0].play_count, 3);
        // All-time top has t2 (4 plays) first, then t1 (3 plays)
        assert_eq!(stats.all_time_top.len(), 2);
        assert_eq!(stats.all_time_top[0].track.id, t2.id);
        assert_eq!(stats.all_time_top[0].play_count, 4);
        assert_eq!(stats.all_time_top[1].track.id, t1.id);
        assert_eq!(stats.all_time_top[1].play_count, 3);
        // Annual tags: 深夜循环派 + 单曲循环死忠粉 + artist fan + 旋律常客 (>1h)
        let labels: Vec<&str> = stats.annual_tags.iter().map(|t| t.label.as_str()).collect();
        assert!(labels.contains(&"深夜循环派"), "tags: {labels:?}");
        assert!(labels.contains(&"单曲循环死忠粉"), "tags: {labels:?}");
        assert!(labels.contains(&"旋律常客"), "tags: {labels:?}");
    }
}
