use crate::db::{self, Track};
use rayon::prelude::*;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use walkdir::WalkDir;

const AUDIO_EXT: [&str; 10] = [
    "wav", "aiff", "aif", "flac", "m4a", "ape", "mp3", "ogg", "dsf", "dff",
];

#[derive(Debug, Default)]
pub struct ScanSummary {
    pub added: usize,
    pub skipped: usize,
    pub failed: usize,
}

fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXT.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn is_cue(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("cue"))
        .unwrap_or(false)
}

fn file_meta(path: &Path) -> (i64, i64) {
    match std::fs::metadata(path) {
        Ok(m) => {
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            (m.len() as i64, mtime)
        }
        Err(_) => (0, 0),
    }
}

fn read_meta(path: &Path) -> (String, String, String, Option<i64>, i64) {
    let fallback_title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("未命名")
        .to_string();

    let tagged = match lofty::read_from_path(path) {
        Ok(t) => t,
        Err(_) => return (fallback_title, String::new(), String::new(), None, 0),
    };

    use lofty::prelude::{Accessor, AudioFile, TaggedFileExt};
    let props = tagged.properties();
    let duration_ms = props.duration().as_millis() as i64;

    let tag = tagged.primary_tag();
    let title = tag
        .and_then(|t| t.title())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .unwrap_or(fallback_title);
    let artist = tag
        .and_then(|t| t.artist())
        .map(|s| s.to_string())
        .unwrap_or_default();
    let album = tag
        .and_then(|t| t.album())
        .map(|s| s.to_string())
        .unwrap_or_default();
    let track_no = tag.and_then(|t| t.track()).map(|n| n as i64);

    (title, artist, album, track_no, duration_ms)
}

fn decode_cue_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => {
            let (text, _, _) = encoding_rs::GB18030.decode(bytes);
            text.to_string()
        }
    }
}

struct CueEntry {
    no: i64,
    title: String,
    performer: String,
    start_ms: i64,
}

struct CueSheet {
    audio: PathBuf,
    album: String,
    performer: String,
    entries: Vec<CueEntry>,
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches('"').trim().to_string()
}

fn parse_time(s: &str) -> Option<i64> {
    // MM:SS:FF，FF 为 1/75 秒
    let mut parts = s.trim().split(':');
    let m: i64 = parts.next()?.trim().parse().ok()?;
    let sec: i64 = parts.next()?.trim().parse().ok()?;
    let f: i64 = parts.next().unwrap_or("0").trim().parse().ok()?;
    Some(m * 60_000 + sec * 1000 + f * 1000 / 75)
}

fn parse_cue(path: &Path) -> Option<CueSheet> {
    let bytes = std::fs::read(path).ok()?;
    let text = decode_cue_text(&bytes);
    let dir = path.parent()?;

    let mut file_name = String::new();
    let mut album = String::new();
    let mut album_performer = String::new();
    let mut entries: Vec<CueEntry> = Vec::new();
    let mut cur: Option<CueEntry> = None;

    for raw in text.lines() {
        let line = raw.trim();
        let upper = line.to_ascii_uppercase();
        if upper.strip_prefix("FILE ").is_some() {
            if file_name.is_empty() {
                // 保留原始大小写，只取第一个引号段
                let orig = &line[5..];
                file_name = unquote(orig.split(" WAVE").next().unwrap_or(orig));
            }
            continue;
        }
        if upper.starts_with("TRACK ") {
            if let Some(e) = cur.take() {
                if e.start_ms >= 0 {
                    entries.push(e);
                }
            }
            let no = upper[6..]
                .split_whitespace()
                .next()
                .and_then(|n| n.parse::<i64>().ok())
                .unwrap_or(0);
            cur = Some(CueEntry {
                no,
                title: String::new(),
                performer: String::new(),
                start_ms: -1,
            });
            continue;
        }
        if upper.starts_with("INDEX 01") {
            if let Some(e) = cur.as_mut() {
                if let Some(ms) = parse_time(line[8..].trim()) {
                    e.start_ms = ms;
                }
            }
            continue;
        }
        if let Some(v) = upper.strip_prefix("TITLE ") {
            let val = unquote(&line[line.len() - v.len()..]);
            match cur.as_mut() {
                Some(e) => e.title = val,
                None => album = val,
            }
            continue;
        }
        if let Some(v) = upper.strip_prefix("PERFORMER ") {
            let val = unquote(&line[line.len() - v.len()..]);
            match cur.as_mut() {
                Some(e) => e.performer = val,
                None => album_performer = val,
            }
        }
    }
    if let Some(e) = cur.take() {
        if e.start_ms >= 0 {
            entries.push(e);
        }
    }
    if entries.is_empty() {
        return None;
    }

    let mut audio = dir.join(&file_name);
    if !audio.exists() {
        // cue 里的 FILE 名与磁盘不一致时，按同目录同名的音频文件兜底
        let stem = Path::new(&file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let found = std::fs::read_dir(dir).ok()?.filter_map(|e| e.ok()).find_map(|e| {
            let p = e.path();
            if is_audio(&p)
                && p.file_stem().and_then(|s| s.to_str()).map(|s| s == stem).unwrap_or(false)
            {
                Some(p)
            } else {
                None
            }
        });
        audio = found?;
    }

    entries.sort_by_key(|e| e.start_ms);
    Some(CueSheet {
        audio,
        album: if album.is_empty() { String::new() } else { album },
        performer: album_performer,
        entries,
    })
}

fn track_from_audio(path: &Path, size: i64, mtime: i64) -> Track {
    let (title, artist, album, track_no, duration_ms) = read_meta(path);
    let format = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_uppercase())
        .unwrap_or_default();
    Track {
        id: 0,
        title,
        artist,
        album,
        duration_ms,
        format,
        path: path.to_string_lossy().to_string(),
        track_no,
        cue_start_ms: 0,
        cue_index: 0,
        favorite: false,
        size_bytes: Some(size),
        mtime: Some(mtime),
    }
}

/// 默认往下走 7 层子文件夹（被扫/被拖进来的那个目录自身不算一层）：
/// 根/合集/歌手/专辑/CD1/子目录/文件 这类结构都覆盖，再深基本是备份，
/// 而且层数越深，拖一个目录进来要读的目录就越多，入库体感会明显变慢
pub const DEFAULT_DEPTH: usize = 7;

pub fn scan_dir<F>(conn: &mut Connection, root: &Path, depth: usize, mut progress: F) -> ScanSummary
where
    F: FnMut(usize, usize) + Send,
{
    let mut summary = ScanSummary::default();
    // 被"移除出曲库"过的文件/目录在这一轮里跳过，别让重扫把用户删掉的条目又搬回来
    let ign = db::ignored(conn).unwrap_or_default();

    let mut cues: Vec<PathBuf> = Vec::new();
    let mut candidates: Vec<(PathBuf, i64, i64)> = Vec::new();
    // depth 是子文件夹层数，WalkDir 里根自身算第 0 层，所以要 +1
    for entry in WalkDir::new(root)
        .max_depth(depth.saturating_add(1))
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let key = entry.path().to_string_lossy().to_string();
        if ign.blocks(&key, 0) {
            continue;
        }
        if is_cue(entry.path()) {
            cues.push(entry.path().to_path_buf());
        } else if is_audio(entry.path()) {
            let (size, mtime) = file_meta(entry.path());
            candidates.push((entry.path().to_path_buf(), size, mtime));
        }
    }

    // cue 分轨：整轨镜像按 INDEX 01 拆成多首，被 cue 引用的镜像本身不再单独入库
    let index: HashMap<String, (i64, i64)> = db::existing_index(conn).unwrap_or_default();
    let sheets: Vec<CueSheet> = cues.par_iter().filter_map(|p| parse_cue(p)).collect();
    let mut claimed: HashSet<String> = HashSet::new();
    let mut cue_tracks: Vec<Track> = Vec::new();
    for sheet in &sheets {
        let key = sheet.audio.to_string_lossy().to_string();
        if !sheet.audio.exists() {
            continue;
        }
        claimed.insert(key.clone());
        let (_, _, _, _, total_ms) = read_meta(&sheet.audio);
        let (size, mtime) = file_meta(&sheet.audio);
        let format = sheet
            .audio
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_uppercase())
            .unwrap_or_default();
        for (i, e) in sheet.entries.iter().enumerate() {
            if ign.blocks(&key, e.no) {
                continue;
            }
            let unchanged = matches!(
                index.get(&format!("{}#{}", key, e.no)),
                Some((m, s)) if *m == mtime && *s == size
            );
            if unchanged {
                summary.skipped += 1;
                continue;
            }
            let end = sheet
                .entries
                .get(i + 1)
                .map(|next| next.start_ms)
                .filter(|s| *s > e.start_ms)
                .unwrap_or(total_ms);
            let duration = if total_ms > 0 { (end - e.start_ms).max(0) } else { 0 };
            cue_tracks.push(Track {
                id: 0,
                title: if e.title.is_empty() {
                    format!("第 {} 轨", e.no)
                } else {
                    e.title.clone()
                },
                artist: if e.performer.is_empty() {
                    sheet.performer.clone()
                } else {
                    e.performer.clone()
                },
                album: if sheet.album.is_empty() {
                    sheet
                        .audio
                        .parent()
                        .and_then(|p| p.file_name())
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_string()
                } else {
                    sheet.album.clone()
                },
                duration_ms: duration,
                format: format.clone(),
                path: key.clone(),
                track_no: Some(e.no),
                cue_start_ms: e.start_ms,
                cue_index: e.no,
                favorite: false,
                size_bytes: Some(size),
                mtime: Some(mtime),
            });
        }
    }

    // 大小与修改时间都没变的文件直接跳过，这是网络盘重扫的主要提速点
    let mut todo: Vec<(PathBuf, i64, i64)> = Vec::new();
    for (p, size, mtime) in candidates {
        if claimed.contains(&p.to_string_lossy().to_string()) {
            continue;
        }
        let unchanged = matches!(
            index.get(&format!("{}#0", p.to_string_lossy())),
            Some((m, s)) if *m == mtime && *s == size
        );
        if unchanged {
            summary.skipped += 1;
        } else {
            todo.push((p, size, mtime));
        }
    }

    let total = todo.len();
    let done = AtomicUsize::new(0);
    let progress = std::sync::Mutex::new(progress);

    let mut rows: Vec<Track> = todo
        .par_iter()
        .map(|(path, size, mtime)| {
            let n = done.fetch_add(1, Ordering::Relaxed) + 1;
            if n % 100 == 0 {
                if let Ok(mut report) = progress.lock() {
                    report(n, total);
                }
            }
            track_from_audio(path, *size, *mtime)
        })
        .collect();

    rows.extend(cue_tracks);

    let tx = conn.transaction();
    if let Ok(tx) = tx {
        for track in &rows {
            match db::insert_track(&tx, track) {
                Ok(true) => summary.added += 1,
                Ok(false) => summary.skipped += 1,
                Err(_) => summary.failed += 1,
            }
        }
        for path in &claimed {
            let _ = db::drop_base_row(&tx, path);
        }
        let _ = tx.commit();
    } else {
        summary.failed = rows.len();
    }

    if let Ok(mut report) = progress.lock() {
        report(rows.len(), rows.len());
    }
    summary
}

/// 只登记单个音频文件（拖进来一首歌的场景），大小与修改时间都没变就跳过
pub fn scan_files(conn: &mut Connection, files: &[PathBuf]) -> ScanSummary {
    let mut summary = ScanSummary::default();
    let index: HashMap<String, (i64, i64)> = db::existing_index(conn).unwrap_or_default();
    let ign = db::ignored(conn).unwrap_or_default();

    let mut rows: Vec<Track> = Vec::new();
    for path in files {
        if !path.is_file() || !is_audio(path) {
            summary.skipped += 1;
            continue;
        }
        if ign.blocks(&path.to_string_lossy(), 0) {
            summary.skipped += 1;
            continue;
        }
        let (size, mtime) = file_meta(path);
        if let Some((m, s)) = index.get(&format!("{}#0", path.to_string_lossy())) {
            if *m == mtime && *s == size {
                summary.skipped += 1;
                continue;
            }
        }
        rows.push(track_from_audio(path, size, mtime));
    }

    if let Ok(tx) = conn.transaction() {
        for track in &rows {
            match db::insert_track(&tx, track) {
                Ok(true) => summary.added += 1,
                Ok(false) => summary.skipped += 1,
                Err(_) => summary.failed += 1,
            }
        }
        let _ = tx.commit();
    } else {
        summary.failed = rows.len();
    }
    summary
}

pub fn is_audio_path(path: &Path) -> bool {
    is_audio(path)
}

pub fn is_cue_path(path: &Path) -> bool {
    is_cue(path)
}
