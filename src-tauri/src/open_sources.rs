// 开放开源数据源：歌词走 LRCLIB（免 key 的开源 LRC 数据库），封面走
// MusicBrainz + Cover Art Archive。这一层进默认构建、可随公开仓库分发；
// 私有回落源在由 feature 隔离的私有文件里，源码不进仓库。
use crate::media::{self, parse_lrc};
use crate::online_common as common;
use serde_json::Value;
use std::time::Duration;

const LR_UA: &str = "QingfengMingyue/1.0 ( local-only music player )";
/// Cover Art Archive / MusicBrainz 要求每秒最多一次请求
const MB_GAP: Duration = Duration::from_millis(1100);
const MB_UA: &str = "QingfengMingyue/1.0 ( local-only music player )";

fn v_str(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

fn rec_dur_ms(v: &Value) -> i64 {
    let secs = v
        .get("duration")
        .and_then(|d| d.as_f64().or_else(|| d.as_i64().map(|x| x as f64)))
        .unwrap_or(0.0);
    (secs * 1000.0) as i64
}

/// 打一份 JSON；404 视为"没有匹配"返回 None，网络 / 解析故障才置 REQUEST_OK=false。
fn lrclib_request(url: &str) -> Option<Value> {
    let agent = common::agent();
    common::throttle();
    let resp = match agent
        .get(url)
        .set("Accept", "application/json")
        .set("X-User-Agent", LR_UA)
        .call()
    {
        Ok(r) => r,
        Err(ureq::Error::Status(404, _)) => return None,
        Err(e) => {
            eprintln!("[lrclib] request failed: {e}");
            common::REQUEST_OK.store(false, std::sync::atomic::Ordering::Relaxed);
            return None;
        }
    };
    let body = match resp.into_string() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("[lrclib] read body failed: {e}");
            common::REQUEST_OK.store(false, std::sync::atomic::Ordering::Relaxed);
            return None;
        }
    };
    serde_json::from_str(&body).ok()
}

fn record_to_lyric(
    rec: &Value,
    q_artist: &str,
    local_dur_ms: i64,
) -> Option<media::OnlineLyrics> {
    if rec.get("instrumental").and_then(|x| x.as_bool()).unwrap_or(false) {
        return None;
    }
    let synced = v_str(rec, "syncedLyrics");
    if synced.trim().is_empty() {
        return None;
    }
    let lines = parse_lrc(&synced);
    if lines.is_empty() {
        return None;
    }
    let artist = v_str(rec, "artistName");
    let dur_ms = rec_dur_ms(rec);
    let suspect = common::looks_like_other_version(&artist, dur_ms, q_artist, local_dur_ms);
    Some(media::OnlineLyrics {
        lines,
        artist,
        dur_ms,
        suspect,
    })
}

fn lrclib_get(
    title: &str,
    artist: &str,
    album: &str,
    dur_ms: i64,
) -> Option<media::OnlineLyrics> {
    let secs = if dur_ms > 0 {
        format!("&duration={}", dur_ms / 1000)
    } else {
        String::new()
    };
    let url = format!(
        "https://lrclib.net/api/get?artist_name={}&track_name={}&album_name={}{}",
        common::encode(artist),
        common::encode(title),
        common::encode(album),
        secs
    );
    let rec = lrclib_request(&url)?;
    record_to_lyric(&rec, artist, dur_ms)
}

fn lrclib_search(
    title: &str,
    artist: &str,
    local_dur_ms: i64,
) -> Option<media::OnlineLyrics> {
    let url = format!(
        "https://lrclib.net/api/search?artist_name={}&track_name={}",
        common::encode(artist),
        common::encode(title)
    );
    let resp = lrclib_request(&url)?;
    let list = resp.as_array()?;
    let mut top: Option<(i32, &Value)> = None;
    for item in list {
        let tname = v_str(item, "trackName");
        if !common::name_close(&common::norm(&tname), &common::norm(title)) {
            continue;
        }
        if v_str(item, "syncedLyrics").is_empty() {
            continue;
        }
        if item.get("instrumental").and_then(|x| x.as_bool()).unwrap_or(false) {
            continue;
        }
        let mut total = 10;
        let aname = v_str(item, "artistName");
        if !artist.is_empty() && !aname.is_empty() {
            let a = common::norm(artist);
            let sa = common::norm(&aname);
            if sa.contains(&a) || a.contains(&sa) {
                total += 6;
            }
        }
        let dur = rec_dur_ms(item);
        match common::dur_gap(dur, local_dur_ms) {
            Some(d) if d > common::DUR_TOLERANCE => continue,
            Some(d) if d <= 1_500 => total += 30,
            Some(d) if d <= 3_000 => total += 22,
            Some(d) if d <= 6_000 => total += 10,
            Some(_) => total += 4,
            None => {}
        }
        if top.map_or(true, |(b, _)| total > b) {
            top = Some((total, item));
        }
    }
    let (_, rec) = top?;
    record_to_lyric(rec, artist, local_dur_ms)
}

/// 开放源取词：先按签名精确查，不中再模糊搜列表里挑最像的一份同步词。
/// 只认带时间轴的 syncedLyrics；纯文本静态词这一版先不接（前端高亮用不上时间轴）。
pub fn fetch_lyrics(
    raw_title: &str,
    raw_artist: &str,
    dur_ms: i64,
) -> Option<media::OnlineLyrics> {
    let title = common::clean_title(raw_title);
    if title.is_empty() || common::looks_instrumental(&title) {
        return None;
    }
    // 歌手标签空着、歌名却是"某人 - 某歌"时，拆开再搜一遍
    let (q_title, q_artist) = if raw_artist.trim().is_empty() {
        match common::split_dash(&title) {
            Some((who, name)) => (name, who),
            None => (title.clone(), String::new()),
        }
    } else {
        (title.clone(), raw_artist.trim().to_string())
    };

    if let Some(hit) = lrclib_get(&q_title, &q_artist, "", dur_ms) {
        return Some(hit);
    }
    lrclib_search(&q_title, &q_artist, dur_ms)
}

// ------------------------- 封面：MusicBrainz + Cover Art Archive -------------------------

/// 按"歌手 + 专辑"在 MusicBrainz 找 release，再取 Cover Art Archive 的正面封面。
/// CAA 收的是西文唱片，中文专辑名上去必然空手而归，调用方按专辑名文字范围决定要不要试。
pub fn caa_cover(artist: &str, album: &str) -> Option<(Vec<u8>, String)> {
    let album = album.trim();
    if album.is_empty() {
        return None;
    }
    let query = if artist.trim().is_empty() {
        format!("release:\"{album}\"")
    } else {
        format!("release:\"{album}\" AND artist:\"{}\"", artist.trim())
    };
    let url = format!(
        "https://musicbrainz.org/ws/2/release/?query={}&fmt=json&limit=2",
        common::encode(&query)
    );
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(10))
        .user_agent(MB_UA)
        .build();
    std::thread::sleep(MB_GAP);
    let json = common::get_json(&agent, &url, None)?;
    let mbid = json
        .get("releases")?
        .as_array()?
        .first()?
        .get("id")?
        .as_str()?
        .to_string();
    std::thread::sleep(MB_GAP);
    let front = format!("https://coverartarchive.org/release/{mbid}/front-500");
    common::get_bytes(&agent, &front, None)
}

/// 开放源封面：返回 (字节, MIME, 来源标记)；找不到返回 None。
pub fn cover(_title: &str, artist: &str, album: &str) -> Option<(Vec<u8>, String, String)> {
    // CAA 只对拉丁字母专辑名试：中文专辑名 MB 基本查不到，省一次限流等待
    let latin_album = album.trim().is_ascii() && album.chars().any(|c| c.is_ascii_alphabetic());
    if !latin_album {
        return None;
    }
    caa_cover(artist, album).map(|(bytes, mime)| (bytes, mime, "caa".to_string()))
}
