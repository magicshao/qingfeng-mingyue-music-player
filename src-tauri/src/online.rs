// 在线刮削编排：统一歌词 / 封面缓存，先问开放开源源，没命中再回落私有源。
// 对外构建（不带 online-lyrics）只有开放源；自用构建追加一个私有回落源。
use crate::media;
use crate::online_common as common;
use crate::open_sources;

pub fn fetch_lyrics(raw_title: &str, raw_artist: &str, dur_ms: i64) -> Option<media::OnlineLyrics> {
    let title = common::clean_title(raw_title);
    if title.is_empty() {
        return None;
    }
    let artist = raw_artist.trim();
    let key = common::lyric_cache_key(&title, artist, dur_ms);

    if let Some(hit) = common::load_lyric_cache().get(&key) {
        return Some(hit.to_online(dur_ms, artist));
    }

    let hit = open_sources::fetch_lyrics(raw_title, raw_artist, dur_ms).or_else(|| {
        #[cfg(feature = "online-lyrics")]
        {
            crate::online_lyrics::fetch_lyrics(raw_title, raw_artist, dur_ms)
        }
        #[cfg(not(feature = "online-lyrics"))]
        {
            None
        }
    });

    if let Some(h) = &hit {
        let cached = common::CachedLyrics {
            artist: h.artist.clone(),
            dur_ms: h.dur_ms,
            lines: h.lines.clone(),
        };
        let mut cache = common::load_lyric_cache();
        cache.insert(key, cached);
        common::save_lyric_cache(&cache);
    }
    hit
}

#[allow(unused_variables)]
pub fn fetch_cover(
    raw_title: &str,
    raw_artist: &str,
    album: &str,
    strict: bool,
) -> Option<media::OnlineCover> {
    let Some(dir) = common::covers_dir() else {
        return None;
    };
    let title = common::clean_title(raw_title);
    let artist = raw_artist.trim();
    let key = common::cover_key(&title, artist, album);

    if let Some(hit) = common::cached_cover(&dir, &key) {
        return Some(hit);
    }
    if common::recently_missed(&dir, &key) {
        return None;
    }

    let got = open_sources::cover(&title, artist, album).or_else(|| {
        #[cfg(feature = "online-lyrics")]
        {
            crate::online_lyrics::cover(raw_title, raw_artist, album, strict)
        }
        #[cfg(not(feature = "online-lyrics"))]
        {
            None
        }
    });

    match got {
        Some((bytes, mime, from)) => {
            common::store_cover(&dir, &key, &bytes, &mime);
            common::remove_miss(&dir, &key);
            Some(media::OnlineCover {
                data: format!("data:{};base64,{}", mime, media::b64(&bytes)),
                from,
            })
        }
        // 只有接口确实答过"查无此图"才记一笔，纯网络故障下次还会再试
        None => {
            if common::REQUEST_OK.load(std::sync::atomic::Ordering::Relaxed) {
                common::mark_miss(&dir, &key);
            }
            None
        }
    }
}

pub fn clear_covers() -> usize {
    common::clear_covers()
}
