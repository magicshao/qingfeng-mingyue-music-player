//! 网络盘曲目先落到本地缓存再播。
//!
//! SMB 上 ffmpeg 光是打开 24MB 的 flac 就要 2 秒上下（系统缓存里有也一样），
//! 用户看到的就是「解码中」挂很久。本地拷一份只要 0.5 秒，之后每次起播走本地路径。
//!
//! 但拷一份本身也是走网络：盘卡住的时候能卡上好几分钟（实测 Y: 光 Test-Path 就要 3 秒）。
//! 所以起播只等一小会儿，等不到就先拿源路径起播，副本在后台继续拷，下一遍直接用。

use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

/// 缓存目录默认上限，超了按最后访问时间从旧的开始删；用户可在设置里改
const DEFAULT_LIMIT: u64 = 10 * 1024 * 1024 * 1024;

/// 起播最多为"拷本地"等这么久；网络盘一卡就是几秒到几分钟，不能拿它押着播放
const PREPARE_BUDGET: Duration = Duration::from_millis(1500);

/// 单首超过这个大小就不拷。整轨母带动辄六七百 MB，直接读一次要 5 秒上下，
/// 拷一次十来秒却能换来以后每次几十毫秒；上限只用来挡掉离谱的超大文件
const MAX_COPY: u64 = 2 * 1024 * 1024 * 1024;

/// 大到不值得第一遍干等它拷完：先直读，副本后台慢慢攒
const WAIT_COPY_MAX: u64 = 24 * 1024 * 1024;

/// 没拷完的 .part 超过这么久就删：进程被强杀留下的残片不必等一周
const PART_TTL: Duration = Duration::from_secs(3600);

/// 不常用副本的保鲜期
const KEEP_DAYS: Duration = Duration::from_secs(7 * 24 * 3600);

static LIMIT: AtomicU64 = AtomicU64::new(DEFAULT_LIMIT);

fn default_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default();
    base.join("MusicPlayer").join("cache")
}

fn dir_cell() -> &'static Mutex<PathBuf> {
    static CELL: OnceLock<Mutex<PathBuf>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(default_dir()))
}

fn cache_dir() -> Option<PathBuf> {
    let dir = dir_cell().lock().ok()?.clone();
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

pub fn limit() -> u64 {
    LIMIT.load(Ordering::Relaxed)
}

/// 启动时按设置里的值配置：上限（MB）与目录（空则用默认位置）
pub fn configure(limit_bytes: u64, dir: Option<PathBuf>) {
    if limit_bytes > 0 {
        LIMIT.store(limit_bytes, Ordering::Relaxed);
    }
    if let Some(d) = dir {
        if let Ok(mut cur) = dir_cell().lock() {
            if *cur != d {
                *cur = d;
            }
        }
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheInfo {
    pub dir: String,
    pub used_bytes: u64,
    pub limit_bytes: u64,
    pub files: usize,
    pub parts: usize,
}

pub fn info() -> CacheInfo {
    let dir = cache_dir().unwrap_or_default();
    let mut used = 0u64;
    let mut files = 0usize;
    let mut parts = 0usize;
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.file_name().and_then(|n| n.to_str()) == Some(INDEX_FILE) {
                continue;
            }
            if let Ok(m) = e.metadata() {
                if m.is_file() {
                    files += 1;
                    used += m.len();
                    if is_part(&p) {
                        parts += 1;
                    }
                }
            }
        }
    }
    CacheInfo {
        dir: dir.to_string_lossy().into_owned(),
        used_bytes: used,
        limit_bytes: limit(),
        files,
        parts,
    }
}

fn is_part(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()) == Some("part")
}

/// 清空缓存：副本全删、内存映射清掉、索引写成空
pub fn clear() -> u64 {
    let Some(dir) = cache_dir() else { return 0 };
    let mut freed = 0u64;
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.file_name().and_then(|n| n.to_str()) == Some(INDEX_FILE) {
                continue;
            }
            if let Ok(m) = e.metadata() {
                if m.is_file() {
                    // 正在播的那份被 ffmpeg 占着，删不掉就别装作删了
                    if std::fs::remove_file(&p).is_ok() {
                        freed += m.len();
                    }
                }
            }
        }
    }
    if let Ok(mut map) = prepared_map().lock() {
        map.clear();
    }
    compact_index();
    freed
}

/// 换缓存位置：把现有副本连同索引一起搬过去（同盘直接改名，跨盘拷贝后删源），再换配置
pub fn relocate(new_dir: &Path) -> Result<u64, String> {
    let old = cache_dir().ok_or_else(|| "找不到当前缓存目录".to_string())?;
    if old == new_dir {
        return Ok(0);
    }
    std::fs::create_dir_all(new_dir).map_err(|e| format!("建不了这个目录：{e}"))?;
    let mut moved = 0u64;
    let entries = std::fs::read_dir(&old).map_err(|e| e.to_string())?;
    for e in entries.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let dst = new_dir.join(e.file_name());
        if std::fs::rename(&p, &dst).is_err() {
            // 跨盘改名会失败：拷一份再删源，拷不成就把这一个留下
            if std::fs::copy(&p, &dst).is_err() {
                continue;
            }
            let _ = std::fs::remove_file(&p);
        }
        moved += 1;
    }
    if let Ok(mut cur) = dir_cell().lock() {
        *cur = new_dir.to_path_buf();
    }
    if let Ok(mut map) = prepared_map().lock() {
        map.clear();
    }
    load_index();
    // 旧目录搬空之后顺手删掉，不留空壳
    let _ = std::fs::remove_dir(&old);
    Ok(moved)
}

/// 改完上限立刻按新值收一遍，不用等到下一次拷贝
pub fn trim_now() {
    if let Some(dir) = cache_dir() {
        trim(&dir, None);
    }
}

/// 同一个文件同时只允许一个线程在拷，否则两路写同一个 .part 会互相踩
fn in_flight() -> &'static (Mutex<HashSet<String>>, std::sync::Condvar) {
    static CELL: OnceLock<(Mutex<HashSet<String>>, std::sync::Condvar)> = OnceLock::new();
    CELL.get_or_init(|| (Mutex::new(HashSet::new()), std::sync::Condvar::new()))
}

/// 已经确认过的"源路径 → 本地副本"。命中就不必再去问网络盘要大小
/// （实测 Y: 上光 metadata 就要 1.1 秒，缓存明明就在本地还是得等这一下）
fn prepared_map() -> &'static Mutex<std::collections::HashMap<String, (u64, PathBuf)>> {
    static MAP: OnceLock<Mutex<std::collections::HashMap<String, (u64, PathBuf)>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn prepared_hit(path: &str) -> Option<PathBuf> {
    let known = prepared_map().lock().ok()?.get(path).cloned()?;
    let (len, local) = known;
    if std::fs::metadata(&local).map(|m| m.len() == len).unwrap_or(false) {
        touch(&local);
        return Some(local);
    }
    None
}

fn claim(path: &str) -> bool {
    let (lock, _) = in_flight();
    match lock.lock() {
        Ok(mut set) => set.insert(path.to_string()),
        Err(_) => true,
    }
}

fn release(path: &str) {
    let (lock, cv) = in_flight();
    if let Ok(mut set) = lock.lock() {
        set.remove(path);
    }
    cv.notify_all();
}

/// 另一路已经在拷这一首：等它拷完（最多等 budget），别自己再去碰同一个文件
fn wait_in_flight(path: &str, budget: Duration) -> bool {
    let (lock, cv) = in_flight();
    let Ok(mut guard) = lock.lock() else {
        return false;
    };
    let deadline = std::time::Instant::now() + budget;
    while guard.contains(path) {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return false;
        }
        match cv.wait_timeout(guard, left) {
            Ok((next, _)) => guard = next,
            Err(_) => return false,
        }
    }
    true
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetDriveTypeW(root: *const u16) -> u32;
}

/// 只有走网络（UNC 路径或网络驱动器号）的文件才值得拷本地
pub fn is_remote(path: &str) -> bool {
    if path.starts_with(r"\\") || path.starts_with("//") {
        return true;
    }
    #[cfg(windows)]
    {
        let root: Vec<u16> = path.chars().take(3).collect::<String>().encode_utf16().chain([0]).collect();
        if root.len() < 4 {
            return false;
        }
        // DRIVE_REMOTE = 4
        return unsafe { GetDriveTypeW(root.as_ptr()) } == 4;
    }
    #[cfg(not(windows))]
    false
}

fn cached_name(path: &str, len: u64) -> String {
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    let ext = Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default();
    if ext.is_empty() {
        format!("{:016x}-{}", hasher.finish(), len)
    } else {
        format!("{:016x}-{}.{}", hasher.finish(), len, ext)
    }
}

/// 拷本地线程先回的一句话：小文件拷完就报本地路径；大文件当场放行，别让起播干等
enum Ready {
    Local(PathBuf),
    GoAhead,
}

/// 拿下可以交给 ffmpeg 的路径：已缓存就直接给本地副本；
/// 没缓存就让后台去拷，最多等 PREPARE_BUDGET，等不到先按网络路径起播。
/// 这里不碰网络（连 metadata 都可能卡好几秒），网络 I/O 全在后台线程里
pub fn prepare(path: &str) -> String {
    if !is_remote(path) {
        return path.to_string();
    }
    if let Some(local) = prepared_hit(path) {
        return local.to_string_lossy().into_owned();
    }
    let (tx, rx) = std::sync::mpsc::channel();
    spawn_copy(path.to_string(), tx);
    match rx.recv_timeout(PREPARE_BUDGET) {
        Ok(Ready::Local(local)) => {
            remember(path, &local);
            local.to_string_lossy().into_owned()
        }
        // 等不到（盘慢）、文件太大先放行、或者拷失败：先放源文件，别让界面一直停在「解码中」
        _ => path.to_string(),
    }
}

fn remember(path: &str, local: &Path) {
    let Some(len) = std::fs::metadata(local).map(|m| m.len()).ok() else {
        return;
    };
    if let Ok(mut map) = prepared_map().lock() {
        // 已经记过同一条，不必再往索引里追一行
        if map
            .get(path)
            .map(|(l, p)| *l == len && p == local)
            .unwrap_or(false)
        {
            return;
        }
        map.insert(path.to_string(), (len, local.to_path_buf()));
    }
    if let Some(dir) = cache_dir() {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(INDEX_FILE))
        {
            let _ = writeln!(f, "{}\t{}", len, path);
        }
    }
}

/// 本地副本索引：源路径 → 大小。启动时读一遍，缓存过的曲目就不必再去问网络盘要 metadata
/// （盘卡住时 metadata 要好几秒，缓存明明就在本地却得等这一下）
const INDEX_FILE: &str = "index.txt";

fn load_index() {
    let Some(dir) = cache_dir() else { return };
    let Ok(text) = std::fs::read_to_string(dir.join(INDEX_FILE)) else {
        return;
    };
    let Ok(mut map) = prepared_map().lock() else {
        return;
    };
    for line in text.lines() {
        let Some((len, path)) = line.split_once('\t') else {
            continue;
        };
        let Ok(len) = len.trim().parse::<u64>() else {
            continue;
        };
        let path = path.trim_end();
        let local = dir.join(cached_name(path, len));
        if std::fs::metadata(&local).map(|m| m.len() == len).unwrap_or(false) {
            map.insert(path.to_string(), (len, local));
        }
    }
}

/// 把索引按当前有效条目重写一遍，顺手丢掉已经不在盘上的那些
fn compact_index() {
    let Some(dir) = cache_dir() else { return };
    let Ok(map) = prepared_map().lock() else {
        return;
    };
    let mut text = String::new();
    for (path, (len, local)) in map.iter() {
        if std::fs::metadata(local).map(|m| m.len() == *len).unwrap_or(false) {
            text.push_str(&format!("{}\t{}\n", len, path));
        }
    }
    let _ = std::fs::write(dir.join(INDEX_FILE), text);
}

fn spawn_copy(path: String, tx: std::sync::mpsc::Sender<Ready>) {
    if !claim(&path) {
        // 已经有一路在拷（点选那一刻的预取）：等它，等到了直接用本地副本
        wait_in_flight(&path, PREPARE_BUDGET / 2);
        let ready = match prepared_hit(&path) {
            Some(local) => Ready::Local(local),
            None => Ready::GoAhead,
        };
        let _ = tx.send(ready);
        return;
    }
    std::thread::spawn(move || {
        // 先看一眼多大：整轨母带拷一次十来秒，让起播干等它不划算，先放行直读
        let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let big = len > WAIT_COPY_MAX;
        if big {
            let _ = tx.send(Ready::GoAhead);
        }
        let got = copy_local(&path);
        if let Some(local) = &got {
            remember(&path, local);
        }
        release(&path);
        // 大文件已经放行过了，拷完只是让下一次命中缓存，不用再回话
        if !big {
            let ready = match got {
                Some(local) => Ready::Local(local),
                None => Ready::GoAhead,
            };
            let _ = tx.send(ready);
        }
    });
}

fn copy_local(path: &str) -> Option<PathBuf> {
    let dir = cache_dir()?;
    let src = Path::new(path);
    let len = std::fs::metadata(src).ok()?.len();
    if len == 0 || len > MAX_COPY {
        return None;
    }
    let dst = dir.join(cached_name(path, len));
    if std::fs::metadata(&dst).map(|m| m.len() == len).unwrap_or(false) {
        touch(&dst);
        return Some(dst);
    }
    // 先写 .part 再改名，中途被打断不会留下半截文件冒充可用
    let part = dst.with_extension("part");
    std::fs::copy(src, &part).ok()?;
    std::fs::rename(&part, &dst).ok()?;
    // fs::copy 在 Windows 上会把源文件的修改时间一起带过来（源是 2015 年的老歌），
    // 不刷一下的话 sweep 会认为这份副本"一周没动过"，下次启动就删掉
    touch(&dst);
    trim(&dir, Some(&dst));
    Some(dst)
}

/// 起播时刷一下访问时间，让常听的几首不被清掉
fn touch(p: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(p) {
        let _ = f.set_modified(SystemTime::now());
    }
}

fn mtime(p: &Path) -> SystemTime {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

fn trim(dir: &Path, keep: Option<&Path>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let meta = e.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            Some((p, meta.len(), meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)))
        })
        .collect();
    let cap = limit();
    let mut total: u64 = files.iter().map(|(_, len, _)| *len).sum();
    if total <= cap {
        return;
    }
    files.sort_by_key(|(_, _, at)| *at);
    for (p, len, _) in files {
        if total <= cap {
            break;
        }
        if Some(p.as_path()) == keep {
            continue;
        }
        if std::fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

/// 启动时先把本地索引读进内存（同步做，别等第一次起播才发现索引还没读）
pub fn init() {
    load_index();
}

/// 清掉太久没动的缓存（超过一周），给播放器留个轻量的自洁。
/// 顺带把本地索引读进来、按现存文件重写一遍
pub fn sweep() {
    load_index();
    let Some(dir) = cache_dir() else { return };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let now = SystemTime::now();
    for e in entries.flatten() {
        let p = e.path();
        if p.file_name().and_then(|n| n.to_str()) == Some(INDEX_FILE) {
            continue;
        }
        // 没拷完的残片：一小时没用上就删，别一直占着地方
        if is_part(&p) {
            if now.duration_since(mtime(&p)).unwrap_or_default() > PART_TTL {
                let _ = std::fs::remove_file(&p);
            }
            continue;
        }
        if now.duration_since(mtime(&p)).unwrap_or_default() > KEEP_DAYS {
            let _ = std::fs::remove_file(&p);
        }
    }
    compact_index();
}
