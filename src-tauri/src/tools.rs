//! 工具菜单：格式转换、CD 抓轨，以及给这些活排队的任务中心。
//!
//! 任务只活在内存里，重启就清空——它们对应的都是"一次性的活"，没有跨会话的必要；
//! 真正要看结果的东西（转好的文件、抓出来的轨）落在用户自己选的目录里。
//! 每个任务串行跑：ffmpeg 单文件本身已经能吃满机械盘的带宽，多开只会互相拖。

use serde::Serialize;
use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::player;

/// 任务状态：排队、正在跑、成功、失败、被取消
const QUEUED: &str = "queued";
const RUNNING: &str = "running";
const DONE: &str = "done";
const FAILED: &str = "failed";
const CANCELED: &str = "canceled";

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: u64,
    /// convert / cd
    pub kind: String,
    pub name: String,
    pub state: String,
    /// 0..1，未知时给 -1 让前端显示忙等
    pub progress: f32,
    /// 成功时是落盘路径，失败时是原因
    pub note: String,
    #[serde(skip)]
    target: String,
    #[serde(skip)]
    out_dir: String,
    #[serde(skip)]
    source: Vec<String>,
}

fn jobs() -> &'static Mutex<Vec<Job>> {
    static JOBS: OnceLock<Mutex<Vec<Job>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(Vec::new()))
}

fn canceled() -> &'static Mutex<HashSet<u64>> {
    static SET: OnceLock<Mutex<HashSet<u64>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

fn running() -> &'static Mutex<bool> {
    static B: OnceLock<Mutex<bool>> = OnceLock::new();
    B.get_or_init(|| Mutex::new(false))
}

fn seq() -> &'static AtomicU64 {
    static N: AtomicU64 = AtomicU64::new(1);
    &N
}

fn next_id() -> u64 {
    seq().fetch_add(1, Ordering::Relaxed)
}

pub fn list() -> Vec<Job> {
    jobs()
        .lock()
        .map(|v| v.clone())
        .unwrap_or_default()
}

fn update<F: FnOnce(&mut Job)>(id: u64, f: F) {
    if let Ok(mut v) = jobs().lock() {
        if let Some(j) = v.iter_mut().find(|j| j.id == id) {
            f(j);
        }
    }
}

fn is_canceled(id: u64) -> bool {
    canceled().lock().map(|s| s.contains(&id)).unwrap_or(false)
}

/// 把 ffmpeg / ffprobe 路径暴露出来：转换这边要跑一次探测时长，抓轨还要判断构建能力
fn ffmpeg() -> Result<PathBuf, String> {
    player::ffmpeg_path().ok_or_else(|| "没找到 ffmpeg.exe，转换和抓轨都要靠它".to_string())
}

/// 输出扩展名与编码器：只留没有专利池的几样（AAC、WMA 一律不放）
fn target_spec(target: &str) -> Result<(&'static str, &'static str), String> {
    Ok(match target {
        "flac" => ("flac", "flac"),
        "alac" => ("m4a", "alac"),
        "wav" => ("wav", "pcm_s24le"),
        "aiff" => ("aiff", "pcm_s24be"),
        "mp3" => ("mp3", "libmp3lame"),
        "ogg" => ("ogg", "libvorbis"),
        other => return Err(format!("不支持的输出格式：{other}")),
    })
}

/// 从 ffmpeg 的 stderr 里抠出总时长（毫秒）。读不出来就返回 None，进度条退化成忙等
fn probe_duration_ms(src: &Path) -> Option<u64> {
    let out = Command::new(ffmpeg().ok()?)
        .arg("-hide_banner")
        .arg("-i")
        .arg(src)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .creation_flags_no_window()
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let line = text.lines().find(|l| l.trim_start().starts_with("Duration:"))?;
    let stamp = line.split("Duration:").nth(1)?.split(',').next()?.trim();
    let mut parts = stamp.split(':');
    let h: f64 = parts.next()?.trim().parse().ok()?;
    let m: f64 = parts.next()?.trim().parse().ok()?;
    let s: f64 = parts.next()?.trim().parse().ok()?;
    Some(((h * 3600.0 + m * 60.0 + s) * 1000.0) as u64)
}

/// 同名文件已存在时加 -1、-2，别把用户原来的东西盖掉
fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut n = 0;
    loop {
        let name = if n == 0 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem}-{n}.{ext}")
        };
        let p = dir.join(name);
        if !p.exists() {
            return p;
        }
        n += 1;
        if n > 999 {
            return p;
        }
    }
}

// ---------- 格式转换 ----------

/// 用户点"开始转换"：把文件排进队列，返回新加了几条
pub fn add_convert(files: Vec<String>, target: String, out_dir: String) -> Result<usize, String> {
    target_spec(&target)?;
    let files: Vec<String> = files.into_iter().filter(|f| !f.trim().is_empty()).collect();
    if files.is_empty() {
        return Err("没有选中要转换的文件".into());
    }
    let mut v = jobs().lock().map_err(|e| e.to_string())?;
    let mut added = 0;
    for f in files {
        let name = Path::new(&f)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| f.clone());
        v.push(Job {
            id: next_id(),
            kind: "convert".into(),
            name,
            state: QUEUED.into(),
            progress: 0.0,
            note: String::new(),
            target: target.clone(),
            out_dir: out_dir.clone(),
            source: vec![f],
        });
        added += 1;
    }
    drop(v);
    kick();
    Ok(added)
}

/// 起一个 worker：已经在跑就直接返回，不重复开线程
fn kick() {
    let mut guard = match running().lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    if *guard {
        return;
    }
    *guard = true;
    drop(guard);
    std::thread::spawn(|| {
        loop {
            let job = {
                let mut v = match jobs().lock() {
                    Ok(v) => v,
                    Err(_) => break,
                };
                match v.iter_mut().find(|j| j.state == QUEUED) {
                    Some(j) => {
                        j.state = RUNNING.into();
                        j.progress = 0.0;
                        Some((j.id, j.kind.clone(), j.target.clone(), j.out_dir.clone(), j.source.clone()))
                    }
                    None => None,
                }
            };
            let Some((id, kind, target, out_dir, source)) = job else { break };
            if is_canceled(id) {
                update(id, |j| {
                    j.state = CANCELED.into();
                    j.note = "已取消".into();
                });
                continue;
            }
            let result = match kind.as_str() {
                "convert" => run_convert(id, &target, &out_dir, &source),
                "cd" => run_cd(id, &target, &out_dir, &source),
                _ => Err("未知任务类型".to_string()),
            };
            match result {
                Ok(note) => update(id, |j| {
                    j.state = if is_canceled(j.id) { CANCELED.into() } else { DONE.into() };
                    j.progress = 1.0;
                    j.note = note;
                }),
                Err(e) => update(id, |j| {
                    let canceled = is_canceled(j.id);
                    j.state = if canceled { CANCELED.into() } else { FAILED.into() };
                    j.note = if canceled { "已取消".to_string() } else { e };
                }),
            }
        }
        if let Ok(mut running) = running().lock() {
            *running = false;
        }
    });
}

fn run_convert(id: u64, target: &str, out_dir: &str, source: &[String]) -> Result<String, String> {
    let (ext, codec) = target_spec(target)?;
    let src = PathBuf::from(&source[0]);
    let dir = PathBuf::from(out_dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("建不了输出目录：{e}"))?;

    // 加密容器先解出真正的音频再交给 ffmpeg；这份临时文件用完就删。
    // 只有自用构建（带私有特性）才认这个扩展名，对外构建连判断都不做。
    #[allow(unused_mut)]
    let mut tmp: Option<PathBuf> = None;
    #[allow(unused_mut)]
    let mut input = src.clone();
    #[cfg(feature = "ncm")]
    {
        if src.extension().map(|e| e.eq_ignore_ascii_case("ncm")).unwrap_or(false) {
            let out = crate::ncm::decode(&src, &dir.join(format!("{id}-ncm-src")))?;
            input = out.clone();
            tmp = Some(out);
        }
    }

    // 文件名按用户丢进来的原文件取，别让解码临时名露到成品上
    let stem = src
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| format!("track{id}"));
    let out_path = unique_path(&dir, &stem, ext);
    let total = probe_duration_ms(&input);
    let ff = ffmpeg()?;

    let mut cmd = Command::new(ff);
    cmd.arg("-hide_banner")
        .arg("-y")
        .arg("-i")
        .arg(&input)
        .arg("-map")
        .arg("0:a:0")
        .arg("-vn")
        .arg("-sn")
        .arg("-dn")
        .arg("-map_metadata")
        .arg("0")
        .arg("-c:a")
        .arg(codec);
    match target {
        "mp3" => {
            cmd.arg("-q:a").arg("2");
            cmd.arg("-id3v2_version").arg("3");
        }
        "ogg" => {
            cmd.arg("-q:a").arg("6");
        }
        _ => {}
    }
    cmd.arg("-progress").arg("pipe:1").arg("-nostats").arg(&out_path);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags_no_window();

    let mut child = cmd.spawn().map_err(|e| format!("启动 ffmpeg 失败：{e}"))?;
    let stdout = child.stdout.take().ok_or("读不到 ffmpeg 输出")?;
    let reader = BufReader::new(stdout);
    for line in reader.lines().map_while(Result::ok) {
        if is_canceled(id) {
            let _ = child.kill();
            let _ = std::fs::remove_file(&out_path);
            return Err("已取消".into());
        }
        if let Some(rest) = line.strip_prefix("out_time_ms=") {
            if let (Ok(us), Some(total)) = (rest.trim().parse::<u64>(), total) {
                if total > 0 {
                    let p = (us as f32 / 1000.0 / total as f32).clamp(0.0, 0.99);
                    update(id, |j| j.progress = p);
                }
            }
        }
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if let Some(t) = tmp.as_ref() {
        let _ = std::fs::remove_file(t);
    }
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr);
        let tail: String = text.lines().rev().take(4).collect::<Vec<_>>().join(" / ");
        let _ = std::fs::remove_file(&out_path);
        return Err(if tail.is_empty() {
            format!("ffmpeg 退出码 {}", out.status.code().unwrap_or(-1))
        } else {
            tail
        });
    }
    Ok(out_path.to_string_lossy().to_string())
}

// ---------- CD 抓轨 ----------

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CdDrive {
    pub letter: String,
    pub label: String,
    /// 盘上的音轨文件名，空 = 无盘或不是音频 CD
    pub tracks: Vec<String>,
}

/// 光驱探测：枚举盘符里能读出 .cda 的就算音频 CD。
/// 不碰 Windows 的光驱 API，插着盘就能认，拔了就自然消失。
pub fn cd_scan() -> (Vec<CdDrive>, bool) {
    let mut drives = Vec::new();
    for c in b'D'..=b'Z' {
        let letter = format!("{}:", c as char);
        let root = format!("{letter}\\");
        let Ok(rd) = std::fs::read_dir(&root) else { continue };
        let mut cda: Vec<String> = rd
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.to_lowercase().ends_with(".cda"))
            .collect();
        if cda.is_empty() {
            continue;
        }
        cda.sort();
        drives.push(CdDrive {
            letter: letter.clone(),
            label: format!("{letter} 音频 CD"),
            tracks: cda,
        });
    }
    (drives, ffmpeg_can_read_cd())
}

/// 抓轨要靠 ffmpeg 的 libcdio 输入：我们这份 LGPL 构建里通常没编进去，得如实告诉用户
fn ffmpeg_can_read_cd() -> bool {
    let Ok(ff) = ffmpeg() else { return false };
    let Ok(out) = Command::new(ff)
        .arg("-hide_banner")
        .arg("-formats")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags_no_window()
        .output()
    else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
    text.contains("libcdio") || text.contains(" cdda ")
}

/// 抓轨任务：一条任务对应整张盘，逐轨跑 ffmpeg，进度按轨数推进
pub fn add_cd(letter: String, indexes: Vec<usize>, target: String, out_dir: String) -> Result<usize, String> {
    target_spec(&target)?;
    let mut v = jobs().lock().map_err(|e| e.to_string())?;
    v.push(Job {
        id: next_id(),
        kind: "cd".into(),
        name: format!("{letter} 抓轨 {} 轨", indexes.len()),
        state: QUEUED.into(),
        progress: 0.0,
        note: String::new(),
        target,
        out_dir,
        source: vec![format!("{letter}|{}", indexes.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(","))],
    });
    drop(v);
    kick();
    Ok(1)
}

fn run_cd(id: u64, target: &str, out_dir: &str, source: &[String]) -> Result<String, String> {
    if !ffmpeg_can_read_cd() {
        return Err("这个 ffmpeg 构建不带 CD 读取（libcdio），抓不了轨；换成带 libcdio 的 ffmpeg 再试".into());
    }
    let (ext, codec) = target_spec(target)?;
    let raw = &source[0];
    let (letter, list) = raw.split_once('|').ok_or("任务参数不对")?;
    let dir = PathBuf::from(out_dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("建不了输出目录：{e}"))?;
    let idx: Vec<usize> = list.split(',').filter_map(|s| s.parse().ok()).collect();
    if idx.is_empty() {
        return Err("没选中轨道".into());
    }
    let ff = ffmpeg()?;
    let total = idx.len();
    let mut saved = 0;
    for (n, i) in idx.iter().enumerate() {
        if is_canceled(id) {
            return Err("已取消".into());
        }
        let out_path = unique_path(&dir, &format!("Track{:02}", i), ext);
        let mut cmd = Command::new(&ff);
        cmd.arg("-hide_banner")
            .arg("-y")
            .arg("-f")
            .arg("libcdio")
            .arg("-i")
            .arg(format!("cdda://{letter}"))
            .arg("-map")
            .arg(format!("0:a:{i}"))
            .arg("-c:a")
            .arg(codec)
            .arg(&out_path);
        cmd.stdout(Stdio::null()).stderr(Stdio::piped()).creation_flags_no_window();
        let out = cmd.output().map_err(|e| format!("启动 ffmpeg 失败：{e}"))?;
        if !out.status.success() {
            let text = String::from_utf8_lossy(&out.stderr);
            let tail: String = text.lines().rev().take(2).collect::<Vec<_>>().join(" / ");
            return Err(format!("第 {i} 轨失败：{tail}"));
        }
        saved += 1;
        update(id, |j| j.progress = (n + 1) as f32 / total as f32);
    }
    Ok(format!("{saved} 轨 → {}", dir.to_string_lossy()))
}

pub fn cancel(id: u64) {
    if let Ok(mut s) = canceled().lock() {
        s.insert(id);
    }
    // 还在排队的直接结掉，正在跑的等它自己读到取消标记
    update(id, |j| {
        if j.state == QUEUED {
            j.state = CANCELED.into();
            j.note = "已取消".into();
        }
    });
}

pub fn clear_finished() {
    if let Ok(mut v) = jobs().lock() {
        v.retain(|j| j.state == QUEUED || j.state == RUNNING);
    }
    if let Ok(mut s) = canceled().lock() {
        s.clear();
    }
}

/// 给 Command 加 CREATE_NO_WINDOW：不加的话点一下转换就会闪一个黑窗口
pub(crate) trait NoWindow {
    fn creation_flags_no_window(&mut self) -> &mut Self;
}

impl NoWindow for Command {
    fn creation_flags_no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            self.creation_flags(0x0800_0000);
        }
        self
    }
}
