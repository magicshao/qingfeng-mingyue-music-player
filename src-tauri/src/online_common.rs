// 在线刮削的跨源共用部分：HTTP 基础设施、标题清洗与候选打分、歌词 / 封面缓存。
// 开放源（LRCLIB、MusicBrainz/Cover Art Archive）与私有回落源都复用这里，
// 缓存只落 %LOCALAPPDATA%\MusicPlayer，不写回音乐目录、不改标签。
use crate::media::{self, LyricLine};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36";
/// 接口对同一 IP 有频率限制，两次请求之间至少留这么久
const MIN_GAP: Duration = Duration::from_millis(500);

static LAST_CALL: Mutex<Option<Instant>> = Mutex::new(None);
/// 上一次接口调用是否正常结束。网络抖动、限流、503 都不算"这首歌没有图"，
/// 只有接口明确答复过才算，免得一次故障把一张专辑锁死三十天
pub static REQUEST_OK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn throttle() {
    let mut guard = match LAST_CALL.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    if let Some(last) = *guard {
        let passed = last.elapsed();
        if passed < MIN_GAP {
            std::thread::sleep(MIN_GAP - passed);
        }
    }
    *guard = Some(Instant::now());
}

pub fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(8))
        .user_agent(UA)
        .build()
}

/// 取一份 JSON；referer 仅图床 / 私有接口需要，开放源传 None。
/// 405 是私有回落源的"操作频繁"码，退避后重试；其它源不会出现，逻辑空转无害。
pub fn get_json(agent: &ureq::Agent, url: &str, referer: Option<&str>) -> Option<Value> {
    for attempt in 0..3 {
        throttle();
        let mut req = agent
            .get(url)
            .set("Accept", "application/json, text/plain, */*");
        if let Some(r) = referer {
            req = req.set("Referer", r);
        }
        let resp = match req.call() {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[online] request failed: {e}");
                REQUEST_OK.store(false, std::sync::atomic::Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(800 * (attempt + 1) as u64));
                continue;
            }
        };
        let body = match resp.into_string() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("[online] read body failed: {e}");
                REQUEST_OK.store(false, std::sync::atomic::Ordering::Relaxed);
                continue;
            }
        };
        match serde_json::from_str::<Value>(&body) {
            Ok(v) => {
                if v.get("code").and_then(|c| c.as_i64()) == Some(405) {
                    eprintln!("[online] rate limited, backing off");
                    REQUEST_OK.store(false, std::sync::atomic::Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(1500 * (attempt + 1) as u64));
                    continue;
                }
                REQUEST_OK.store(true, std::sync::atomic::Ordering::Relaxed);
                return Some(v);
            }
            Err(e) => {
                eprintln!(
                    "[online] parse failed: {e} body_head={}",
                    &body.chars().take(120).collect::<String>()
                );
                REQUEST_OK.store(false, std::sync::atomic::Ordering::Relaxed);
                return None;
            }
        }
    }
    None
}

pub fn encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for b in input.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else if c == ' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

pub fn get_bytes(agent: &ureq::Agent, url: &str, referer: Option<&str>) -> Option<(Vec<u8>, String)> {
    use std::io::Read;
    for attempt in 0..3 {
        throttle();
        let mut req = agent.get(url).set("Accept", "image/*,*/*");
        if let Some(r) = referer {
            req = req.set("Referer", r);
        }
        let resp = match req.call() {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[cover] request failed: {e}");
                std::thread::sleep(Duration::from_millis(800 * (attempt + 1) as u64));
                continue;
            }
        };
        let mime = resp
            .header("Content-Type")
            .unwrap_or("image/jpeg")
            .split(';')
            .next()
            .unwrap_or("image/jpeg")
            .trim()
            .to_string();
        let mut buf: Vec<u8> = Vec::new();
        if resp.into_reader().take(8 * 1024 * 1024).read_to_end(&mut buf).is_err() {
            continue;
        }
        // 一张小于 1KB 的"图"基本是错误页，宁可当没取到
        if buf.len() < 1024 {
            return None;
        }
        let mime = if mime.starts_with("image/") {
            mime
        } else {
            "image/jpeg".to_string()
        };
        return Some((buf, mime));
    }
    None
}

// ------------------------- 标题清洗与打分 -------------------------

pub fn norm(s: &str) -> String {
    s.to_lowercase()
        .replace(['《', '》', '"', '“', '”', ' ', '\u{3000}'], "")
}

/// 纯音乐/伴奏类不该去取原唱歌词
pub fn looks_instrumental(title: &str) -> bool {
    const KEYS: [&str; 9] = [
        "钢琴", "纯音乐", "伴奏", "演奏", "轻音乐", "音乐盒", "instrumental", "piano", "karaoke",
    ];
    let t = title.to_lowercase();
    KEYS.iter().any(|k| t.contains(k))
}

/// 取一对括号里的内容（字节安全的简化版）
fn inner_of(s: &str, open: char, close: char) -> Option<String> {
    let start = s.find(open)? + open.len_utf8();
    let rest = &s[start..];
    let end = rest.find(close)?;
    let got = rest[..end].trim();
    if got.is_empty() {
        None
    } else {
        Some(got.to_string())
    }
}

/// 去掉指定括号（可多对）围起来的片段，前后接起来
fn strip_brackets(s: &str, open: char, close: char) -> String {
    let mut out = String::with_capacity(s.len());
    let mut inside = 0;
    for ch in s.chars() {
        if ch == open {
            inside += 1;
            continue;
        }
        if ch == close && inside > 0 {
            inside -= 1;
            continue;
        }
        if inside == 0 {
            out.push(ch);
        }
    }
    out
}

/// 曲库标题常是"05 口是心非.wav""【某某收藏】歌手-歌名""[站点]原声母带《蔡琴-你的眼神》WAV-192KHZ"，
/// 原样丢给接口等于自废武功：把真正的歌名从这一堆包装里抠出来
pub fn clean_title(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if let Some(dot) = s.rfind('.') {
        let ext = &s[dot + 1..];
        if !ext.is_empty() && ext.len() <= 4 && ext.chars().all(|c| c.is_ascii_alphabetic()) {
            s.truncate(dot);
        }
    }
    // 书名号里就是歌名，有它就别折腾了
    if let Some(book) = inner_of(&s, '《', '》') {
        return book;
    }
    for (open, close) in [('【', '】'), ('[', ']'), ('（', '）'), ('(', ')')] {
        s = strip_brackets(&s, open, close);
    }
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    const SEP: [char; 6] = [' ', '.', '-', '_', '、', '\t'];
    if !digits.is_empty() && digits.len() <= 3 {
        let tail = &s[digits.len()..];
        if tail.starts_with(SEP) {
            let rest = tail.trim_start_matches(SEP).trim();
            if !rest.is_empty() {
                return rest.to_string();
            }
        }
    }
    s
}

/// 曲库文件名常写成"歌手 - 歌名"，而歌手标签是空的；
/// 拆成"歌名 + 歌手"去搜，同一个名字下十几个版本才挑得准
pub fn split_dash(title: &str) -> Option<(String, String)> {
    for sep in [" - ", " – ", " — ", "-"] {
        if let Some((l, r)) = title.split_once(sep) {
            let (l, r) = (l.trim(), r.trim());
            if l.chars().count() >= 2 && r.chars().count() >= 2 {
                return Some((l.to_string(), r.to_string()));
            }
        }
    }
    None
}

/// 歌名够不够像：完全一样当然算，一头是另一头的子串时还要求长短别差太远，
/// 否则"咖啡三人行"会认成张学友的《咖啡》，贴上去比没词更糟
pub fn name_close(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let (short, long) = if a.chars().count() <= b.chars().count() {
        (a, b)
    } else {
        (b, a)
    };
    long.contains(short) && short.chars().count() * 2 >= long.chars().count()
}

/// 两个时长差多少算"不是同一个版本"。翻唱版之间常在 5 秒内，超过这个数基本是另一套编曲
pub const DUR_TOLERANCE: i64 = 8_000;
/// 差多少就该在界面上打个招呼，别让用户对着不会动的词发愣
pub const DUR_SUSPECT: i64 = 3_000;

pub fn dur_gap(a: i64, b: i64) -> Option<i64> {
    if a > 0 && b > 0 {
        Some((a - b).abs())
    } else {
        None
    }
}

/// 歌手对不上是最直接的"这不是同一版"信号：本地写着张玮伽，网上只有张雨生，
/// 那就别指望时间轴一样；本地没写歌手时这条不发表意见
pub fn artist_mismatch(local: &str, online: &str) -> bool {
    let a = norm(local);
    let b = norm(online);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    !(b.contains(&a) || a.contains(&b))
}

/// 这份词跟本机这版像不像：时长差太多，或者歌手根本不是一个人，都得在界面上说实话
pub fn looks_like_other_version(
    online_artist: &str,
    online_dur: i64,
    local_artist: &str,
    local_dur: i64,
) -> bool {
    dur_gap(online_dur, local_dur).map_or(false, |d| d > DUR_SUSPECT)
        || artist_mismatch(local_artist, online_artist)
}

// ------------------------- 歌词缓存 -------------------------

fn lyric_cache_file() -> Option<PathBuf> {
    let base = std::env::var("LOCALAPPDATA").ok()?;
    Some(PathBuf::from(base).join("MusicPlayer").join("lyrics-online.json"))
}

/// 缓存里存的是一份词外加它来自哪个版本：同名不同版本不能共用一份词
#[derive(Serialize, Deserialize, Clone)]
pub struct CachedLyrics {
    pub artist: String,
    pub dur_ms: i64,
    pub lines: Vec<LyricLine>,
}

impl CachedLyrics {
    pub fn to_online(&self, local_dur: i64, local_artist: &str) -> media::OnlineLyrics {
        media::OnlineLyrics {
            lines: self.lines.clone(),
            artist: self.artist.clone(),
            dur_ms: self.dur_ms,
            suspect: looks_like_other_version(&self.artist, self.dur_ms, local_artist, local_dur),
        }
    }
}

pub type LyricCache = HashMap<String, CachedLyrics>;

pub fn lyric_cache_key(title: &str, artist: &str, dur_ms: i64) -> String {
    format!(
        "{}|{}|{}",
        title.trim().to_lowercase(),
        artist.trim().to_lowercase(),
        dur_ms / 1000
    )
}

pub fn load_lyric_cache() -> LyricCache {
    lyric_cache_file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_lyric_cache(cache: &LyricCache) {
    let Some(path) = lyric_cache_file() else { return };
    if let Ok(text) = serde_json::to_string(cache) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, text);
    }
}

// ------------------------- 封面缓存 -------------------------

/// 一张专辑都没命中时，隔多久才再试一次（换季歌单常补图，别永久拉黑）
const MISS_DAYS: u64 = 30;

pub fn covers_dir() -> Option<PathBuf> {
    let base = std::env::var("LOCALAPPDATA").ok()?;
    let dir = PathBuf::from(base).join("MusicPlayer").join("covers");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

fn hash_key(s: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// 一张专辑共用一张图；缺专辑信息时退回歌名 + 歌手。
/// 前缀 v2：匹配规则改严了，旧缓存里那些"张玮伽的歌挂张雨生的图"不能再命中
pub fn cover_key(title: &str, artist: &str, album: &str) -> String {
    let al = album.trim().to_lowercase();
    let ar = artist.trim().to_lowercase();
    if al.is_empty() {
        hash_key(&format!("v2:t:{}|{}", title.trim().to_lowercase(), ar))
    } else {
        hash_key(&format!("v2:a:{}|{}", al, ar))
    }
}

fn mime_of(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        _ => "image/jpeg",
    }
}

pub fn cached_cover(dir: &Path, key: &str) -> Option<media::OnlineCover> {
    for ext in ["jpg", "png", "webp"] {
        let p = dir.join(format!("{key}.{ext}"));
        if !p.is_file() {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&p) {
            if bytes.len() > 1024 {
                return Some(media::OnlineCover {
                    data: format!("data:{};base64,{}", mime_of(&p), media::b64(&bytes)),
                    from: "cache".into(),
                });
            }
        }
    }
    None
}

pub fn store_cover(dir: &Path, key: &str, bytes: &[u8], mime: &str) {
    let ext = if mime.contains("png") {
        "png"
    } else if mime.contains("webp") {
        "webp"
    } else {
        "jpg"
    };
    let part = dir.join(format!("{key}.part"));
    let final_path = dir.join(format!("{key}.{ext}"));
    if std::fs::write(&part, bytes).is_ok() && std::fs::rename(&part, &final_path).is_err() {
        let _ = std::fs::remove_file(&part);
    }
}

fn miss_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{key}.miss"))
}

pub fn recently_missed(dir: &Path, key: &str) -> bool {
    let Ok(meta) = std::fs::metadata(miss_path(dir, key)) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return true;
    };
    match modified.elapsed() {
        Ok(elapsed) => elapsed.as_secs() < MISS_DAYS * 86_400,
        Err(_) => true,
    }
}

pub fn mark_miss(dir: &Path, key: &str) {
    let _ = std::fs::write(miss_path(dir, key), b"");
}

pub fn remove_miss(dir: &Path, key: &str) {
    let _ = std::fs::remove_file(miss_path(dir, key));
}

/// 清掉整份封面缓存（含"没找到"的记录），改过匹配规则或发现图配错了可以重来
pub fn clear_covers() -> usize {
    let Some(dir) = covers_dir() else { return 0 };
    let Ok(entries) = std::fs::read_dir(&dir) else { return 0 };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}
