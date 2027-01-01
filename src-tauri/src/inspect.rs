//! 规格自检：把容器规格、高频上界和一张全曲频谱图放在一起，回答"这个文件到底是多少码的东西"。
//!
//! 全程只读本地文件：ffmpeg 解一遍量各频段能量、再出一张频谱图，不碰任何加密容器，也不动原文件。
//! 结果按「路径 + 大小 + 修改时间」缓存，同一个文件只算一次，换盘后大小或时间变了会重算。

use serde::{Deserialize, Serialize};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

use crate::media;
use crate::player;
use crate::tools::NoWindow;

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub name: String,
    pub format: String,
    pub sample_rate: u32,
    pub bits: u32,
    pub channels: u32,
    pub duration_ms: u64,
    pub size_bytes: u64,
    pub bitrate_kbps: u32,
    /// 结论标签、配色档位（good / warn / bad / plain）、一句人话
    pub verdict: String,
    pub tone: String,
    pub note: String,
    /// 整体平均电平（20kHz 以下），和下面各频段的实测值放一起看
    #[serde(default)]
    pub full_db: Option<f64>,
    #[serde(default)]
    pub probes: Vec<Probe>,
    /// 内容上限：最高的"还有能量"那一个探测点的频率；一个都没探到就是 0
    #[serde(default)]
    pub edge_hz: u32,
    /// 这次的判定线（比整体电平低 70dB），界面上标亮哪些探测点用它
    #[serde(default)]
    pub line_db: Option<f64>,
    /// 频谱图 data URL
    pub spectrum: String,
    #[serde(default)]
    pub cached: bool,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Probe {
    pub hz: u32,
    pub db: f64,
}

fn ffmpeg() -> Result<PathBuf, String> {
    player::ffmpeg_path().ok_or_else(|| "没找到 ffmpeg.exe，自检要靠它解码".to_string())
}

/// 判定线不跟绝对音量挂钩：比"整体电平"低 70dB 以上就算这一段没内容。
/// 这样轻的、响的曲子会用同一把尺子量，不会因为录得安静就被误判成升采样。
const CONTENT_BELOW_FULL: f64 = 70.0;

/// 兜底：整体电平都没测出来时用的绝对线（拿三类样本比出来的老阈值）
const CONTENT_DB: f64 = -86.0;

fn content_line(full: Option<f64>) -> f64 {
    match full {
        // 太响的母带别把线抬到天上去，留一个绝对下限兜底
        Some(f) => (f - CONTENT_BELOW_FULL).max(-100.0),
        None => CONTENT_DB,
    }
}

/// 探测点都落在各种采样率的奈奎斯特上：44.1k 的 22.05k、88.2k 的 44.1k、96k 的 48k，再加两个远端点。
/// 最前面那个 16k 是给有损压缩看的——128k mp3 的高频就在 16k 附近被切掉。
const PROBES: [u32; 6] = [16000, 22050, 44100, 48000, 60000, 80000];

/// 频谱图有两档画法：统一画到 99kHz（跨文件好比较），或者贴着"内容上限"画（细节铺满整张图）。
/// 轴顶不是靠文件采样率算的——渡口那种 192k 容器里装着 22k 内容的文件，按奈奎斯特画出来还是满屏黑，
/// 所以贴内容那档按实测的内容上限往上留一点余量当轴顶，再把声音重采样到 2×轴顶铺满高度。
const SPECTRUM_TOP_FIXED: u32 = 99_000;
const SPECTRUM_FILTER: &str = "s=1400x520:mode=combined:legend=1:scale=log:fscale=lin";

/// 频谱图的画法与布局版本：改了尺寸或滤镜就把它加一，老的缓存自动失效
const LAYOUT_VERSION: u32 = 11;

fn cache_root() -> Option<PathBuf> {
    let base = std::env::var("LOCALAPPDATA").ok()?;
    let dir = PathBuf::from(base).join("MusicPlayer").join("inspect");
    fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn key_of(path: &Path, len: u64, mtime: u64) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // 换过一次频谱图尺寸：带上版号，老缓存自动作废，不用用户手动清
    LAYOUT_VERSION.hash(&mut h);
    path.to_string_lossy().hash(&mut h);
    len.hash(&mut h);
    mtime.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// 轴顶频率：统一档固定 99k；贴内容档压在内容上限上方 15%，凑成整千
fn axis_top(fixed: bool, edge_hz: u32) -> u32 {
    if fixed {
        return SPECTRUM_TOP_FIXED;
    }
    if edge_hz == 0 {
        // 一个点都没探到（高频全空）：给一个小尺子，让那条切线的位置看得清
        return 24_000;
    }
    let want = (edge_hz as f64 * 1.15).ceil() as u32;
    (want.div_ceil(1000) * 1000).clamp(20_000, SPECTRUM_TOP_FIXED)
}

/// 两档图各存各的：换档位只重画图，量好的数据不用再跑一遍
fn png_of(dir: &Path, key: &str, fixed: bool) -> PathBuf {
    dir.join(format!(
        "{key}-{}.png",
        if fixed { "99k" } else { "fit" }
    ))
}

/// 有就直读，没有就现画一张；画不出来就当没有图，数据照给
fn spectrum_at(png: &Path, src: &Path, top: u32) -> Option<String> {
    if !png.exists() {
        render_spectrum(src, png, top).ok()?;
    }
    let raw = fs::read(png).ok()?;
    Some(format!("data:image/png;base64,{}", media::b64(&raw)))
}

struct Info {
    format: String,
    sample_rate: u32,
    bits: u32,
    channels: u32,
    duration_ms: u64,
    bitrate_kbps: u32,
}

/// 从 `ffmpeg -i` 的 stderr 里读容器规格：时长、音频流参数都在里面
fn probe(path: &Path) -> Result<Info, String> {
    let out = Command::new(ffmpeg()?)
        .arg("-hide_banner")
        .arg("-nostdin")
        .arg("-i")
        .arg(path)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .creation_flags_no_window()
        .output()
        .map_err(|e| format!("叫不起 ffmpeg：{e}"))?;
    let text = String::from_utf8_lossy(&out.stderr);

    let mut duration_ms = 0u64;
    let mut bitrate_kbps = 0u32;
    for line in text.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("Duration:") {
            let body = rest.split(',').next().unwrap_or("").trim();
            duration_ms = parse_stamp_ms(body).unwrap_or(0);
            if let Some(b) = rest.split("bitrate:").nth(1) {
                bitrate_kbps = b
                    .trim()
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse::<f64>().ok())
                    .map(|v| v.round() as u32)
                    .unwrap_or(0);
            }
        }
    }

    let audio = text
        .lines()
        .find(|l| l.contains("Audio:"))
        .ok_or_else(|| "这个文件里没有能识别的音频流".to_string())?;
    let body = audio.split("Audio:").nth(1).unwrap_or("").trim();
    let fields: Vec<&str> = body.split(',').map(|s| s.trim()).collect();
    // ffmpeg 会在编码名后面补一段容器标签，比如 pcm_s24le ([1][0][0][0] / 0x0001)，留着只碍眼
    let format = fields
        .first()
        .copied()
        .unwrap_or("?")
        .split(" (")
        .next()
        .unwrap_or("?")
        .to_string();

    let mut sample_rate = 0u32;
    let mut channels = 2u32;
    let mut bits = 16u32;
    for f in &fields {
        if let Some(hz) = f.strip_suffix(" Hz") {
            sample_rate = hz.trim().parse().unwrap_or(0);
        } else if f.contains("bit)") {
            let n = f.split('(').nth(1).unwrap_or("").trim_end_matches("bit)").trim();
            bits = n.parse().unwrap_or(bits);
        } else if *f == "stereo" {
            channels = 2;
        } else if *f == "mono" {
            channels = 1;
        } else if f.starts_with('s') || f.starts_with('u') || *f == "dbl" {
            bits = match *f {
                "dbl" => 64,
                "flt" | "fltp" => 32,
                v => v
                    .trim_end_matches('p')
                    .trim_start_matches(|c: char| c.is_ascii_alphabetic())
                    .parse()
                    .unwrap_or(bits),
            };
        }
    }
    if sample_rate == 0 {
        return Err("读不出采样率".to_string());
    }
    Ok(Info {
        format,
        sample_rate,
        bits,
        channels,
        duration_ms,
        bitrate_kbps,
    })
}

fn parse_stamp_ms(s: &str) -> Option<u64> {
    let mut parts = s.split(':');
    let hh: f64 = parts.next()?.parse().ok()?;
    let mm: f64 = parts.next()?.parse().ok()?;
    let ss: f64 = parts.next()?.parse().ok()?;
    Some(((hh * 3600.0 + mm * 60.0 + ss) * 1000.0).round() as u64)
}

/// 一段滤波链之后的总平均电平（dB）。读不到就返回 None，不编数
fn band_mean(path: &Path, chain: &str) -> Option<f64> {
    let ff = ffmpeg().ok()?;
    let out = Command::new(ff)
        .arg("-hide_banner")
        .arg("-nostdin")
        .arg("-i")
        .arg(path)
        .arg("-af")
        .arg(format!("{chain},volumedetect"))
        .arg("-f")
        .arg("null")
        .arg("-")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .creation_flags_no_window()
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let line = text.lines().find(|l| l.contains("mean_volume:"))?;
    line.split("mean_volume:")
        .nth(1)?
        .trim()
        .trim_end_matches(" dB")
        .trim()
        .parse()
        .ok()
}

/// 两次二阶高通串起来，斜率够陡，测出来的才是那一段自己的能量，而不是下面强信号的泄漏
fn highpass_at(hz: u32) -> String {
    format!("highpass=f={hz}:poles=2,highpass=f={hz}:poles=2")
}

/// 分堆用的高通要再陡一倍：44.1k 只比 CD 顶边高一个八度，两阶在响的段落上泄漏还能到 −68dB，
/// 压在 70dB 判定线上面一点点就会把 CD 升采样错判成真有料。四阶能把这段泄漏再压 4~7dB。
fn highpass_steep(hz: u32) -> String {
    let one = format!("highpass=f={hz}:poles=2");
    [one.clone(), one.clone(), one.clone(), one].join(",")
}

/// top 是这张图纵轴顶端的频率：重采样到 2×top，奈奎斯特就落在轴的顶上，图能铺满整个高度
fn render_spectrum(path: &Path, out: &Path, top: u32) -> Result<(), String> {
    let ff = ffmpeg()?;
    let chain = format!(
        "aresample={},showspectrumpic={SPECTRUM_FILTER}",
        top.saturating_mul(2)
    );
    let out = Command::new(ff)
        .arg("-hide_banner")
        .arg("-nostdin")
        .arg("-y")
        .arg("-i")
        .arg(path)
        .arg("-lavfi")
        .arg(chain)
        .arg("-frames:v")
        .arg("1")
        .arg(out)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .creation_flags_no_window()
        .output()
        .map_err(|e| format!("画不出频谱图：{e}"))?;
    if !out.status.success() {
        return Err("频谱图生成失败，这份 ffmpeg 可能不带该滤镜".to_string());
    }
    Ok(())
}

/// mp3 / aac 这类东西采样率天生就是 44.1k，判"CD 水准"会让人以为它是无损
fn is_lossy(format: &str) -> bool {
    ["mp3", "aac", "vorbis", "opus", "wma"]
        .iter()
        .any(|k| format.to_lowercase().contains(k))
}

/// 判定的口径摆在明面上：采样率只说明"能装多少"，内容在哪个频段断掉才说明"里面到底有多少东西"。
/// 探测点挑在 16k / 22.05k / 44.1k / 48k / 60k / 80k 上，卡着 CD、88.2k、96k 三个常见源的天花板。
fn judge(info: &Info, full: Option<f64>, probes: &[Probe]) -> (String, String, String, u32) {
    let half = info.sample_rate as f64 / 2.0;
    let line = content_line(full);
    let edge = probes
        .iter()
        .filter(|p| p.db > line)
        .map(|p| p.hz)
        .max()
        .unwrap_or(0);

    let lossy = is_lossy(&info.format);
    if info.sample_rate <= 48000 {
        let verdict = if lossy { "有损压缩" } else { "CD 水准" };
        let mut note = format!(
            "采样率 {}Hz，高频上限 {:.0}Hz，位深 {}bit。",
            info.sample_rate, half, info.bits
        );
        if lossy {
            note.push_str(&format!(
                "{} 是有损编码，码率 {}kb/s，体积再大也补不回被丢掉的高频；",
                info.format, info.bitrate_kbps
            ));
        }
        if let Some(p) = probes.iter().find(|p| p.hz == 16000) {
            note.push_str(&format!("16k 以上实测 {:.1}dB（判定线 {line:.1}dB），", p.db));
        }
        if let Some(p) = probes.iter().find(|p| p.hz == 19000) {
            let p16 = probes.iter().find(|x| x.hz == 16000).map(|x| x.db);
            // 16k 到 19k 掉了多少：高位率有损在这三千里只掉几个 dB，中低位率一掉就是二十来 dB
            let drop = p16.map(|a| a - p.db).unwrap_or(0.0);
            note.push_str(&format!("19k 以上实测 {:.1}dB，", p.db));
            if drop >= 14.0 {
                note.push_str(&format!(
                    "从 16k 到 19k 陡掉 {drop:.1}dB，是中低位率有损的典型切法。"
                ));
            } else {
                note.push_str(&format!(
                    "16k 到 19k 只掉 {drop:.1}dB，高频保得住，属于高位率有损。"
                ));
            }
        } else {
            note.push('.');
        }
        if info.bits >= 24 && !lossy {
            note.push_str("24bit 也只是提高了动态余量，频宽还是 CD 那一档。");
        }
        return (verdict.to_string(), "plain".to_string(), note, edge);
    }

    let (verdict, tone): (&str, &str) = if edge >= 60000 {
        ("原生高码", "good")
    } else if edge >= 44100 {
        ("高码增强", "warn")
    } else {
        ("CD 源升采样", "bad")
    };

    let mut note = format!(
        "容器是 {}Hz/{}bit，奈奎斯特上限 {:.0}Hz。",
        info.sample_rate, info.bits, half
    );
    if let Some(c) = full {
        note.push_str(&format!(
            "整体电平 {c:.1}dB，判定线 {line:.1}dB。频段实测："
        ));
    } else {
        note.push_str(&format!("判定线 {line:.1}dB。频段实测："));
    }
    if probes.is_empty() {
        note.push_str("没测出来，只能看容器规格。");
    } else {
        let list: Vec<String> = probes
            .iter()
            .map(|p| format!("{:.1}k {:.1}dB", p.hz as f64 / 1000.0, p.db))
            .collect();
        note.push_str(&list.join("，"));
        note.push('。');
    }
    match verdict {
        "原生高码" => note.push_str("60k 以上仍高于底噪线，是正经的高码源，母带级转录就长这样。"),
        "高码增强" => {
            note.push_str("内容到 44.1k 那一带就断了、再往上低于底噪：源大概是 88.2k 那一档被推到高采样率。")
        }
        _ => {
            // 升采样的文件 44k 以上往往不是纯黑，而是 -80dB 上下的残留，说"空白"会跟频谱图对不上
            let top = probes
                .iter()
                .filter(|p| p.hz <= 44100)
                .max_by_key(|p| p.hz)
                .map(|p| format!("{:.1}dB 的残留", p.db))
                .unwrap_or_else(|| "测不到的能量".to_string());
            note.push_str(&format!(
                "44.1k 以上只剩 {top}（判定线 {line:.1}dB），装进来的一直是 CD 那一档内容，只是换了更高的采样率装着。"
            ));
        }
    }
    if info.bits >= 64 {
        note.push_str("另外：64bit 只是容器，位数再高也补不回被切掉的频段。");
    }
    (verdict.to_string(), tone.to_string(), note, edge)
}

// ===== 曲库分堆：一次扫一整个目录，把"容器装得下高码"的文件分成真有料和 CD 升采样两堆 =====

/// 分堆的判据跟单曲自检同一条：44.1k 及以上还有能量，就不止 CD 那一档。
/// 不用 30k 那种贴着 CD 顶边的点——那里 24dB/oct 的滤波泄漏还很大，会把 CD 升采样误判成真有料。
const SWEEP_PROBES: [u32; 4] = [44_100, 48_000, 60_000, 80_000];

/// 抽样时每段取 15 秒，够看这一段的频谱形态，又不至于把整轨母带解开
const SWEEP_CLIP_SEC: u32 = 15;

/// 分堆的判定线：44.1k 以上比这一段整体低不到 65dB 就算"上面还有东西"。
/// 比单曲自检的 70dB 严不少：抽样挑的是段落，段落里 44.1k 的滤波泄漏和 CD 硬墙的影子都比全曲均值高，
/// 实测 CD 升采样最挤的段落能到 −68dB，真高码最安静的段落是 −62dB，线卡在中间。
const SWEEP_BELOW_FULL: f64 = 65.0;

/// 只有跟最响那段差不到 6dB 的段落才算数：段落太安静时，噪声底是固定的，算出来的相对量会凭空变好看
const SWEEP_CLIP_GATE_DB: f64 = 6.0;

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SweepRow {
    pub name: String,
    pub path: String,
    pub format: String,
    pub sample_rate: u32,
    pub bits: u32,
    /// 抽样量出来的内容上限，0 表示 30k 及以上一个点都没过线
    pub edge_hz: u32,
    /// real = 真有料，upsample = CD 升采样
    pub class: String,
    pub size_bytes: u64,
    /// 抽样时各探测点的实测电平，只在命令行校准里输出
    #[serde(default)]
    pub probes: Vec<(u32, f64)>,
    /// 抽样那一段的整体电平，用来核判定线
    #[serde(default)]
    pub full_db: f64,
    /// 抽样那一段的起点（秒）
    #[serde(default)]
    pub clip_start: f64,
}

/// 只截一段来量电平：`-ss` 在解码前定位，切开的那点开销比整首解码小得多
fn clip_mean(path: &Path, start: f64, dur: u32, chain: &str) -> Option<f64> {
    let ff = ffmpeg().ok()?;
    let out = Command::new(ff)
        .arg("-hide_banner")
        .arg("-nostdin")
        .arg("-ss")
        .arg(format!("{start:.2}"))
        .arg("-t")
        .arg(dur.to_string())
        .arg("-i")
        .arg(path)
        .arg("-af")
        .arg(format!("{chain},volumedetect"))
        .arg("-f")
        .arg("null")
        .arg("-")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .creation_flags_no_window()
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let line = text.lines().find(|l| l.contains("mean_volume:"))?;
    line.split("mean_volume:")
        .nth(1)?
        .trim()
        .trim_end_matches(" dB")
        .trim()
        .parse()
        .ok()
}

/// 抽样量一首：三段各量一次"整体"和"44.1k 以上"，取最有利的一段。
/// 判据是相对量（44.1k 以上比整体低多少 dB），不是绝对电平，所以响的段落不会把结果带偏。
/// 只要有一段里 44.1k 以上还有东西，这份文件就是宽的；三段都没有，就是 CD 切了墙再撑大。
fn sweep_one(path: &Path) -> Option<SweepRow> {
    let info = probe(path).ok()?;
    if info.sample_rate <= 48_000 {
        return None;
    }
    let dur = info.duration_ms as f64 / 1000.0;
    let starts: Vec<f64> = if dur < 40.0 {
        vec![0.0]
    } else {
        // 开头、中间、后段各取一段，避开片头片尾的静音
        vec![dur * 0.1, dur * 0.45, dur * 0.8]
    };
    let mut loudest = f64::NEG_INFINITY;
    let mut levels: Vec<(f64, f64)> = Vec::new();
    for s in &starts {
        if let Some(db) = clip_mean(path, *s, SWEEP_CLIP_SEC, "lowpass=f=20000") {
            levels.push((*s, db));
            loudest = loudest.max(db);
        }
    }
    if levels.is_empty() {
        return None;
    }
    // 只用响度接近整体最响那段的段落：太安静的段落里，噪声底是固定的，算出来的相对margin会凭空变好
    let usable: Vec<(f64, f64)> = levels
        .iter()
        .filter(|(_, db)| *db >= loudest - SWEEP_CLIP_GATE_DB)
        .cloned()
        .collect();
    let mut best_rel = f64::NEG_INFINITY;
    let mut best: Option<(f64, f64, f64)> = None;
    for (s, full) in usable {
        let hi = match clip_mean(path, s, SWEEP_CLIP_SEC, &highpass_steep(44_100)) {
            Some(v) => v,
            None => continue,
        };
        if hi - full > best_rel {
            best_rel = hi - full;
            best = Some((s, full, hi));
        }
    }
    let (start, full, hi44) = best?;
    let mut probes = vec![(44_100u32, hi44)];
    let real = best_rel >= -SWEEP_BELOW_FULL;
    let mut edge = if real { 44_100 } else { 0 };
    if real {
        for hz in SWEEP_PROBES {
            if hz <= 44_100 || hz * 2 >= info.sample_rate {
                continue;
            }
            if let Some(db) = clip_mean(path, start, SWEEP_CLIP_SEC, &highpass_steep(hz)) {
                probes.push((hz, db));
                if db - full >= -SWEEP_BELOW_FULL {
                    edge = edge.max(hz);
                }
            }
        }
    }
    let class = if real { "real" } else { "upsample" };
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    Some(SweepRow {
        name,
        path: path.to_string_lossy().to_string(),
        format: info.format,
        sample_rate: info.sample_rate,
        bits: info.bits,
        edge_hz: edge,
        class: class.to_string(),
        size_bytes: fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        probes,
        full_db: full,
        clip_start: start,
    })
}

/// 扫一个目录：先只读容器规格挑出 >48k 的，再对这些抽样量。
/// on_progress(已完成, 总数, 阶段名, 当前文件) —— 阶段名是"看规格"或"抽样量"
pub fn sweep_dir(
    root: &Path,
    on_progress: impl Fn(usize, usize, &str, &str) + Send + Sync,
) -> Result<Vec<SweepRow>, String> {
    use rayon::prelude::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    if !root.is_dir() {
        return Err("这个路径不是一个目录".to_string());
    }
    // 天生到不了 48k 的格式直接不进队列（mp3/ogg 之类），省掉一次读头
    let exts = ["flac", "wav", "aif", "aiff", "ape", "dsf", "dff", "wv", "m4a"];
    let mut files = Vec::new();
    for e in walkdir::WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if !e.file_type().is_file() {
            continue;
        }
        let keep = e
            .path()
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| exts.contains(&s.to_ascii_lowercase().as_str()))
            .unwrap_or(false);
        if keep {
            files.push(e.path().to_path_buf());
        }
    }
    files.sort();
    let total = files.len();

    let seen = AtomicUsize::new(0);
    let cands: Vec<PathBuf> = files
        .par_iter()
        .filter_map(|p| {
            let keep = probe(p).map(|i| i.sample_rate > 48_000).unwrap_or(false);
            let n = seen.fetch_add(1, Ordering::Relaxed) + 1;
            if n % 25 == 0 || n == total {
                on_progress(n, total, "看规格", p.file_name().and_then(|s| s.to_str()).unwrap_or(""));
            }
            if keep {
                Some(p.clone())
            } else {
                None
            }
        })
        .collect();

    let total = cands.len();
    let done = AtomicUsize::new(0);
    let mut rows: Vec<SweepRow> = cands
        .par_iter()
        .filter_map(|p| {
            let row = sweep_one(p);
            let n = done.fetch_add(1, Ordering::Relaxed) + 1;
            if n % 3 == 0 || n == total {
                on_progress(
                    n,
                    total,
                    "抽样量",
                    row.as_ref().map(|r| r.name.as_str()).unwrap_or(""),
                );
            }
            row
        })
        .collect();
    // 真有料的排前面，同堆按曲名
    rows.sort_by(|a, b| a.class.cmp(&b.class).then(a.name.cmp(&b.name)));
    Ok(rows)
}

/// 分堆结果落成 CSV：带 BOM，Excel 双击打开中文不乱码
pub fn export_sweep(rows: &[SweepRow], dest: &str) -> Result<String, String> {
    let out = Path::new(dest);
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建不了目标目录：{e}"))?;
    }
    let mut s = String::from('\u{feff}');
    s.push_str("分类,文件名,格式,采样率(Hz),位深,内容上限(kHz),大小(MB),路径\n");
    for r in rows {
        let class = if r.class == "real" { "真有料" } else { "CD 升采样" };
        let edge = if r.edge_hz == 0 {
            "空".to_string()
        } else {
            format!("{:.1}", r.edge_hz as f64 / 1000.0)
        };
        let mb = format!("{:.1}", r.size_bytes as f64 / (1024.0 * 1024.0));
        // 逗号会把 CSV 列打散，换成中文逗号；路径里的引号也顺手处理
        let name = r.name.replace(',', "，").replace('"', "”");
        let path = r.path.replace(',', "，").replace('"', "”");
        s.push_str(&format!(
            "{class},{name},{},{},{},{edge},{mb},{path}\n",
            r.format, r.sample_rate, r.bits
        ));
    }
    fs::write(out, s).map_err(|e| format!("写不进去：{e}"))?;
    Ok(dest.to_string())
}

/// 缓存目录按 200 份上限自洁，免得越攒越多
fn sweep(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let p = e.path();
            let t = e.metadata().ok()?.modified().ok()?;
            Some((t, p))
        })
        .collect();
    if files.len() <= 200 {
        return;
    }
    files.sort_by_key(|(t, _)| *t);
    for (_, p) in files.iter().take(files.len() - 200) {
        let _ = fs::remove_file(p);
    }
}

pub fn inspect(path_str: &str, fixed: bool) -> Result<Report, String> {
    inspect_inner(path_str, true, fixed)
}

/// 只量不画：批量扫目录做样本校准时用，省掉每首一张频谱图的开销
pub fn measure(path_str: &str) -> Result<Report, String> {
    inspect_inner(path_str, false, true)
}

fn inspect_inner(path_str: &str, with_spectrum: bool, fixed: bool) -> Result<Report, String> {
    let path = Path::new(path_str);
    let meta = fs::metadata(path).map_err(|e| format!("读不到这个文件：{e}"))?;
    if !meta.is_file() {
        return Err("请给一个音频文件".to_string());
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key = key_of(path, meta.len(), mtime);
    let dir = cache_root();
    let png = dir
        .as_ref()
        .filter(|_| with_spectrum)
        .map(|d| png_of(d, &key, fixed));

    if let (Some(dir), Some(png)) = (dir.as_ref(), png.as_ref()) {
        let jf = dir.join(format!("{key}.json"));
        if let Ok(raw) = fs::read_to_string(&jf) {
            if let Ok(mut r) = serde_json::from_str::<Report>(&raw) {
                if let Some(data) = spectrum_at(png, path, axis_top(fixed, r.edge_hz)) {
                    r.spectrum = data;
                }
                r.cached = true;
                return Ok(r);
            }
        }
    }

    let info = probe(path)?;
    let full = band_mean(path, "lowpass=f=20000");
    let mut probes = Vec::new();
    for hz in PROBES {
        // 探测点必须落在奈奎斯特以下，否则这条高通测的是空带
        if hz * 2 >= info.sample_rate {
            continue;
        }
        if let Some(db) = band_mean(path, &highpass_at(hz)) {
            probes.push(Probe { hz, db });
        }
    }
    // 有损格式多量一个 19k 点：128k 的切点常在 16k 附近，320k 能留到 19k 以上
    if is_lossy(&info.format) && 19000 * 2 < info.sample_rate {
        if let Some(db) = band_mean(path, &highpass_at(19000)) {
            probes.push(Probe { hz: 19000, db });
            probes.sort_by_key(|p| p.hz);
        }
    }
    let (verdict, tone, note, edge_hz) = judge(&info, full, &probes);
    let line_db = Some(content_line(full));
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path_str.to_string());

    let mut spectrum = String::new();
    if let Some(p) = png.as_ref() {
        if let Some(data) = spectrum_at(p, path, axis_top(fixed, edge_hz)) {
            spectrum = data;
        }
    }

    let report = Report {
        name,
        format: info.format,
        sample_rate: info.sample_rate,
        bits: info.bits,
        channels: info.channels,
        duration_ms: info.duration_ms,
        size_bytes: meta.len(),
        bitrate_kbps: info.bitrate_kbps,
        verdict,
        tone,
        note,
        full_db: full,
        probes,
        edge_hz,
        line_db,
        spectrum,
        cached: false,
    };

    if let Some(dir) = dir.as_ref().filter(|_| with_spectrum) {
        // 图单独落一个文件，json 里不留 base64，省得每份缓存白背几百 KB
        let mut disk = report.clone();
        disk.spectrum = String::new();
        if let Ok(raw) = serde_json::to_string(&disk) {
            let _ = fs::write(dir.join(format!("{key}.json")), raw);
        }
        sweep(dir);
    }
    Ok(report)
}

/// 把频谱图另存出去：这一档有缓存就直接拷，没有就现画一张，落到用户挑的位置
pub fn export_spectrum(src: &str, dest: &str, fixed: bool) -> Result<String, String> {
    let path = Path::new(src);
    let meta = fs::metadata(path).map_err(|e| format!("读不到原文件：{e}"))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let out = Path::new(dest);
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建不了目标目录：{e}"))?;
    }

    let cached = cache_root().map(|dir| png_of(&dir, &key_of(path, meta.len(), mtime), fixed));
    match cached {
        Some(p) if p.exists() => {
            fs::copy(&p, out).map_err(|e| format!("写不进去：{e}"))?;
        }
        // 没缓存就现画：先量一遍拿内容上限，轴顶才定得下来
        _ => render_spectrum(path, out, axis_top(fixed, measure(src)?.edge_hz))?,
    }
    Ok(dest.to_string())
}

/// 把规格和实测数据写成一份纯文本：只记录量出来的东西，不写结论，怎么解读留给看的人
pub fn export_report(src: &str, dest: &str) -> Result<String, String> {
    // 只写数据，用不着图，走只量的那条路
    let report = measure(src)?;
    let out = Path::new(dest);
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建不了目标目录：{e}"))?;
    }
    fs::write(out, report_text(&report, src)).map_err(|e| format!("写不进去：{e}"))?;
    Ok(dest.to_string())
}

fn duration_text(ms: u64) -> String {
    let secs = ms / 1000;
    format!("{}:{:02}.{:03}", secs / 60, secs % 60, ms % 1000)
}

fn size_text(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    format!("{:.2} MB（{bytes} 字节）", bytes as f64 / MB)
}

fn report_text(r: &Report, src: &str) -> String {
    let mut s = String::new();
    s.push_str("清风明月 · 规格自检记录\n");
    s.push_str("这里只有测量结果，没有结论；怎么解读由看的人自己判断。\n\n");
    s.push_str(&format!("文件：{}\n", r.name));
    s.push_str(&format!("路径：{src}\n\n"));

    s.push_str("[容器规格]\n");
    s.push_str(&format!("格式：{}\n", r.format));
    s.push_str(&format!("采样率：{} Hz\n", r.sample_rate));
    s.push_str(&format!("位深：{} bit\n", r.bits));
    s.push_str(&format!("声道：{} 声道\n", r.channels));
    s.push_str(&format!("时长：{}\n", duration_text(r.duration_ms)));
    s.push_str(&format!("大小：{}\n", size_text(r.size_bytes)));
    s.push_str(&format!("码率：{} kb/s\n\n", r.bitrate_kbps));

    s.push_str("[测量结果]\n");
    match r.full_db {
        Some(f) => s.push_str(&format!("整体电平（20kHz 以下平均）：{f:.1} dB\n")),
        None => s.push_str("整体电平（20kHz 以下平均）：没测出来\n"),
    }
    match r.line_db {
        Some(l) => s.push_str(&format!("判定线（整体电平低 {CONTENT_BELOW_FULL:.0}dB）：{l:.1} dB\n")),
        None => s.push_str("判定线：没定\n"),
    }
    if r.edge_hz == 0 {
        s.push_str("内容上限（高于判定线的最高探测点）：无\n");
    } else {
        s.push_str(&format!("内容上限（高于判定线的最高探测点）：{} Hz\n", r.edge_hz));
    }
    s.push_str("探测点（该频率以上的平均电平）：\n");
    if r.probes.is_empty() {
        s.push_str("  （采样率太低，没有可测的探测点）\n");
    } else {
        for p in &r.probes {
            let mark = if Some(p.db) > r.line_db { "↑" } else { " " };
            s.push_str(&format!("  {:>6} Hz  {:>7.1} dB  {mark}\n", p.hz, p.db));
        }
        s.push_str("  ↑ 表示高于判定线，也就是这一段还有内容\n");
    }
    s.push('\n');
    s
}

pub fn clear_cache() -> usize {    let Some(dir) = cache_root() else { return 0 };
    let Ok(rd) = fs::read_dir(&dir) else { return 0 };
    let files: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    let mut n = 0;
    for p in files {
        if fs::remove_file(&p).is_ok() {
            n += 1;
        }
    }
    n
}
