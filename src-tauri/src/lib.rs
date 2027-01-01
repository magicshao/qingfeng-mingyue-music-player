mod db;
mod inspect;
mod media;
mod player;
mod scan;
mod tools;
mod warm;
mod online_common;
mod open_sources;
mod online;

#[cfg(feature = "ncm")]
mod ncm;

#[cfg(feature = "online-lyrics")]
mod online_lyrics;

use serde::Serialize;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, State};

pub struct Db(pub Mutex<rusqlite::Connection>);
pub struct Playback(pub player::PlayerHandle);

/// 缓存上限的默认值（MB）：整轨母带一首六七百 MB，太小的上限等于没缓存
const DEFAULT_CACHE_MB: u64 = 10240;
/// 老版本默认 3GB，用来判断"用户没动过"的旧值
const LEGACY_CACHE_MB: u64 = 3072;

/// 最近一次"清除/移除"的现场，供 5 秒内撤销：歌单存 id 顺序，删行存整行 + 被摘掉的曲库根
pub enum UndoData {
    Playlist(Vec<i64>),
    Tracks(Vec<db::StoredTrack>, Vec<i64>, Vec<String>),
    Collection(String, Vec<i64>),
}
pub struct Undo(pub Mutex<Option<UndoData>>);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanReport {
    root: String,
    added: usize,
    skipped: usize,
    failed: usize,
}

#[tauri::command]
fn list_tracks(state: State<Db>) -> Result<Vec<db::Track>, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    db::list_tracks(&conn).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_roots(state: State<Db>) -> Result<Vec<String>, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    db::list_roots(&conn).map_err(|e| e.to_string())
}

/// 点红心：只改这一首的收藏位，返回是否真的写到了
#[tauri::command]
fn set_favorite(state: State<Db>, id: i64, favorite: bool) -> Result<bool, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    db::set_favorite(&conn, id, favorite).map_err(|e| e.to_string())
}

// ---------- 歌单 / 移除出曲库 ----------

#[tauri::command]
fn list_playlist(state: State<Db>) -> Result<Vec<i64>, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    db::playlist_ids(&conn).map_err(|e| e.to_string())
}

#[tauri::command]
fn playlist_add(state: State<Db>, ids: Vec<i64>) -> Result<usize, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    db::playlist_add(&conn, &ids).map_err(|e| e.to_string())
}

/// 从歌单里移出：只动歌单，曲库和文件都不碰，撤销靠存下改前的整份顺序
#[tauri::command]
fn playlist_remove(state: State<Db>, undo: State<Undo>, ids: Vec<i64>) -> Result<usize, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    let before = db::playlist_ids(&conn).map_err(|e| e.to_string())?;
    let n = db::playlist_remove(&conn, &ids).map_err(|e| e.to_string())?;
    if n > 0 {
        if let Ok(mut slot) = undo.0.lock() {
            *slot = Some(UndoData::Playlist(before));
        }
    }
    Ok(n)
}

#[tauri::command]
fn playlist_clear(state: State<Db>, undo: State<Undo>) -> Result<usize, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    let before = db::playlist_ids(&conn).map_err(|e| e.to_string())?;
    let n = db::playlist_clear(&conn).map_err(|e| e.to_string())?;
    if let Ok(mut slot) = undo.0.lock() {
        *slot = if n > 0 {
            Some(UndoData::Playlist(before))
        } else {
            None
        };
    }
    Ok(n)
}

/// 从曲库移除：删索引 + 记忽略规则 + 清歌单里的引用。播放器不碰文件本身
#[tauri::command]
fn remove_tracks(state: State<Db>, undo: State<Undo>, ids: Vec<i64>) -> Result<usize, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    let rows = db::stored_by_ids(&conn, &ids).map_err(|e| e.to_string())?;
    if rows.is_empty() {
        return Ok(0);
    }
    let play = db::playlist_ids(&conn).map_err(|e| e.to_string())?;
    db::remove_rows(&conn, &rows).map_err(|e| e.to_string())?;
    if let Ok(mut slot) = undo.0.lock() {
        *slot = Some(UndoData::Tracks(rows.clone(), play, Vec::new()));
    }
    Ok(rows.len())
}

/// 按范围清除：整张专辑 / 整位歌手 / 整个目录 / 整个曲库。
/// 目录和「全部」会连曲库根一起摘掉（记一条目录级忽略规则），不再一首首记
#[tauri::command]
fn remove_scope(
    state: State<Db>,
    undo: State<Undo>,
    scope: String,
    values: Vec<String>,
) -> Result<usize, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    let ids = db::ids_by_scope(&conn, &scope, &values).map_err(|e| e.to_string())?;
    if ids.is_empty() {
        return Ok(0);
    }
    let rows = db::stored_by_ids(&conn, &ids).map_err(|e| e.to_string())?;
    let play = db::playlist_ids(&conn).map_err(|e| e.to_string())?;
    let roots = match scope.as_str() {
        "root" => values.clone(),
        "all" => db::list_roots(&conn).map_err(|e| e.to_string())?,
        _ => Vec::new(),
    };
    db::remove_rows(&conn, &rows).map_err(|e| e.to_string())?;
    db::forget_roots(&conn, &roots).map_err(|e| e.to_string())?;
    if let Ok(mut slot) = undo.0.lock() {
        *slot = Some(UndoData::Tracks(rows.clone(), play, roots));
    }
    Ok(rows.len())
}

/// 5 秒内撤销：返回撤销的是哪一类（playlist / tracks / none），前端据此重载视图
#[tauri::command]
fn undo_last(state: State<Db>, undo: State<Undo>) -> Result<String, String> {    let data = {
        let mut slot = undo.0.lock().map_err(|e| e.to_string())?;
        slot.take()
    };
    let Some(data) = data else {
        return Ok("none".to_string());
    };
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    match data {
        UndoData::Playlist(ids) => {
            db::playlist_replace(&conn, &ids).map_err(|e| e.to_string())?;
            Ok("playlist".to_string())
        }
        UndoData::Tracks(rows, play, roots) => {
            db::restore_rows(&conn, &rows).map_err(|e| e.to_string())?;
            db::playlist_replace(&conn, &play).map_err(|e| e.to_string())?;
            db::restore_roots(&conn, &roots).map_err(|e| e.to_string())?;
            Ok("tracks".to_string())
        }
        UndoData::Collection(name, ids) => {
            db::restore_collection(&conn, &name, &ids).map_err(|e| e.to_string())?;
            Ok("collection".to_string())
        }
    }
}

#[tauri::command]
fn scan_dir(
    app: AppHandle,
    state: State<Db>,
    path: String,
    depth: Option<usize>,
) -> Result<ScanReport, String> {
    let mut conn = state.0.lock().map_err(|e| e.to_string())?;
    db::add_root(&conn, &path).map_err(|e| e.to_string())?;
    // 用户点"添加目录"是明确要它回来：先把这个路径的忽略规则清掉，免得被静默跳过
    db::clear_ignored(&conn, &path).map_err(|e| e.to_string())?;
    let depth = depth.unwrap_or(scan::DEFAULT_DEPTH);
    let summary = scan::scan_dir(
        &mut conn,
        std::path::Path::new(&path),
        depth,
        |done, added| {
            let _ = app.emit("scan://progress", (done, added));
        },
    );
    let _ = app.emit("scan://done", summary.added);
    Ok(ScanReport {
        root: path,
        added: summary.added,
        skipped: summary.skipped,
        failed: summary.failed,
    })
}

/// 拖进来的路径：目录整目录入库；单个音频文件只登记这一首；
/// .cue 退回扫它所在目录（分轨要同目录的镜像才能拆）
/// remember_root = false 时只入库、不记成根，拖动进来的文件夹就不会跑到「我的音乐」下面
fn import_into<F>(
    conn: &mut rusqlite::Connection,
    paths: &[String],
    depth: usize,
    remember_root: bool,
    progress: &mut F,
) -> Result<(usize, usize, usize, String), String>
where
    F: FnMut(usize, usize) + Send,
{
    let mut added = 0;
    let mut skipped = 0;
    let mut failed = 0;
    let mut label = String::new();

    for p in paths {
        let path = std::path::Path::new(p);
        db::clear_ignored(conn, p).map_err(|e| e.to_string())?;
        if path.is_dir() {
            if remember_root {
                db::add_root(conn, p).map_err(|e| e.to_string())?;
            }
            let s = scan::scan_dir(conn, path, depth, |done, got| progress(done, got));
            added += s.added;
            skipped += s.skipped;
            failed += s.failed;
        } else if scan::is_cue_path(path) {
            if let Some(dir) = path.parent() {
                let s = scan::scan_dir(conn, dir, depth, |done, got| progress(done, got));
                added += s.added;
                skipped += s.skipped;
                failed += s.failed;
            }
        } else if scan::is_audio_path(path) {
            let s = scan::scan_files(conn, &[path.to_path_buf()]);
            added += s.added;
            skipped += s.skipped;
            failed += s.failed;
        } else {
            skipped += 1;
        }
        if label.is_empty() {
            label = p.clone();
        }
    }
    Ok((added, skipped, failed, label))
}

#[tauri::command]
fn import_paths(
    app: AppHandle,
    state: State<Db>,
    paths: Vec<String>,
    depth: Option<usize>,
    remember_root: Option<bool>,
) -> Result<ScanReport, String> {
    let mut conn = state.0.lock().map_err(|e| e.to_string())?;
    let mut emit = |done: usize, got: usize| {
        let _ = app.emit("scan://progress", (done, got));
    };
    let depth = depth.unwrap_or(scan::DEFAULT_DEPTH);
    let (added, skipped, failed, label) =
        import_into(&mut conn, &paths, depth, remember_root.unwrap_or(true), &mut emit)?;
    let _ = app.emit("scan://done", added);
    Ok(ScanReport {
        root: label,
        added,
        skipped,
        failed,
    })
}

/// 拖放这类只在真窗口里才发生的行为，出问题时靠它留痕
#[tauri::command]
fn debug_log(msg: String) {
    let dir = std::env::var("LOCALAPPDATA")
        .map(|p| std::path::PathBuf::from(p).join("MusicPlayer"))
        .unwrap_or_else(|_| std::path::PathBuf::from("."));
    let _ = std::fs::create_dir_all(&dir);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("debug.log"))
    {
        use std::io::Write;
        let _ = writeln!(f, "[{stamp}] {msg}");
    }
}

#[tauri::command]
fn player_play(state: State<Playback>, path: String, start_ms: Option<i64>) -> Result<(), String> {
    state.0.play(&path, start_ms.unwrap_or(0))
}

#[tauri::command]
fn player_pause(state: State<Playback>) {
    state.0.pause();
}

#[tauri::command]
fn player_resume(state: State<Playback>) {
    state.0.resume();
}

#[tauri::command]
fn player_stop(state: State<Playback>) {
    state.0.stop();
}

#[tauri::command]
fn player_position(state: State<Playback>) -> u64 {
    state.0.position_ms()
}

#[tauri::command]
fn player_set_volume(state: State<Playback>, db: State<Db>, volume: f32) -> Result<(), String> {
    state.0.set_volume(volume);
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    db::set_setting(&conn, "volume", &format!("{volume:.3}")).map_err(|e| e.to_string())
}

#[tauri::command]
fn player_volume(state: State<Playback>) -> f32 {
    state.0.volume_current()
}

/// 频谱频段能量（0..1），前端每帧来取一次
#[tauri::command]
fn player_spectrum(state: State<Playback>) -> Vec<f32> {
    state.0.spectrum()
}

#[derive(Serialize)]
pub struct EqPresetInfo {
    id: String,
    name: String,
    note: String,
    gains: Vec<f32>,
}

#[tauri::command]
fn eq_presets() -> Vec<EqPresetInfo> {
    player::EQ_PRESETS
        .iter()
        .map(|p| EqPresetInfo {
            id: p.id.to_string(),
            name: p.name.to_string(),
            note: p.note.to_string(),
            gains: p.gains.to_vec(),
        })
        .collect()
}

#[derive(Serialize)]
pub struct EqState {
    preset: String,
    gains: Vec<f32>,
}

/// 回读当前均衡器：前端启动时按它回填界面高亮和推子，避免再从前端本地存储反推
#[tauri::command]
fn eq_current(state: State<Playback>) -> EqState {
    EqState {
        preset: state.0.eq_preset_id(),
        gains: state.0.eq_gains().to_vec(),
    }
}

/// 换均衡器预设：立刻生效，并存进 settings 供下次启动沿用
#[tauri::command]
fn player_set_eq(state: State<Playback>, db: State<Db>, id: String) -> Result<(), String> {
    state.0.set_eq(&id);
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    db::set_setting(&conn, "eq_preset", &id).map_err(|e| e.to_string())
}

/// 自定义均衡：十段增益（dB）。存成 "a,b,c,..." 落在 settings 里，重启照旧
#[tauri::command]
fn player_set_eq_gains(state: State<Playback>, db: State<Db>, gains: Vec<f32>) -> Result<(), String> {
    let clean = player::sanitize_eq_gains(&gains);
    state.0.set_eq_gains(clean);
    let text = clean
        .iter()
        .map(|g| format!("{g:.2}"))
        .collect::<Vec<_>>()
        .join(",");
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    db::set_setting(&conn, "eq_custom", &text).map_err(|e| e.to_string())?;
    db::set_setting(&conn, "eq_preset", "custom").map_err(|e| e.to_string())
}

fn parse_eq_gains(text: &str) -> [f32; 10] {
    let raw: Vec<f32> = text.split(',').filter_map(|s| s.trim().parse().ok()).collect();
    player::sanitize_eq_gains(&raw)
}

#[tauri::command]
fn player_error(state: State<Playback>) -> Option<String> {
    state.0.last_error()
}

/// 网络盘上的歌先拷到本地缓存，返回真正可以播的路径；本地文件原样返回
#[tauri::command(async)]
fn prepare_track(path: String) -> String {
    warm::prepare(&path)
}

#[tauri::command]
fn media_assets(state: State<media::MediaCache>, path: String) -> media::Assets {
    media::cached(&state, &path)
}

/// 在线歌词：先走开放开源源，自用构建再回落私有源；
/// dur_ms 是本机这版的时长，用它把同名不同版本的词筛掉（原唱词贴到翻唱上必然错位）
#[tauri::command]
async fn lyrics_online(title: String, artist: String, dur_ms: Option<i64>) -> Option<media::OnlineLyrics> {
    let dur = dur_ms.unwrap_or(0);
    tauri::async_runtime::spawn_blocking(move || online::fetch_lyrics(&title, &artist, dur))
        .await
        .ok()
        .flatten()
}

/// 在线封面：开放源优先，私有源回落；抓到的图缓存在
/// %LOCALAPPDATA%\MusicPlayer\covers，不写回音乐目录
#[tauri::command]
async fn cover_online(
    title: String,
    artist: String,
    album: String,
    strict: Option<bool>,
) -> Option<media::OnlineCover> {
    let strict = strict.unwrap_or(true);
    tauri::async_runtime::spawn_blocking(move || online::fetch_cover(&title, &artist, &album, strict))
        .await
        .ok()
        .flatten()
}

/// 清空联网封面缓存（含没找到的记录），返回删掉的文件数
#[tauri::command]
fn cover_cache_clear() -> usize {
    online::clear_covers()
}

// ---------- 工具菜单：格式转换 / CD 抓轨 / 任务中心 ----------

#[tauri::command]
fn tools_jobs() -> Vec<tools::Job> {
    tools::list()
}

/// 把一个或多个文件排进转换队列，返回入队条数
#[tauri::command]
fn tools_convert(files: Vec<String>, target: String, out_dir: String) -> Result<usize, String> {
    tools::add_convert(files, target, out_dir)
}

/// 光驱探测：返回(盘符与轨道, 当前 ffmpeg 能不能读 CD)
#[tauri::command]
fn tools_cd_scan() -> (Vec<tools::CdDrive>, bool) {
    tools::cd_scan()
}

#[tauri::command]
fn tools_cd_rip(letter: String, indexes: Vec<usize>, target: String, out_dir: String) -> Result<usize, String> {
    tools::add_cd(letter, indexes, target, out_dir)
}

#[tauri::command]
fn tools_cancel(id: u64) {
    tools::cancel(id);
}

#[tauri::command]
fn tools_clear_finished() {
    tools::clear_finished();
}

pub fn cli_play(path: &str, seconds: u64, start_ms: i64) -> String {
    let p = player::PlayerHandle::spawn();
    p.set_volume(0.25);
    warm::init();
    let local = warm::prepare(path);
    if let Err(e) = p.play(&local, start_ms) {
        return format!("{{\"error\":\"{}\"}}", e.replace('"', "'"));
    }
    let mut first = 0u64;
    let started = std::time::Instant::now();
    while started.elapsed().as_millis() < 10_000 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        first = p.position_ms();
        if first > 0 || p.last_error().is_some() {
            break;
        }
    }
    let cue_ms = p.position_ms();
    std::thread::sleep(std::time::Duration::from_secs(seconds));
    let pos2 = p.position_ms();
    let playing = p.is_playing();
    let ended = p.take_ended();
    let err = p.last_error().unwrap_or_default().replace('"', "'");
    p.stop();
    format!(
        "{{\"ok\":true,\"playing\":{},\"first_ms\":{},\"startup_ms\":{},\"pos_after\":{},\"ended\":{},\"error\":\"{}\"}}",
        playing,
        cue_ms,
        started.elapsed().as_millis(),
        pos2,
        ended,
        err
    )
}

pub fn cli_audio_info() -> String {
    player::device_info()
}

/// 频谱自查：静音播一小段，把每次取到的频段能量打成一行，用来确认数据是活的
pub fn cli_spectrum(path: &str, seconds: u64) -> String {
    let p = player::PlayerHandle::spawn();
    p.set_volume(0.0);
    warm::init();
    let local = warm::prepare(path);
    if let Err(e) = p.play(&local, 0) {
        return format!("{{\"error\":\"{}\"}}", e.replace('"', "'"));
    }
    let mut rows: Vec<String> = Vec::new();
    let started = std::time::Instant::now();
    while started.elapsed().as_secs() < seconds.max(1) {
        std::thread::sleep(std::time::Duration::from_millis(400));
        let bands = p.spectrum();
        let peak = bands.iter().fold(0.0f32, |a, b| a.max(*b));
        let sum: f32 = bands.iter().sum();
        let peak_idx = bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .map(|(i, _)| i)
            .unwrap_or(0);
        rows.push(format!(
            "{{\"ms\":{},\"peak\":{:.3},\"peak_band\":{},\"sum\":{:.2},\"len\":{}}}",
            p.position_ms(),
            peak,
            peak_idx,
            sum,
            bands.len()
        ));
    }
    let err = p.last_error().unwrap_or_default().replace('"', "'");
    p.stop();
    format!(
        "{{\"ok\":true,\"frames\":[{}],\"error\":\"{}\"}}",
        rows.join(","),
        err
    )
}

pub fn cli_import(paths: &[String]) -> String {
    let mut conn = match db::open() {
        Ok(c) => c,
        Err(e) => return format!("{{\"error\":\"{}\"}}", e),
    };
    let mut noop = |_: usize, _: usize| {};
    match import_into(&mut conn, paths, scan::DEFAULT_DEPTH, true, &mut noop) {
        Ok((added, skipped, failed, _)) => format!(
            "{{\"added\":{},\"skipped\":{},\"failed\":{}}}",
            added, skipped, failed
        ),
        Err(e) => format!("{{\"error\":\"{}\"}}", e),
    }
}

pub fn cli_scan(path: &str) -> String {
    let mut conn = match db::open() {
        Ok(c) => c,
        Err(e) => return format!("{{\"error\":\"{}\"}}", e),
    };
    if let Err(e) = db::clear_ignored(&conn, path) {
        return format!("{{\"error\":\"{}\"}}", e);
    }
    let summary = scan::scan_dir(
        &mut conn,
        std::path::Path::new(path),
        scan::DEFAULT_DEPTH,
        |_, _| {},
    );
    format!(
        "{{\"added\":{},\"skipped\":{},\"failed\":{}}}",
        summary.added, summary.skipped, summary.failed
    )
}

pub fn cli_assets(path: &str) -> String {
    let a = media::resolve(path);
    let sample: Vec<String> = a
        .lyrics
        .iter()
        .take(3)
        .map(|l| format!("{}|{}", l.ms, l.text.replace('"', "'")))
        .collect();
    format!(
        "{{\"cover\":{},\"cover_len\":{},\"cover_from\":\"{}\",\"lyrics\":{},\"lyrics_from\":\"{}\",\"sample\":[{}]}}",
        a.cover.is_some(),
        a.cover.as_ref().map(|c| c.len()).unwrap_or(0),
        a.cover_from,
        a.lyrics.len(),
        a.lyrics_from,
        sample
            .iter()
            .map(|s| format!("\"{}\"", s))
            .collect::<Vec<_>>()
            .join(",")
    )
}

pub fn cli_lyrics(title: &str, artist: &str, dur_ms: i64) -> String {
    match online::fetch_lyrics(title, artist, dur_ms) {
        Some(hit) => {
            let sample: Vec<String> = hit
                .lines
                .iter()
                .take(3)
                .map(|l| format!("{}|{}", l.ms, l.text.replace('"', "'")))
                .collect();
            format!(
                "{{\"found\":true,\"lines\":{},\"from_artist\":\"{}\",\"from_dur_ms\":{},\"suspect\":{},\"sample\":[\"{}\"]}}",
                hit.lines.len(),
                hit.artist,
                hit.dur_ms,
                hit.suspect,
                sample.join("\",\"")
            )
        }
        None => "{\"found\":false,\"lines\":0}".to_string(),
    }
}

pub fn cli_cover(title: &str, artist: &str, album: &str) -> String {
    let strict = std::env::var("QINGFENG_COVER_LOOSE").is_err();
    match online::fetch_cover(title, artist, album, strict) {
        Some(c) => format!(
            "{{\"found\":true,\"from\":\"{}\",\"base64_len\":{}}}",
            c.from,
            c.data.len()
        ),
        None => "{\"found\":false}".to_string(),
    }
}

/// 命令行版自检：判定和规格打出来，频谱图只报字节数，不往终端刷几十万字符
pub fn cli_inspect(path: &str) -> String {
    match inspect::inspect(path, true) {
        Ok(r) => serde_json::json!({
            "name": r.name,
            "format": r.format,
            "sampleRate": r.sample_rate,
            "bits": r.bits,
            "channels": r.channels,
            "durationMs": r.duration_ms,
            "sizeBytes": r.size_bytes,
            "bitrateKbps": r.bitrate_kbps,
            "verdict": r.verdict,
            "tone": r.tone,
            "note": r.note,
            "fullDb": r.full_db,
            "edgeHz": r.edge_hz,
            "probes": r.probes.iter().map(|p| serde_json::json!({
                "hz": p.hz, "db": p.db
            })).collect::<Vec<_>>(),
            "spectrumBytes": r.spectrum.len(),
            "cached": r.cached
        })
        .to_string(),
        Err(e) => serde_json::json!({ "error": e }).to_string(),
    }
}

/// 命令行版导记录：把规格与实测数据写成 txt，只存结果
pub fn cli_inspect_txt(path: &str, dest: &str) -> String {
    match inspect::export_report(path, dest) {
        Ok(p) => serde_json::json!({ "ok": p }).to_string(),
        Err(e) => serde_json::json!({ "error": e }).to_string(),
    }
}

/// 命令行版分堆：扫一个目录，打一张表出来（校准和给别人复核时用）
pub fn cli_sweep(dir: &str) -> String {
    match inspect::sweep_dir(std::path::Path::new(dir), |_, _, _, _| {}) {
        Ok(rows) => serde_json::json!({
            "count": rows.len(),
            "rows": rows.iter().map(|r| serde_json::json!({
                "name": r.name,
                "class": r.class,
                "format": r.format,
                "sampleRate": r.sample_rate,
                "bits": r.bits,
                "edgeHz": r.edge_hz,
                "fullDb": r.full_db,
                "clipStart": r.clip_start,
                "probes": r.probes,
                "path": r.path,
            })).collect::<Vec<_>>(),
        })
        .to_string(),
        Err(e) => serde_json::json!({ "error": e }).to_string(),
    }
}

/// 批量版：扫一个目录（含子目录）把判定打成一张表，拿来做样本校准用
pub fn cli_inspect_all(dir: &str) -> String {
    let root = std::path::Path::new(dir);
    if !root.is_dir() {
        return serde_json::json!({ "error": "不是目录" }).to_string();
    }
    let exts = ["flac", "wav", "aif", "aiff", "ape", "mp3", "m4a", "ogg", "dsf", "dff", "wv"];
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                if exts.contains(&ext.to_lowercase().as_str()) {
                    files.push(p);
                }
            }
        }
    }
    files.sort();
    let mut out = Vec::new();
    for p in files {
        let path = p.to_string_lossy().to_string();
        match inspect::measure(&path) {
            Ok(r) => out.push(serde_json::json!({
                "name": r.name,
                "format": r.format,
                "sampleRate": r.sample_rate,
                "bits": r.bits,
                "bitrateKbps": r.bitrate_kbps,
                "verdict": r.verdict,
                "fullDb": r.full_db,
                "edgeHz": r.edge_hz,
                "probes": r.probes.iter().map(|x| serde_json::json!({
                    "hz": x.hz, "db": x.db
                })).collect::<Vec<_>>(),
            })),
            Err(e) => out.push(serde_json::json!({ "name": path, "error": e })),
        }
    }
    serde_json::json!({ "count": out.len(), "items": out }).to_string()
}

// ---------- 网络曲目缓存（占用 / 清空 / 上限 / 位置） ----------
#[tauri::command]
fn cache_info() -> warm::CacheInfo {
    warm::info()
}

/// 这首是不是在网络盘上：前端据此把「解码中」换成「正在读取网络盘」
#[tauri::command]
fn path_is_remote(path: String) -> bool {
    warm::is_remote(&path)
}

/// 当前构建额外接受的容器扩展名：公开构建为空，自用构建带上加密容器。
/// 界面据此放宽文件选择框——同一个前端包，靠后端告诉它这次能选什么。
#[tauri::command]
fn extra_input_exts() -> Vec<String> {
    #[cfg(feature = "ncm")]
    {
        vec!["ncm".to_string()]
    }
    #[cfg(not(feature = "ncm"))]
    {
        Vec::new()
    }
}

// ---------- 规格自检：容器规格 + 高频上界 + 全曲频谱图 ----------

/// 只认标准音频文件：加密容器不在这一步解，得先由私有模块倒出来再交给它
/// fixed 是频谱图的画法：true 走统一 99kHz 尺子，false 贴着文件自己的上限画
#[tauri::command]
fn inspect_audio(path: String, fixed: bool) -> Result<inspect::Report, String> {
    inspect::inspect(&path, fixed)
}

#[tauri::command]
fn inspect_clear_cache() -> usize {
    inspect::clear_cache()
}

/// 把这次的频谱图存成 png：界面上点一下就能留着，不用再截屏
#[tauri::command]
fn inspect_export_spectrum(path: String, dest: String, fixed: bool) -> Result<String, String> {
    inspect::export_spectrum(&path, &dest, fixed)
}

/// 把规格与实测数据存成 txt：只存结果，不替你下结论
#[tauri::command]
fn inspect_export_report(path: String, dest: String) -> Result<String, String> {
    inspect::export_report(&path, &dest)
}

/// 上一次分堆的结果留在内存里，导出 CSV 时不用再扫一遍
static LAST_SWEEP: std::sync::Mutex<Option<Vec<inspect::SweepRow>>> = std::sync::Mutex::new(None);

/// 曲库分堆：扫一整个目录，把容器装得下高码的文件分成真有料 / CD 升采样两堆
#[tauri::command]
fn inspect_sweep(app: AppHandle, root: String) -> Result<Vec<inspect::SweepRow>, String> {
    let rows = inspect::sweep_dir(std::path::Path::new(&root), |done, total, stage, name| {
        let _ = app.emit("inspect://sweep-progress", (done, total, stage, name));
    })?;
    let _ = app.emit("inspect://sweep-done", rows.len());
    if let Ok(mut guard) = LAST_SWEEP.lock() {
        *guard = Some(rows.clone());
    }
    Ok(rows)
}

#[tauri::command]
fn inspect_export_sweep(dest: String) -> Result<String, String> {
    let guard = LAST_SWEEP.lock().map_err(|e| e.to_string())?;
    let rows = guard.as_ref().ok_or_else(|| "还没有扫描结果".to_string())?;
    inspect::export_sweep(rows, &dest)
}

#[tauri::command]
fn cache_clear() -> u64 {
    warm::clear()
}

/// 改上限（MB）：写进设置、当场按新值收一遍，再回报最新占用
#[tauri::command]
fn cache_set_limit(state: State<Db>, mb: u64) -> Result<warm::CacheInfo, String> {
    if mb < 256 {
        return Err("上限太小了，至少给 256MB".to_string());
    }
    {
        let conn = state.0.lock().map_err(|e| e.to_string())?;
        db::set_setting(&conn, "cache_limit_mb", &mb.to_string()).map_err(|e| e.to_string())?;
    }
    warm::configure(mb * 1024 * 1024, None);
    warm::trim_now();
    Ok(warm::info())
}

/// 换缓存位置：先把现有副本搬过去，搬完才写设置，避免设置指向一个空目录
#[tauri::command]
fn cache_set_dir(state: State<Db>, dir: String) -> Result<warm::CacheInfo, String> {
    let p = std::path::PathBuf::from(dir.trim());
    if p.as_os_str().is_empty() {
        return Err("目录不能为空".to_string());
    }
    warm::relocate(&p)?;
    {
        let conn = state.0.lock().map_err(|e| e.to_string())?;
        db::set_setting(&conn, "cache_dir", &p.to_string_lossy()).map_err(|e| e.to_string())?;
    }
    Ok(warm::info())
}

// ---------- 用户自建的收藏夹 ----------

#[tauri::command]
fn collections_list(state: State<Db>) -> Result<Vec<db::Collection>, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    db::list_collections(&conn).map_err(|e| e.to_string())
}

/// 新建收藏夹：只给名字；同名视为"就用那个"，不重复建
#[tauri::command]
fn collection_create(state: State<Db>, name: String) -> Result<i64, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("收藏名字不能为空".to_string());
    }
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    db::create_collection(&conn, name).map_err(|e| e.to_string())
}

#[tauri::command]
fn collection_ids(state: State<Db>, id: i64) -> Result<Vec<i64>, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    db::collection_ids(&conn, id).map_err(|e| e.to_string())
}

#[tauri::command]
fn collection_add(state: State<Db>, id: i64, ids: Vec<i64>) -> Result<usize, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    db::collection_add(&conn, id, &ids).map_err(|e| e.to_string())
}

#[tauri::command]
fn collection_remove(state: State<Db>, id: i64, ids: Vec<i64>) -> Result<usize, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    db::collection_remove(&conn, id, &ids).map_err(|e| e.to_string())
}

/// 收藏夹里拖拽排序：前端把整条新顺序发过来，这里整体重写 pos
#[tauri::command]
fn collection_reorder(state: State<Db>, id: i64, ids: Vec<i64>) -> Result<(), String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    db::collection_reorder(&conn, id, &ids).map_err(|e| e.to_string())
}

/// 删整个收藏夹（只是分组，曲库和文件都不动）；撤销靠 5 秒内的快照
#[tauri::command]
fn collection_delete(state: State<Db>, undo: State<Undo>, id: i64) -> Result<usize, String> {
    let conn = state.0.lock().map_err(|e| e.to_string())?;
    let (name, ids) = db::delete_collection(&conn, id).map_err(|e| e.to_string())?;
    if let Ok(mut slot) = undo.0.lock() {
        *slot = Some(UndoData::Collection(name, ids.clone()));
    }
    Ok(ids.len())
}

pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let conn = db::open().expect("无法打开曲库数据库");
            // 缓存设置存在库里：上限（MB）与目录，启动时按它配置，缺省走 10GB + LOCALAPPDATA
            let mut limit_mb = db::get_setting(&conn, "cache_limit_mb")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(DEFAULT_CACHE_MB);
            // 老版本的默认是 3GB：库里还是这个数说明用户没动过，跟着换成新默认
            if limit_mb == LEGACY_CACHE_MB {
                limit_mb = DEFAULT_CACHE_MB;
                let _ = db::set_setting(&conn, "cache_limit_mb", &limit_mb.to_string());
            }
            let dir = db::get_setting(&conn, "cache_dir")
                .filter(|v| !v.trim().is_empty())
                .map(std::path::PathBuf::from);
            warm::configure(limit_mb * 1024 * 1024, dir);
            let eq_preset = db::get_setting(&conn, "eq_preset").unwrap_or_else(|| "flat".into());
            let eq_custom = db::get_setting(&conn, "eq_custom").unwrap_or_default();
            let saved_volume = db::get_setting(&conn, "volume").and_then(|v| v.parse::<f32>().ok());
            app.manage(Db(Mutex::new(conn)));
            app.manage(Undo(Mutex::new(None)));
            let playback = Playback(player::PlayerHandle::spawn());
            if eq_preset == "custom" {
                playback.0.set_eq_gains(parse_eq_gains(&eq_custom));
            } else {
                playback.0.set_eq(&eq_preset);
            }
            if let Some(v) = saved_volume {
                playback.0.set_volume(v);
            }
            app.manage(playback);
            app.manage(media::MediaCache(Mutex::new(std::collections::HashMap::new())));

            // 网络曲目的本地缓存放久了会占地方，开一次清一次过期件
            warm::init();
            std::thread::spawn(warm::sweep);

            // 一首歌真放完时由后端发事件，前端不用再靠轮询拿位置猜结尾
            let handle = app.handle().clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_millis(150));
                let playback = handle.state::<Playback>();
                if playback.0.take_ended() {
                    let _ = handle.emit("player://ended", ());
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_tracks,
            list_roots,
            set_favorite,
            list_playlist,
            playlist_add,
            playlist_remove,
            playlist_clear,
            remove_tracks,
            remove_scope,
            undo_last,
            cache_info,
            path_is_remote,
            extra_input_exts,
            inspect_audio,
            inspect_clear_cache,
            inspect_export_spectrum,
            inspect_export_report,
            inspect_sweep,
            inspect_export_sweep,
            cache_clear,
            cache_set_limit,
            cache_set_dir,
            collections_list,
            collection_create,
            collection_ids,
            collection_add,
            collection_remove,
            collection_reorder,
            collection_delete,
            scan_dir,
            import_paths,
            debug_log,
            player_play,
            player_pause,
            player_resume,
            player_stop,
            player_position,
            player_set_volume,
            player_volume,
            eq_current,
            player_spectrum,
            eq_presets,
            player_set_eq,
            player_set_eq_gains,
            player_error,
            prepare_track,
            media_assets,
            lyrics_online,
            cover_online,
            cover_cache_clear,
            tools_jobs,
            tools_convert,
            tools_cd_scan,
            tools_cd_rip,
            tools_cancel,
            tools_clear_finished
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    // 退出时把 ffmpeg 子进程和音频流一起收掉，避免残留进程占着文件与声卡
    app.run(|handle, event| {
        if let tauri::RunEvent::Exit = event {
            let playback = handle.state::<Playback>();
            playback.0.stop();
        }
    });
}
