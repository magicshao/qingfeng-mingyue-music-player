use rusqlite::{params, Connection};
use serde::Serialize;
use std::path::PathBuf;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS tracks (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  volume      TEXT NOT NULL DEFAULT '',
  path        TEXT NOT NULL,
  title       TEXT NOT NULL,
  artist      TEXT NOT NULL DEFAULT '',
  album       TEXT NOT NULL DEFAULT '',
  album_artist TEXT NOT NULL DEFAULT '',
  track_no    INTEGER,
  disc_no     INTEGER,
  duration_ms INTEGER NOT NULL DEFAULT 0,
  sample_rate INTEGER,
  bits        INTEGER,
  format      TEXT NOT NULL DEFAULT '',
  size_bytes  INTEGER,
  mtime       INTEGER,
  cue_index   INTEGER NOT NULL DEFAULT 0,
  cue_start_ms INTEGER NOT NULL DEFAULT 0,
  favorite    INTEGER NOT NULL DEFAULT 0,
  cover_id    TEXT,
  added_at    INTEGER NOT NULL DEFAULT (strftime('%s','now')),
  UNIQUE(volume, path, cue_index)
);
CREATE INDEX IF NOT EXISTS idx_tracks_album ON tracks(album);
CREATE INDEX IF NOT EXISTS idx_tracks_artist ON tracks(artist);

CREATE TABLE IF NOT EXISTS albums (
  id      INTEGER PRIMARY KEY AUTOINCREMENT,
  name    TEXT NOT NULL,
  artist  TEXT NOT NULL DEFAULT '',
  year    INTEGER,
  cover_id TEXT,
  UNIQUE(name, artist)
);

CREATE TABLE IF NOT EXISTS artists (
  id   INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL UNIQUE
);

CREATE TABLE IF NOT EXISTS scan_roots (
  id       INTEGER PRIMARY KEY AUTOINCREMENT,
  path     TEXT NOT NULL UNIQUE,
  added_at INTEGER NOT NULL DEFAULT (strftime('%s','now'))
);

CREATE TABLE IF NOT EXISTS settings (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

-- 歌单：有序的曲目 id，曲库删行时一并清掉，避免留下指向空处的条目
CREATE TABLE IF NOT EXISTS playlist (
  list_id  INTEGER NOT NULL DEFAULT 1,
  track_id INTEGER NOT NULL,
  pos      INTEGER NOT NULL,
  PRIMARY KEY(list_id, track_id)
);

-- 从曲库移除后的忽略规则：重扫同一目录时跳过，用户主动再添加同路径时清掉
CREATE TABLE IF NOT EXISTS ignored_tracks (
  path      TEXT NOT NULL,
  cue_index INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(path, cue_index)
);
CREATE TABLE IF NOT EXISTS ignored_dirs (
  path TEXT PRIMARY KEY
);

-- 用户自建的收藏夹：名字自定，里面的曲子按 pos 排
CREATE TABLE IF NOT EXISTS collections (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  name       TEXT NOT NULL UNIQUE,
  created_at INTEGER NOT NULL DEFAULT (strftime('%s','now'))
);
CREATE TABLE IF NOT EXISTS collection_tracks (
  collection_id INTEGER NOT NULL,
  track_id      INTEGER NOT NULL,
  pos           INTEGER NOT NULL,
  PRIMARY KEY(collection_id, track_id)
);
"#;

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: i64,
    pub format: String,
    pub path: String,
    pub track_no: Option<i64>,
    /// 整轨镜像 + cue 分轨时，这首在本文件内的起始毫秒；普通文件为 0
    pub cue_start_ms: i64,
    /// cue 内的第几轨，普通文件为 0；与 path 一起构成唯一键
    pub cue_index: i64,
    /// 收藏：只由用户点红心写入，重扫曲库不动它
    pub favorite: bool,
    #[serde(skip)]
    pub size_bytes: Option<i64>,
    #[serde(skip)]
    pub mtime: Option<i64>,
}

pub fn db_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base).join("MusicPlayer").join("library.db")
}

pub fn open() -> rusqlite::Result<Connection> {
    let path = db_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.execute_batch(SCHEMA)?;
    migrate_cue(&conn)?;
    migrate_favorite(&conn)?;
    Ok(conn)
}

/// 收藏列是后加的，老库补一列，默认全部未收藏
fn migrate_favorite(conn: &Connection) -> rusqlite::Result<()> {
    let has: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('tracks') WHERE name = 'favorite'",
        [],
        |r| r.get(0),
    )?;
    if has == 0 {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN favorite INTEGER NOT NULL DEFAULT 0")?;
    }
    Ok(())
}

/// 老库没有 cue_start_ms：重建 tracks 表并沿用旧行，之后再补建索引
fn migrate_cue(conn: &Connection) -> rusqlite::Result<()> {
    let has_start: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('tracks') WHERE name = 'cue_start_ms'",
        [],
        |r| r.get(0),
    )?;
    if has_start == 0 {
        conn.execute_batch(
            "ALTER TABLE tracks ADD COLUMN cue_start_ms INTEGER NOT NULL DEFAULT 0",
        )?;
    }
    // 分轨靠 cue_index 区分（null 在 SQLite 唯一约束里互不冲突，所以必须 NOT NULL）
    let nullable: i64 = conn
        .query_row(
            "SELECT notnull FROM pragma_table_info('tracks') WHERE name = 'cue_index'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if nullable != 0 {
        return Ok(());
    }
    conn.execute_batch(
        r#"
BEGIN;
-- 早期分轨记录没有 cue_index，重扫时会重建，先清掉避免唯一键冲突
DELETE FROM tracks WHERE cue_start_ms > 0 AND cue_index IS NULL;
CREATE TABLE tracks_new (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  volume      TEXT NOT NULL DEFAULT '',
  path        TEXT NOT NULL,
  title       TEXT NOT NULL,
  artist      TEXT NOT NULL DEFAULT '',
  album       TEXT NOT NULL DEFAULT '',
  album_artist TEXT NOT NULL DEFAULT '',
  track_no    INTEGER,
  disc_no     INTEGER,
  duration_ms INTEGER NOT NULL DEFAULT 0,
  sample_rate INTEGER,
  bits        INTEGER,
  format      TEXT NOT NULL DEFAULT '',
  size_bytes  INTEGER,
  mtime       INTEGER,
  cue_index   INTEGER NOT NULL DEFAULT 0,
  cue_start_ms INTEGER NOT NULL DEFAULT 0,
  cover_id    TEXT,
  added_at    INTEGER NOT NULL DEFAULT (strftime('%s','now')),
  UNIQUE(volume, path, cue_index)
);
INSERT INTO tracks_new
  (id, volume, path, title, artist, album, album_artist, track_no, disc_no,
   duration_ms, sample_rate, bits, format, size_bytes, mtime, cue_index, cue_start_ms, cover_id, added_at)
SELECT
   id, volume, path, title, artist, album, album_artist, track_no, disc_no,
   duration_ms, sample_rate, bits, format, size_bytes, mtime,
   COALESCE(cue_index, 0), COALESCE(cue_start_ms, 0), cover_id, added_at
FROM tracks;
DROP TABLE tracks;
ALTER TABLE tracks_new RENAME TO tracks;
CREATE INDEX IF NOT EXISTS idx_tracks_album ON tracks(album);
CREATE INDEX IF NOT EXISTS idx_tracks_artist ON tracks(artist);
COMMIT;
"#,
    )
}

/// 重扫时整行更新标签，但 favorite 不在这条语句里，用户点过的红心不会被冲掉
pub fn insert_track(conn: &Connection, t: &Track) -> rusqlite::Result<bool> {
    conn.execute(
        "INSERT INTO tracks
           (path, title, artist, album, track_no, duration_ms, format, size_bytes, mtime,
            cue_index, cue_start_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(volume, path, cue_index) DO UPDATE SET
           title = excluded.title,
           artist = excluded.artist,
           album = excluded.album,
           track_no = excluded.track_no,
           duration_ms = excluded.duration_ms,
           format = excluded.format,
           size_bytes = excluded.size_bytes,
           mtime = excluded.mtime,
           cue_start_ms = excluded.cue_start_ms",
        params![
            t.path,
            t.title,
            t.artist,
            t.album,
            t.track_no,
            t.duration_ms,
            t.format,
            t.size_bytes,
            t.mtime,
            t.cue_index,
            t.cue_start_ms
        ],
    )?;
    Ok(conn.changes() > 0)
}

/// 分轨入库后，把同一文件那条"整轨"记录删掉，避免列表里出现重复的一整张
pub fn drop_base_row(conn: &Connection, path: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM tracks WHERE path = ?1 AND cue_index = 0",
        [path],
    )?;
    Ok(())
}

pub fn existing_index(
    conn: &Connection,
) -> rusqlite::Result<std::collections::HashMap<String, (i64, i64)>> {
    let mut stmt = conn.prepare("SELECT path, cue_index, mtime, size_bytes FROM tracks")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            format!("{}#{}", r.get::<_, String>(0)?, r.get::<_, i64>(1)?),
            (
                r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                r.get::<_, Option<i64>>(3)?.unwrap_or(0),
            ),
        ))
    })?;
    let mut map = std::collections::HashMap::new();
    for row in rows {
        let (key, meta) = row?;
        map.insert(key, meta);
    }
    Ok(map)
}

pub fn list_tracks(conn: &Connection) -> rusqlite::Result<Vec<Track>> {
    let mut stmt = conn.prepare(
        "SELECT id, title, artist, album, duration_ms, format, path, track_no, cue_start_ms, cue_index, favorite
         FROM tracks ORDER BY album, disc_no, track_no, title",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Track {
            id: r.get(0)?,
            title: r.get(1)?,
            artist: r.get(2)?,
            album: r.get(3)?,
            duration_ms: r.get(4)?,
            format: r.get(5)?,
            path: r.get(6)?,
            track_no: r.get(7)?,
            cue_start_ms: r.get(8)?,
            cue_index: r.get(9)?,
            favorite: r.get::<_, i64>(10)? != 0,
            size_bytes: None,
            mtime: None,
        })
    })?;
    rows.collect()
}

/// 红心开合：只改这一行的 favorite，别的列一律不动
pub fn set_favorite(conn: &Connection, id: i64, favorite: bool) -> rusqlite::Result<bool> {
    conn.execute(
        "UPDATE tracks SET favorite = ?2 WHERE id = ?1",
        params![id, if favorite { 1 } else { 0 }],
    )?;
    Ok(conn.changes() > 0)
}

pub fn add_root(conn: &Connection, path: &str) -> rusqlite::Result<()> {
    conn.execute("INSERT OR IGNORE INTO scan_roots (path) VALUES (?1)", [path])?;
    Ok(())
}

pub fn list_roots(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT path FROM scan_roots ORDER BY path")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    rows.collect()
}

pub fn count_tracks(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
}

// ---------- 设置项（键值对） ----------

pub fn get_setting(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
        .ok()
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

// ---------- 按范围清除（专辑 / 歌手 / 目录 / 整个曲库）----------

/// 挑出这个范围里的索引行 id。values 传空等于「全部」
pub fn ids_by_scope(conn: &Connection, scope: &str, values: &[String]) -> rusqlite::Result<Vec<i64>> {
    let mut out = Vec::new();
    match scope {
        "album" | "artist" => {
            let (col, unknown) = if scope == "album" {
                ("album", "未知专辑")
            } else {
                ("artist", "未知歌手")
            };
            let sql = format!(
                "SELECT id FROM tracks WHERE COALESCE(NULLIF({col}, ''), '{unknown}') = ?1"
            );
            let mut stmt = conn.prepare(&sql)?;
            for v in values {
                let rows = stmt.query_map([v], |r| r.get::<_, i64>(0))?;
                for id in rows {
                    out.push(id?);
                }
            }
        }
        "root" => {
            let mut stmt = conn.prepare("SELECT id, path FROM tracks")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, p) = row?;
                if values.iter().any(|v| p == *v || under(&p, v)) {
                    out.push(id);
                }
            }
        }
        _ => {
            let mut stmt = conn.prepare("SELECT id FROM tracks")?;
            let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
            for id in rows {
                out.push(id?);
            }
        }
    }
    Ok(out)
}

/// 摘掉这些曲库根：记一条目录级忽略规则，再把根从列表里去掉。
/// 下次用户主动把同一个目录加回来，`clear_ignored` 会把这条规则清掉，曲目自然回来
pub fn forget_roots(conn: &Connection, roots: &[String]) -> rusqlite::Result<()> {
    for r in roots {
        conn.execute("INSERT OR IGNORE INTO ignored_dirs (path) VALUES (?1)", [r])?;
        conn.execute("DELETE FROM scan_roots WHERE path = ?1", [r])?;
    }
    Ok(())
}

pub fn restore_roots(conn: &Connection, roots: &[String]) -> rusqlite::Result<()> {
    for r in roots {
        conn.execute("INSERT OR IGNORE INTO scan_roots (path) VALUES (?1)", [r])?;
        conn.execute("DELETE FROM ignored_dirs WHERE path = ?1", [r])?;
    }
    Ok(())
}

// ---------- 歌单 ----------

pub const DEFAULT_LIST: i64 = 1;

pub fn playlist_ids(conn: &Connection) -> rusqlite::Result<Vec<i64>> {
    let mut stmt = conn.prepare("SELECT track_id FROM playlist WHERE list_id = ?1 ORDER BY pos")?;
    let rows = stmt.query_map([DEFAULT_LIST], |r| r.get::<_, i64>(0))?;
    rows.collect()
}

/// 追加到队尾；已经在歌单里的不重复加，返回真正加进去的条数
pub fn playlist_add(conn: &Connection, ids: &[i64]) -> rusqlite::Result<usize> {
    let mut added = 0;
    for id in ids {
        let exists: i64 = conn.query_row("SELECT COUNT(*) FROM tracks WHERE id = ?1", [id], |r| r.get(0))?;
        if exists == 0 {
            continue;
        }
        added += conn.execute(
            "INSERT OR IGNORE INTO playlist (list_id, track_id, pos)
             VALUES (?1, ?2, (SELECT COALESCE(MAX(pos), 0) + 1 FROM playlist WHERE list_id = ?1))",
            params![DEFAULT_LIST, id],
        )?;
    }
    Ok(added)
}

// ---------- 用户自建的收藏夹 ----------

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Collection {
    pub id: i64,
    pub name: String,
    pub count: i64,
}

pub fn list_collections(conn: &Connection) -> rusqlite::Result<Vec<Collection>> {
    let mut stmt = conn.prepare(
        "SELECT c.id, c.name, COUNT(t.track_id)
         FROM collections c LEFT JOIN collection_tracks t ON t.collection_id = c.id
         GROUP BY c.id ORDER BY c.id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Collection {
            id: r.get(0)?,
            name: r.get(1)?,
            count: r.get(2)?,
        })
    })?;
    rows.collect()
}

/// 建一个收藏夹；同名就沿用已有的那个（按名字去重，别让用户建出两个"深夜"）
pub fn create_collection(conn: &Connection, name: &str) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT OR IGNORE INTO collections (name) VALUES (?1)",
        [name],
    )?;
    conn.query_row("SELECT id FROM collections WHERE name = ?1", [name], |r| r.get(0))
}

/// 删一个收藏夹：把名字和里面的曲子一起交出去，留着给撤销用
pub fn delete_collection(conn: &Connection, id: i64) -> rusqlite::Result<(String, Vec<i64>)> {
    let name: String = conn.query_row("SELECT name FROM collections WHERE id = ?1", [id], |r| r.get(0))?;
    let ids = collection_ids(conn, id)?;
    conn.execute("DELETE FROM collection_tracks WHERE collection_id = ?1", [id])?;
    conn.execute("DELETE FROM collections WHERE id = ?1", [id])?;
    Ok((name, ids))
}

pub fn collection_ids(conn: &Connection, id: i64) -> rusqlite::Result<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT track_id FROM collection_tracks WHERE collection_id = ?1 ORDER BY pos",
    )?;
    let rows = stmt.query_map([id], |r| r.get::<_, i64>(0))?;
    rows.collect()
}

pub fn collection_add(conn: &Connection, id: i64, ids: &[i64]) -> rusqlite::Result<usize> {
    let mut added = 0;
    for tid in ids {
        let exists: i64 = conn.query_row("SELECT COUNT(*) FROM tracks WHERE id = ?1", [tid], |r| r.get(0))?;
        if exists == 0 {
            continue;
        }
        added += conn.execute(
            "INSERT OR IGNORE INTO collection_tracks (collection_id, track_id, pos)
             VALUES (?1, ?2, (SELECT COALESCE(MAX(pos), 0) + 1 FROM collection_tracks WHERE collection_id = ?1))",
            params![id, tid],
        )?;
    }
    Ok(added)
}

/// 收藏夹内拖拽排序：把新顺序整体写回 pos，比逐个挪位省事也不容易出错
pub fn collection_reorder(conn: &Connection, id: i64, ids: &[i64]) -> rusqlite::Result<()> {
    for (pos, tid) in ids.iter().enumerate() {
        conn.execute(
            "UPDATE collection_tracks SET pos = ?3 WHERE collection_id = ?1 AND track_id = ?2",
            params![id, tid, pos as i64 + 1],
        )?;
    }
    Ok(())
}

pub fn collection_remove(conn: &Connection, id: i64, ids: &[i64]) -> rusqlite::Result<usize> {
    let mut removed = 0;
    for tid in ids {
        removed += conn.execute(
            "DELETE FROM collection_tracks WHERE collection_id = ?1 AND track_id = ?2",
            params![id, tid],
        )?;
    }
    Ok(removed)
}

/// 撤销删收藏夹：按名字重建，再把曲子按原顺序塞回去
pub fn restore_collection(conn: &Connection, name: &str, ids: &[i64]) -> rusqlite::Result<i64> {
    conn.execute("INSERT OR IGNORE INTO collections (name) VALUES (?1)", [name])?;
    let id: i64 = conn.query_row("SELECT id FROM collections WHERE name = ?1", [name], |r| r.get(0))?;
    for (pos, tid) in ids.iter().enumerate() {
        conn.execute(
            "INSERT OR IGNORE INTO collection_tracks (collection_id, track_id, pos) VALUES (?1, ?2, ?3)",
            params![id, tid, pos as i64 + 1],
        )?;
    }
    Ok(id)
}

pub fn playlist_remove(conn: &Connection, ids: &[i64]) -> rusqlite::Result<usize> {    let mut removed = 0;
    for id in ids {
        removed += conn.execute(
            "DELETE FROM playlist WHERE list_id = ?1 AND track_id = ?2",
            params![DEFAULT_LIST, id],
        )?;
    }
    Ok(removed)
}

pub fn playlist_clear(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM playlist WHERE list_id = ?1", [DEFAULT_LIST])
}

/// 撤销用：按给定顺序整份覆盖，pos 从 1 重排
pub fn playlist_replace(conn: &Connection, ids: &[i64]) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM playlist WHERE list_id = ?1", [DEFAULT_LIST])?;
    for (i, id) in ids.iter().enumerate() {
        conn.execute(
            "INSERT OR IGNORE INTO playlist (list_id, track_id, pos) VALUES (?1, ?2, ?3)",
            params![DEFAULT_LIST, id, (i + 1) as i64],
        )?;
    }
    Ok(())
}

// ---------- 移除出曲库 ----------

/// 一行完整记录：删之前整行留一份，撤销时按原 id 插回去
#[derive(Clone)]
pub struct StoredTrack {
    pub id: i64,
    pub volume: String,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub track_no: Option<i64>,
    pub disc_no: Option<i64>,
    pub duration_ms: i64,
    pub sample_rate: Option<i64>,
    pub bits: Option<i64>,
    pub format: String,
    pub size_bytes: Option<i64>,
    pub mtime: Option<i64>,
    pub cue_index: i64,
    pub cue_start_ms: i64,
    pub favorite: i64,
    pub cover_id: Option<String>,
    pub added_at: i64,
}

pub fn stored_by_ids(conn: &Connection, ids: &[i64]) -> rusqlite::Result<Vec<StoredTrack>> {
    let mut stmt = conn.prepare(
        "SELECT id, volume, path, title, artist, album, album_artist, track_no, disc_no,
                duration_ms, sample_rate, bits, format, size_bytes, mtime, cue_index,
                cue_start_ms, favorite, cover_id, added_at
         FROM tracks WHERE id = ?1",
    )?;
    let mut out = Vec::new();
    for id in ids {
        let row = stmt.query_row([id], |r| {
            Ok(StoredTrack {
                id: r.get(0)?,
                volume: r.get(1)?,
                path: r.get(2)?,
                title: r.get(3)?,
                artist: r.get(4)?,
                album: r.get(5)?,
                album_artist: r.get(6)?,
                track_no: r.get(7)?,
                disc_no: r.get(8)?,
                duration_ms: r.get(9)?,
                sample_rate: r.get(10)?,
                bits: r.get(11)?,
                format: r.get(12)?,
                size_bytes: r.get(13)?,
                mtime: r.get(14)?,
                cue_index: r.get(15)?,
                cue_start_ms: r.get(16)?,
                favorite: r.get(17)?,
                cover_id: r.get(18)?,
                added_at: r.get(19)?,
            })
        });
        if let Ok(row) = row {
            out.push(row);
        }
    }
    Ok(out)
}

/// 只删索引：记忽略规则、清掉歌单里指向它的条目、删掉这一行；文件一个字节都不动
pub fn remove_rows(conn: &Connection, rows: &[StoredTrack]) -> rusqlite::Result<()> {
    for r in rows {
        conn.execute(
            "INSERT OR IGNORE INTO ignored_tracks (path, cue_index) VALUES (?1, ?2)",
            params![r.path, r.cue_index],
        )?;
        conn.execute(
            "DELETE FROM playlist WHERE track_id = ?1",
            [r.id],
        )?;
        conn.execute(
            "DELETE FROM collection_tracks WHERE track_id = ?1",
            [r.id],
        )?;
        conn.execute("DELETE FROM tracks WHERE id = ?1", [r.id])?;
    }
    Ok(())
}

/// 撤销：按原 id 插回，并把这两条忽略规则去掉，否则重扫还是不认它
pub fn restore_rows(conn: &Connection, rows: &[StoredTrack]) -> rusqlite::Result<usize> {
    let mut back = 0;
    for r in rows {
        back += conn.execute(
            "INSERT OR IGNORE INTO tracks
               (id, volume, path, title, artist, album, album_artist, track_no, disc_no,
                duration_ms, sample_rate, bits, format, size_bytes, mtime, cue_index,
                cue_start_ms, favorite, cover_id, added_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                     ?16, ?17, ?18, ?19, ?20)",
            params![
                r.id, r.volume, r.path, r.title, r.artist, r.album, r.album_artist, r.track_no,
                r.disc_no, r.duration_ms, r.sample_rate, r.bits, r.format, r.size_bytes, r.mtime,
                r.cue_index, r.cue_start_ms, r.favorite, r.cover_id, r.added_at
            ],
        )?;
        conn.execute(
            "DELETE FROM ignored_tracks WHERE path = ?1 AND cue_index = ?2",
            params![r.path, r.cue_index],
        )?;
    }
    Ok(back)
}

// ---------- 忽略规则 ----------

#[derive(Default)]
pub struct Ignored {
    tracks: std::collections::HashSet<(String, i64)>,
    dirs: Vec<String>,
}

fn under(path: &str, dir: &str) -> bool {
    let d = dir.trim_end_matches(['\\', '/']);
    if d.is_empty() {
        return false;
    }
    match path.get(..d.len()) {
        Some(head) if head.eq_ignore_ascii_case(d) => {
            matches!(path.as_bytes().get(d.len()), Some(b'\\') | Some(b'/'))
        }
        _ => false,
    }
}

impl Ignored {
    /// cue 分轨与整轨共用同一个文件路径，所以必须带 cue_index 判断，
    /// 否则从曲库里移掉其中一轨会把整张镜像一起带走
    pub fn blocks(&self, path: &str, cue_index: i64) -> bool {
        if self.tracks.contains(&(path.to_string(), cue_index)) {
            return true;
        }
        self.dirs.iter().any(|d| under(path, d))
    }
}

pub fn ignored(conn: &Connection) -> rusqlite::Result<Ignored> {
    let mut out = Ignored::default();
    let mut stmt = conn.prepare("SELECT path, cue_index FROM ignored_tracks")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
    for row in rows {
        out.tracks.insert(row?);
    }
    let mut stmt = conn.prepare("SELECT path FROM ignored_dirs")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    for row in rows {
        out.dirs.push(row?);
    }
    Ok(out)
}

/// 用户主动再添加这个路径（文件或目录）时把忽略规则清掉，否则点了"添加"却被静默跳过
pub fn clear_ignored(conn: &Connection, path: &str) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM ignored_tracks WHERE path = ?1", [path])?;
    conn.execute("DELETE FROM ignored_dirs WHERE path = ?1", [path])?;

    // 加的是子树里的一首：只清命中的那条；加的是目录：把覆盖它的规则和它下面的规则一起清
    let mut stmt = conn.prepare("SELECT path FROM ignored_dirs")?;
    let dirs: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for d in dirs {
        if under(path, &d) {
            conn.execute("DELETE FROM ignored_dirs WHERE path = ?1", [d])?;
        }
    }

    let mut stmt = conn.prepare("SELECT path FROM ignored_tracks")?;
    let files: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for f in files {
        if under(&f, path) {
            conn.execute("DELETE FROM ignored_tracks WHERE path = ?1", [f])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn
    }

    fn seed(conn: &Connection, path: &str, cue_index: i64) -> i64 {
        let t = Track {
            id: 0,
            title: path.to_string(),
            artist: String::new(),
            album: String::new(),
            duration_ms: 1000,
            format: "FLAC".into(),
            path: path.to_string(),
            track_no: None,
            cue_start_ms: 0,
            cue_index,
            favorite: false,
            size_bytes: Some(1),
            mtime: Some(1),
        };
        insert_track(conn, &t).unwrap();
        conn.query_row(
            "SELECT id FROM tracks WHERE path = ?1 AND cue_index = ?2",
            params![path, cue_index],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn playlist_keeps_order_and_ignores_dupes() {
        let conn = mem();
        let a = seed(&conn, "A.flac", 0);
        let b = seed(&conn, "B.flac", 0);
        assert_eq!(playlist_add(&conn, &[b, a, b]).unwrap(), 2);
        assert_eq!(playlist_ids(&conn).unwrap(), vec![b, a]);
        assert_eq!(playlist_remove(&conn, &[b]).unwrap(), 1);
        assert_eq!(playlist_ids(&conn).unwrap(), vec![a]);
        playlist_replace(&conn, &[b, a]).unwrap();
        assert_eq!(playlist_ids(&conn).unwrap(), vec![b, a]);
        assert_eq!(playlist_clear(&conn).unwrap(), 2);
        assert!(playlist_ids(&conn).unwrap().is_empty());
    }

    #[test]
    fn remove_keeps_file_and_restore_brings_row_back() {
        let conn = mem();
        let a = seed(&conn, "A.flac", 0);
        seed(&conn, "B.flac", 0);
        playlist_add(&conn, &[a]).unwrap();

        let rows = stored_by_ids(&conn, &[a]).unwrap();
        remove_rows(&conn, &rows).unwrap();
        assert_eq!(count_tracks(&conn).unwrap(), 1, "只掉索引里的那一行");
        assert!(playlist_ids(&conn).unwrap().is_empty(), "歌单里指向它的条目要一起清掉");
        assert!(ignored(&conn).unwrap().blocks("A.flac", 0));

        restore_rows(&conn, &rows).unwrap();
        assert_eq!(count_tracks(&conn).unwrap(), 2);
        assert!(!ignored(&conn).unwrap().blocks("A.flac", 0), "撤销后忽略规则要撤掉，否则加不回来");
        assert_eq!(
            conn.query_row("SELECT favorite FROM tracks WHERE id = ?1", [a], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn cue_index_isolates_single_track_removal() {
        let conn = mem();
        seed(&conn, "album.ape", 1);
        let two = seed(&conn, "album.ape", 2);
        let rows = stored_by_ids(&conn, &[two]).unwrap();
        remove_rows(&conn, &rows).unwrap();
        let ign = ignored(&conn).unwrap();
        assert!(ign.blocks("album.ape", 2));
        assert!(!ign.blocks("album.ape", 1), "移掉一轨不能把整张镜像一起带走");
        assert!(!ign.blocks("album.ape", 0));
    }

    #[test]
    fn ignored_dir_covers_subtree_and_clears_on_readd() {
        let conn = mem();
        conn.execute("INSERT INTO ignored_dirs (path) VALUES ('Y:\\music\\Adele')", [])
            .unwrap();
        let ign = ignored(&conn).unwrap();
        assert!(ign.blocks("Y:\\music\\Adele\\19\\Track.flac", 0));
        assert!(!ign.blocks("Y:\\music\\Adele2\\Track.flac", 0));

        clear_ignored(&conn, "Y:\\music\\Adele").unwrap();
        assert!(!ignored(&conn).unwrap().blocks("Y:\\music\\Adele\\19\\Track.flac", 0));
    }

    #[test]
    fn collection_create_add_delete_restore() {
        let conn = mem();
        let a = seed(&conn, "A.flac", 0);
        let b = seed(&conn, "B.flac", 0);
        let cid = create_collection(&conn, "深夜").unwrap();
        assert_eq!(create_collection(&conn, "深夜").unwrap(), cid, "同名沿用一个，不重复建");
        assert_eq!(collection_add(&conn, cid, &[b, a, b]).unwrap(), 2, "重复加同一首只算一次");
        assert_eq!(collection_ids(&conn, cid).unwrap(), vec![b, a]);
        let list = list_collections(&conn).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].count, 2);

        // 从曲库移除一首，收藏里的引用要跟着消失
        let rows = stored_by_ids(&conn, &[a]).unwrap();
        remove_rows(&conn, &rows).unwrap();
        assert_eq!(collection_ids(&conn, cid).unwrap(), vec![b]);

        let (name, ids) = delete_collection(&conn, cid).unwrap();
        assert_eq!(name, "深夜");
        assert!(list_collections(&conn).unwrap().is_empty());
        let back = restore_collection(&conn, &name, &ids).unwrap();
        assert_eq!(collection_ids(&conn, back).unwrap(), ids);
    }

    #[test]
    fn settings_roundtrip() {
        let conn = mem();
        assert_eq!(get_setting(&conn, "cache_limit_mb"), None);
        set_setting(&conn, "cache_limit_mb", "6144").unwrap();
        assert_eq!(get_setting(&conn, "cache_limit_mb").as_deref(), Some("6144"));
        set_setting(&conn, "cache_limit_mb", "1024").unwrap();
        assert_eq!(get_setting(&conn, "cache_limit_mb").as_deref(), Some("1024"));
    }

    #[test]
    fn scope_picks_whole_album_and_root_subtree() {
        let conn = mem();
        seed(&conn, "Y:\\m\\A\\01.flac", 0);
        seed(&conn, "Y:\\m\\A\\02.flac", 0);
        seed(&conn, "Y:\\m\\B\\03.flac", 0);
        conn.execute("UPDATE tracks SET album = '专辑甲' WHERE path LIKE 'Y:\\m\\A\\%'", [])
            .unwrap();
        add_root(&conn, "Y:\\m\\A").unwrap();
        add_root(&conn, "Y:\\m\\B").unwrap();

        let ids = ids_by_scope(&conn, "album", &["专辑甲".to_string()]).unwrap();
        assert_eq!(ids.len(), 2);

        let ids = ids_by_scope(&conn, "root", &["Y:\\m\\A".to_string()]).unwrap();
        assert_eq!(ids.len(), 2, "目录范围只管这棵子树");

        let rows = stored_by_ids(&conn, &ids).unwrap();
        remove_rows(&conn, &rows).unwrap();
        forget_roots(&conn, &["Y:\\m\\A".to_string()]).unwrap();
        assert_eq!(count_tracks(&conn).unwrap(), 1);
        assert_eq!(list_roots(&conn).unwrap(), vec!["Y:\\m\\B".to_string()]);
        assert!(ignored(&conn).unwrap().blocks("Y:\\m\\A\\01.flac", 0));

        restore_rows(&conn, &rows).unwrap();
        restore_roots(&conn, &["Y:\\m\\A".to_string()]).unwrap();
        assert_eq!(count_tracks(&conn).unwrap(), 3);
        assert!(list_roots(&conn).unwrap().contains(&"Y:\\m\\A".to_string()));
        assert!(!ignored(&conn).unwrap().blocks("Y:\\m\\A\\01.flac", 0));
    }
}
