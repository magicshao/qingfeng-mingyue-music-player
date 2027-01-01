// 封面与歌词的本地获取：内嵌标签优先，其次同目录图片 / 同名 lrc。全程只读本地文件，不访问网络。
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct LyricLine {
    pub ms: i64,
    pub text: String,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Assets {
    pub cover: Option<String>,
    pub cover_from: String,
    pub lyrics: Vec<LyricLine>,
    pub lyrics_from: String,
}

/// 缓存条目：连着文件的大小和修改时间一起记，文件被外部换过就重建，不一直吃旧素材
#[derive(Clone)]
pub struct Entry {
    assets: Assets,
    mtime: u64,
    size: u64,
}

pub struct MediaCache(pub Mutex<HashMap<String, Entry>>);

/// 联网补到的封面：data 是可直接塞进 <img> 的 data URL
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct OnlineCover {
    pub data: String,
    pub from: String,
}

/// 联网取到的词，连着"这份词来自哪个版本"一起给前端：
/// 翻唱、现场版满大街，词对不上多半是拿到了别的版本的词，界面得说实话
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct OnlineLyrics {
    pub lines: Vec<LyricLine>,
    /// 命中版本的歌手，可能为空
    pub artist: String,
    /// 命中版本的时长（毫秒），不知道时为 0
    pub dur_ms: i64,
    /// 和本地时长差得太多：这词八成来自别的版本
    pub suspect: bool,
}

const CACHE_LIMIT: usize = 48;

pub fn resolve(path: &str) -> Assets {
    let p = Path::new(path);
    let mut assets = Assets::default();

    let tagged = lofty::read_from_path(p).ok();
    let tag = tagged.as_ref().and_then(|t| {
        use lofty::prelude::TaggedFileExt;
        t.primary_tag()
    });

    if let Some(tag) = tag {
        use lofty::prelude::ItemKey;
        for pic in tag.pictures() {
            let mime = pic.mime_type().map(|m| m.to_string()).unwrap_or_else(|| "image/jpeg".into());
            assets.cover = Some(format!("data:{};base64,{}", mime, b64(pic.data())));
            assets.cover_from = "embed".into();
            break;
        }
        if let Some(text) = tag.get_string(&ItemKey::Lyrics) {
            let lines = parse_lrc(text);
            if !lines.is_empty() {
                assets.lyrics = lines;
                assets.lyrics_from = "embed".into();
            }
        }
    }

    if assets.cover.is_none() {
        if let Some(found) = folder_cover(p) {
            let mime = match found.extension().and_then(|e| e.to_str()) {
                Some("png") => "image/png",
                Some("bmp") => "image/bmp",
                _ => "image/jpeg",
            };
            if let Ok(bytes) = std::fs::read(&found) {
                assets.cover = Some(format!("data:{};base64,{}", mime, b64(&bytes)));
                assets.cover_from = "folder".into();
            }
        }
    }

    if assets.lyrics.is_empty() {
        if let Some(lrc) = sidecar_lrc(p) {
            if let Ok(bytes) = std::fs::read(&lrc) {
                let text = decode_text(&bytes);
                let lines = parse_lrc(&text);
                if !lines.is_empty() {
                    assets.lyrics = lines;
                    assets.lyrics_from = "lrc".into();
                }
            }
        }
    }

    assets
}

fn folder_cover(track: &Path) -> Option<PathBuf> {
    let dir = track.parent()?;
    const NAMES: [&str; 10] = [
        "cover.jpg", "Cover.jpg", "folder.jpg", "Folder.jpg", "front.jpg", "Front.jpg", "album.jpg",
        "albumart.jpg", "cover.png", "folder.png",
    ];
    for name in NAMES {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    // 兜底：目录里任意一张图
    let mut pick = None;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.flatten() {
            let path = entry.path();
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
            if (ext == "jpg" || ext == "jpeg" || ext == "png") && path.is_file() {
                pick = Some(path);
                break;
            }
        }
    }
    pick
}

fn sidecar_lrc(track: &Path) -> Option<PathBuf> {
    let lrc = track.with_extension("lrc");
    if lrc.is_file() {
        return Some(lrc);
    }
    let upper = track.with_extension("LRC");
    if upper.is_file() {
        return Some(upper);
    }
    None
}

fn decode_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.trim_start_matches('\u{feff}').to_string(),
        Err(_) => {
            let (text, _, _) = encoding_rs::GB18030.decode(bytes);
            text.trim_start_matches('\u{feff}').to_string()
        }
    }
}

/// 解析 LRC：支持一行多个时间标签、[offset:±ms]、无时间戳的纯文本歌词
pub fn parse_lrc(text: &str) -> Vec<LyricLine> {
    let mut offset_ms: i64 = 0;
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("[offset:") {
            if let Some(v) = rest.trim_end_matches(']').trim().parse::<i64>().ok() {
                offset_ms = v;
            }
        }
    }

    let mut out: Vec<LyricLine> = Vec::new();
    for line in text.lines() {
        let mut rest = line.trim_start();
        let mut stamps: Vec<i64> = Vec::new();
        loop {
            let Some(head) = rest.strip_prefix('[') else { break };
            let Some(end) = head.find(']') else { break };
            let inside = &head[..end];
            match stamp_to_ms(inside) {
                Some(ms) => {
                    stamps.push(ms);
                    rest = &head[end + 1..];
                }
                None => break, // [ti:] [ar:] 这类元信息标签，跳过整行
            }
        }
        let words = rest.trim().to_string();
        if stamps.is_empty() {
            if words.is_empty() {
                continue;
            }
            out.push(LyricLine { ms: -1, text: words });
            continue;
        }
        if words.is_empty() {
            continue;
        }
        for ms in stamps {
            out.push(LyricLine {
                ms: (ms - offset_ms).max(0),
                text: words.clone(),
            });
        }
    }

    out.sort_by_key(|l| l.ms);
    out
}

fn stamp_to_ms(inside: &str) -> Option<i64> {
    let (mm, rest) = inside.split_once(':')?;
    let minutes: i64 = mm.trim().parse().ok()?;
    let (ss, frac) = match rest.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (rest, None),
    };
    let seconds: i64 = ss.trim().parse().ok()?;
    let millis = match frac {
        Some(f) => {
            let f: String = f.trim().chars().take(3).collect();
            let padded = format!("{:0<3}", f);
            padded[..3].parse::<i64>().ok()?
        }
        None => 0,
    };
    Some(minutes * 60_000 + seconds * 1000 + millis)
}

pub(crate) fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

fn file_fingerprint(path: &str) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some((mtime, meta.len()))
}

pub fn cached(cache: &MediaCache, path: &str) -> Assets {
    if let Ok(map) = cache.0.lock() {
        if let Some(hit) = map.get(path) {
            // 文件被外部换过（大小或修改时间变了）就丢掉旧素材重建，别一直显示旧封面/旧词
            let still_fresh = match file_fingerprint(path) {
                Some((m, s)) => m == hit.mtime && s == hit.size,
                None => false,
            };
            if still_fresh {
                return hit.assets.clone();
            }
        }
    }
    let assets = resolve(path);
    if let Ok(mut map) = cache.0.lock() {
        if map.len() >= CACHE_LIMIT {
            map.clear();
        }
        let (mtime, size) = file_fingerprint(path).unwrap_or((0, 0));
        map.insert(
            path.to_string(),
            Entry { assets: assets.clone(), mtime, size },
        );
    }
    assets
}
