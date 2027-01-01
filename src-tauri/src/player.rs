use biquad::{Biquad, Coefficients, DirectForm1, ToHertz, Type};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ringbuf::traits::{Consumer, Producer, Split};
use ringbuf::HeapRb;
use spectrum_analyzer::scaling::divide_by_N;
use spectrum_analyzer::windows::hann_window;
use spectrum_analyzer::{samples_fft_to_spectrum, FrequencyLimit};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BUFFER_SECONDS: usize = 3;
const READ_CHUNK: usize = 64 * 1024;

/// 频谱窗口长度：FFT 要求 2 的幂，2048 在 44.1k 下约 46ms，够稳又不糊
const SPEC_SIZE: usize = 2048;
/// 频段数（前端按这个数量画柱子）
pub const SPECTRUM_BANDS: usize = 48;
/// 算一次频谱的最小间隔，约 30 帧/秒，和画面刷新对齐
const SPEC_INTERVAL: Duration = Duration::from_millis(33);

pub(crate) fn ffmpeg_path() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("FFMPEG_PATH") {
        candidates.push(PathBuf::from(p));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("ffmpeg.exe"));
            candidates.push(dir.join("resources").join("ffmpeg.exe"));
        }
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ffmpeg").join("ffmpeg.exe"));
    candidates.into_iter().find(|p| p.exists())
}

enum Cmd {
    Play(String, i64),
    Pause,
    Resume,
    Stop,
    Volume(f32),
}

/// 对外句柄：cpal 的 Stream 不是 Send，所以真正的播放器活在一个专属线程里，
/// 外部只通过 channel 发指令、用原子量读状态。
pub struct PlayerHandle {
    tx: Sender<Cmd>,
    frames: Arc<AtomicU64>,
    sample_rate: Arc<AtomicU64>,
    /// 本次起播的偏移（-ss 的毫秒数）：拖进度条后靠它把位置接回去，而不是从 0 重新数
    base_ms: Arc<AtomicU64>,
    playing: Arc<AtomicBool>,
    err: Arc<Mutex<Option<String>>>,
    ended: Arc<AtomicBool>,
    /// 最近一次算出来的频段能量（0..1），前端定时来取
    spectrum: Arc<Mutex<Vec<f32>>>,
    /// 当前均衡器各段增益（dB），换预设直接写这里，解码线程下一块采样就跟着变
    eq: Arc<Mutex<[f32; 10]>>,
    /// 当前均衡器预设 id：'custom' 表示推子手动拖过；其余对应 EQ_PRESETS
    eq_preset: Arc<Mutex<String>>,
    /// 当前音量 0..1（内部放大 1000 倍存 u64）
    volume: Arc<AtomicU64>,
}

impl PlayerHandle {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let frames = Arc::new(AtomicU64::new(0));
        let sample_rate = Arc::new(AtomicU64::new(44_100));
        let base_ms = Arc::new(AtomicU64::new(0));
        let playing = Arc::new(AtomicBool::new(false));
        let err = Arc::new(Mutex::new(None));
        let ended = Arc::new(AtomicBool::new(false));
        let spectrum = Arc::new(Mutex::new(vec![0.0f32; SPECTRUM_BANDS]));
        let eq = Arc::new(Mutex::new([0.0f32; 10]));
        let eq_preset = Arc::new(Mutex::new("flat".to_string()));
        let volume = Arc::new(AtomicU64::new(1000));

        let (f, r, p, b) = (
            frames.clone(),
            sample_rate.clone(),
            playing.clone(),
            base_ms.clone(),
        );
        let e = err.clone();
        let en = ended.clone();
        let sp = spectrum.clone();
        let eq_in = eq.clone();
        let volume_in = volume.clone();
        std::thread::spawn(move || {
            let mut engine = Engine::new(f, r, p, b, e.clone(), en, sp, eq_in, volume_in);
            while let Ok(cmd) = rx.recv() {
                match cmd {
                    Cmd::Play(path, start_ms) => {
                        *e.lock().unwrap() = None;
                        if let Err(msg) = engine.play(&path, start_ms) {
                            eprintln!("播放失败: {msg}");
                            *e.lock().unwrap() = Some(msg);
                        }
                    }
                    Cmd::Pause => engine.pause(),
                    Cmd::Resume => engine.resume(),
                    Cmd::Stop => engine.stop(),
                    Cmd::Volume(v) => engine.set_volume(v),
                }
            }
        });

        Self {
            tx,
            frames,
            sample_rate,
            base_ms,
            playing,
            err,
            ended,
            spectrum,
            eq,
            eq_preset,
            volume,
        }
    }

    /// 频谱数据每次取都是整份拷贝：48 个 f32，开销可以忽略，省得把锁暴露出去
    pub fn spectrum(&self) -> Vec<f32> {
        self.spectrum.lock().map(|v| v.clone()).unwrap_or_default()
    }

    /// 换均衡器预设；正在放的话解码线程下一个块就会用上
    pub fn set_eq(&self, id: &str) {
        if let Ok(mut g) = self.eq.lock() {
            *g = eq_gains_for(id);
        }
        if let Ok(mut p) = self.eq_preset.lock() {
            *p = id.to_string();
        }
    }

    pub fn eq_gains(&self) -> [f32; 10] {
        self.eq.lock().map(|g| *g).unwrap_or([0.0; 10])
    }

    pub fn eq_preset_id(&self) -> String {
        self.eq_preset.lock().map(|p| p.clone()).unwrap_or_else(|_| "flat".to_string())
    }

    /// 直接用十段增益（自定义档）；同样下一个输出缓冲就生效
    pub fn set_eq_gains(&self, gains: [f32; 10]) {
        if let Ok(mut g) = self.eq.lock() {
            *g = gains;
        }
        if let Ok(mut p) = self.eq_preset.lock() {
            *p = "custom".to_string();
        }
    }

    /// 整首自然播完时置位，读一次即清掉，避免同一次结束被重复派发
    pub fn take_ended(&self) -> bool {
        self.ended.swap(false, Ordering::SeqCst)
    }

    pub fn last_error(&self) -> Option<String> {
        self.err.lock().unwrap().clone()
    }

    pub fn play(&self, path: &str, start_ms: i64) -> Result<(), String> {
        self.tx
            .send(Cmd::Play(path.to_string(), start_ms))
            .map_err(|e| e.to_string())
    }

    pub fn pause(&self) {
        let _ = self.tx.send(Cmd::Pause);
    }

    pub fn resume(&self) {
        let _ = self.tx.send(Cmd::Resume);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Cmd::Stop);
    }

    pub fn set_volume(&self, v: f32) {
        let _ = self.tx.send(Cmd::Volume(v));
    }

    pub fn volume_current(&self) -> f32 {
        self.volume.load(Ordering::Relaxed) as f32 / 1000.0
    }

    pub fn position_ms(&self) -> u64 {
        let rate = self.sample_rate.load(Ordering::Relaxed);
        if rate == 0 {
            return self.base_ms.load(Ordering::Relaxed);
        }
        self.base_ms.load(Ordering::Relaxed)
            + self.frames.load(Ordering::Relaxed) * 1000 / rate
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }
}

pub fn device_info() -> String {
    let host = cpal::default_host();
    match host.default_output_device() {
        None => "没有可用的输出设备".to_string(),
        Some(device) => {
            let name = device.name().unwrap_or_default();
            match device.default_output_config() {
                Err(e) => format!("{name} | 读取默认配置失败: {e}"),
                Ok(cfg) => format!(
                    "{name} | {} Hz | {} 声道 | {:?}",
                    cfg.sample_rate().0,
                    cfg.channels(),
                    cfg.sample_format()
                ),
            }
        }
    }
}

struct Engine {
    child: Option<Arc<Mutex<Child>>>,
    stream: Option<cpal::Stream>,
    playing: Arc<AtomicBool>,
    frames: Arc<AtomicU64>,
    sample_rate: Arc<AtomicU64>,
    base_ms: Arc<AtomicU64>,
    volume: Arc<AtomicU64>,
    channels: u16,
    err: Arc<Mutex<Option<String>>>,
    /// 换歌或主动停止都会自增，旧进程的 stderr 与退出码由此判定为过期并丢弃
    session: Arc<AtomicU64>,
    /// 已推给环形缓冲的采样数，配合 frames 算出缓冲里还剩多少没放完
    pushed: Arc<AtomicU64>,
    ended: Arc<AtomicBool>,
    spectrum: Arc<Mutex<Vec<f32>>>,
    eq: Arc<Mutex<[f32; 10]>>,
}

impl Engine {
    fn new(
        frames: Arc<AtomicU64>,
        sample_rate: Arc<AtomicU64>,
        playing: Arc<AtomicBool>,
        base_ms: Arc<AtomicU64>,
        err: Arc<Mutex<Option<String>>>,
        ended: Arc<AtomicBool>,
        spectrum: Arc<Mutex<Vec<f32>>>,
        eq: Arc<Mutex<[f32; 10]>>,
        volume: Arc<AtomicU64>,
    ) -> Self {
        Self {
            child: None,
            stream: None,
            playing,
            frames,
            sample_rate,
            base_ms,
            volume,
            channels: 2,
            err,
            session: Arc::new(AtomicU64::new(0)),
            pushed: Arc::new(AtomicU64::new(0)),
            ended,
            spectrum,
            eq,
        }
    }

    fn stop(&mut self) {
        self.session.fetch_add(1, Ordering::SeqCst);
        self.playing.store(false, Ordering::Relaxed);
        self.stream = None;
        if let Some(child) = self.child.take() {
            if let Ok(mut c) = child.lock() {
                let _ = c.kill();
                let _ = c.try_wait();
            }
        }
        self.frames.store(0, Ordering::Relaxed);
        self.base_ms.store(0, Ordering::Relaxed);
        self.pushed.store(0, Ordering::Relaxed);
        self.ended.store(false, Ordering::SeqCst);
        // 停下来就把频谱清零，别让画面停在上一首的柱形上
        if let Ok(mut bands) = self.spectrum.lock() {
            bands.iter_mut().for_each(|v| *v = 0.0);
        }
    }

    fn play(&mut self, path: &str, start_ms: i64) -> Result<(), String> {
        self.stop();

        let ffmpeg = ffmpeg_path().ok_or("未找到 ffmpeg.exe")?;
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or("没有可用的输出设备")?;
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        let sample_format = config.sample_format();
        let stream_config: cpal::StreamConfig = config.into();

        let rate = stream_config.sample_rate.0;
        let channels = stream_config.channels;
        self.sample_rate.store(rate as u64, Ordering::Relaxed);
        self.channels = channels;

        // 探测窗口压小，网络盘上能省掉几秒的首包等待
        // ignore_err：坏帧跳过继续放，别让一个解不动的帧把整首掐掉
        let mut args: Vec<String> = vec![
            "-v".into(),
            "error".into(),
            "-hide_banner".into(),
            "-nostdin".into(),
            "-err_detect".into(),
            "ignore_err".into(),
            "-probesize".into(),
            "65536".into(),
            "-analyzeduration".into(),
            "0".into(),
        ];
        if start_ms > 0 {
            args.push("-ss".into());
            args.push(format!("{:.3}", start_ms as f64 / 1000.0));
        }
        args.extend([
            "-i".into(),
            path.to_string(),
            "-f".into(),
            "f32le".into(),
            "-acodec".into(),
            "pcm_f32le".into(),
            "-ar".into(),
            rate.to_string(),
            "-ac".into(),
            channels.to_string(),
            "-".into(),
        ]);

        // CREATE_NO_WINDOW：GUI 程序拉控制台程序会新开一个黑框，
        // 不加这个标志用户就能看见 ffmpeg 的命令行窗口一闪
        let mut cmd = Command::new(ffmpeg);
        cmd.args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动 ffmpeg 失败: {e}"))?;

        let session = self.session.fetch_add(1, Ordering::SeqCst) + 1;

        // 起播偏移先记下来，拖过进度条的歌位置从 -ss 处接着数，不再归零
        self.base_ms.store(start_ms.max(0) as u64, Ordering::Relaxed);

        let stderr = child.stderr.take();
        let stdout = child.stdout.take().ok_or("无法读取 ffmpeg 输出")?;
        let child = Arc::new(Mutex::new(child));

        // stderr 只攒文字，不当场判错误：解码器常在播放中途报 "Decoding error"
        // 而 ffmpeg 自己照常放完并以 0 退出，这种不该算播放失败。生死交给退出码裁决；
        // 报出来的原文照抄进 decoder.log，方便回头查是哪个文件、哪句话。
        let stderr_text = Arc::new(Mutex::new(String::new()));
        if let Some(stderr) = stderr {
            let text = Arc::clone(&stderr_text);
            let session_all = Arc::clone(&self.session);
            std::thread::spawn(move || {
                let mut buf = String::new();
                let mut reader = std::io::BufReader::new(stderr);
                let _ = reader.read_to_string(&mut buf);
                if session_all.load(Ordering::SeqCst) != session {
                    return;
                }
                let tail = buf.trim();
                if tail.is_empty() {
                    return;
                }
                log_decoder(tail);
                if let Some(line) = buf.lines().map(str::trim).filter(|l| !l.is_empty()).last() {
                    if let Ok(mut slot) = text.lock() {
                        *slot = line.to_string();
                    }
                }
            });
        }

        // 退出码：被 kill 也能拿到（非 0），用来区分"放完了"和"崩了"
        let exit = Arc::new(Mutex::new(None::<i32>));
        {
            let child = Arc::clone(&child);
            let exit = Arc::clone(&exit);
            std::thread::spawn(move || loop {
                let code = {
                    let mut c = match child.lock() {
                        Ok(c) => c,
                        Err(_) => return,
                    };
                    match c.try_wait() {
                        Ok(Some(status)) => Some(status.code().unwrap_or(-1)),
                        Ok(None) => None,
                        Err(_) => Some(-1),
                    }
                };
                if let Some(code) = code {
                    if let Ok(mut slot) = exit.lock() {
                        *slot = Some(code);
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(80));
            });
        }

        let capacity = rate as usize * channels as usize * BUFFER_SECONDS;
        let (mut producer, mut consumer) = HeapRb::<f32>::new(capacity).split();

        self.playing.store(true, Ordering::Relaxed);
        let playing = Arc::clone(&self.playing);
        let session_all = Arc::clone(&self.session);
        let my_session = session;
        let pushed_all = Arc::clone(&self.pushed);
        let frames_all = Arc::clone(&self.frames);
        let ended_all = Arc::clone(&self.ended);
        let err_all = Arc::clone(&self.err);
        let stderr_all = Arc::clone(&stderr_text);
        let ch = channels as usize;
        let spec_all = Arc::clone(&self.spectrum);

        std::thread::spawn(move || {
            let mut spec_buf: std::collections::VecDeque<f32> =
                std::collections::VecDeque::with_capacity(SPEC_SIZE + 1);
            let mut spec_prev = vec![0.0f32; SPECTRUM_BANDS];
            let mut spec_last: Option<Instant> = None;
            let mut reader = stdout;
            let mut chunk = vec![0u8; READ_CHUNK];
            let mut natural_end = false;
            while session_all.load(Ordering::SeqCst) == my_session {
                // 暂停时挂起在这：线程不退、管道不丢，恢复后从同一位置接着读；
                // 否则线程结束后环形缓冲放完就没人喂，恢复出来是静音
                if !playing.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                match reader.read(&mut chunk) {
                    Ok(0) => {
                        natural_end = true;
                        break;
                    }
                    Ok(n) => {
                        let samples: Vec<f32> = chunk[..n - n % 4]
                            .chunks_exact(4)
                            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                            .collect();

                        // 均衡不在这里做：环形缓冲里随时压着几秒已经调过的声音，
                        // 用户点一下预设要等缓冲放完才听得出变化。改放到输出回调里。

                        // 频谱只看已解码的采样，和播放共用一份数据，不额外读文件
                        for frame in samples.chunks_exact(ch) {
                            let mono = frame.iter().copied().sum::<f32>() / ch as f32;
                            spec_buf.push_back(mono);
                            if spec_buf.len() > SPEC_SIZE {
                                spec_buf.pop_front();
                            }
                        }
                        let due = spec_last.map_or(true, |t: Instant| t.elapsed() >= SPEC_INTERVAL);
                        if due && spec_buf.len() == SPEC_SIZE {
                            spec_last = Some(Instant::now());
                            spectrum_bands(spec_buf.make_contiguous(), rate, &mut spec_prev);
                            if let Ok(mut out) = spec_all.lock() {
                                out.copy_from_slice(&spec_prev);
                            }
                        }
                        let mut offset = 0;
                        while offset < samples.len() {
                            let pushed = producer.push_slice(&samples[offset..]);
                            offset += pushed;
                            pushed_all.fetch_add(pushed as u64, Ordering::Relaxed);
                            if pushed == 0 {
                                // 缓冲满（暂停或消费跟不上）：等一拍再推；暂停时放弃这批，不退线程
                                std::thread::sleep(Duration::from_millis(5));
                                if !playing.load(Ordering::Relaxed) {
                                    break;
                                }
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            if !natural_end || session_all.load(Ordering::SeqCst) != my_session {
                return;
            }
            // 文件读完了，但环形缓冲里还剩最多几秒没放出来：等它放空再报播完
            loop {
                if session_all.load(Ordering::SeqCst) != my_session {
                    return;
                }
                let played = frames_all.load(Ordering::Relaxed) * ch as u64;
                if played >= pushed_all.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if session_all.load(Ordering::SeqCst) == my_session {
                // 等退出码落地：非 0 才算播放失败，0 才算真的放完
                let code = wait_exit(&exit, 1500);
                if matches!(code, Some(c) if c != 0) {
                    let text = match stderr_all.lock() {
                        Ok(s) => s.as_str().to_string(),
                        Err(_) => String::new(),
                    };
                    let msg = if text.is_empty() {
                        format!("ffmpeg 退出码 {}", code.unwrap_or(-1))
                    } else {
                        friendly_error(&text)
                    };
                    if let Ok(mut slot) = err_all.lock() {
                        if slot.is_none() {
                            *slot = Some(msg);
                        }
                    }
                    playing.store(false, Ordering::Relaxed);
                    return;
                }
                ended_all.store(true, Ordering::SeqCst);
                playing.store(false, Ordering::Relaxed);
            }
        });

        // 回调里拿的是句柄副本，避免音频线程和命令线程抢同一个锁
        let frames = Arc::clone(&self.frames);
        let volume = Arc::clone(&self.volume);
        let err_fn = |e| eprintln!("音频流错误: {e}");

        // 均衡放这里：出缓冲、还没进声卡的那一步，改预设下一个回调块（十几毫秒）就生效
        let eq_all = Arc::clone(&self.eq);
        let eq_start = *self.eq.lock().unwrap_or_else(|e| e.into_inner());
        let mut eq_bank = EqBank::new(rate, ch, eq_start);

        let stream = match sample_format {
            cpal::SampleFormat::F32 => device.build_output_stream(
                &stream_config,
                move |out: &mut [f32], _| {
                    fill(out, &mut consumer, &frames, &volume, ch, &mut eq_bank, &eq_all)
                },
                err_fn,
                None,
            ),
            cpal::SampleFormat::I16 => {
                let frames = Arc::clone(&self.frames);
                let volume = Arc::clone(&self.volume);
                device.build_output_stream(
                    &stream_config,
                    move |out: &mut [i16], _| {
                        let mut tmp = vec![0f32; out.len()];
                        fill(
                            &mut tmp,
                            &mut consumer,
                            &frames,
                            &volume,
                            ch,
                            &mut eq_bank,
                            &eq_all,
                        );
                        for (o, s) in out.iter_mut().zip(tmp.iter()) {
                            *o = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                        }
                    },
                    err_fn,
                    None,
                )
            }
            _ => return Err("暂不支持的采样格式".to_string()),
        }
        .map_err(|e| format!("创建音频流失败: {e}"))?;

        stream.play().map_err(|e| e.to_string())?;
        self.stream = Some(stream);

        // 网络盘偶尔会"进程起来了、文件也打开了，但一个采样都读不出来"，界面就一直转解码中。
        // 但整轨大文件（CUE 几百兆）在 SMB 上 open + 探测本身就可能十几秒，
        // 上限给太紧会把本来能放的音乐掐掉，所以放到 30 秒：正常读盘慢就让它慢慢读
        {
            let watch_child = Arc::clone(&child);
            let watch_playing = Arc::clone(&self.playing);
            let watch_session = Arc::clone(&self.session);
            let watch_pushed = Arc::clone(&self.pushed);
            let watch_ended = Arc::clone(&self.ended);
            let watch_err = Arc::clone(&self.err);
            std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(30);
                loop {
                    if watch_pushed.load(Ordering::Relaxed) > 0 {
                        return;
                    }
                    if !watch_playing.load(Ordering::Relaxed) {
                        return;
                    }
                    if watch_session.load(Ordering::SeqCst) != my_session {
                        return;
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                if let Ok(mut c) = watch_child.lock() {
                    let _ = c.kill();
                    let _ = c.try_wait();
                }
                if let Ok(mut slot) = watch_err.lock() {
                    if slot.is_none() {
                        *slot = Some("网络盘这边 30 秒还没读出声音，这次播放先停了（再点一次通常就好）".to_string());
                    }
                }
                watch_playing.store(false, Ordering::Relaxed);
                watch_ended.store(true, Ordering::SeqCst);
            });
        }

        self.child = Some(child);
        Ok(())
    }
    fn pause(&self) {
        self.playing.store(false, Ordering::Relaxed);
        if let Some(stream) = &self.stream {
            let _ = stream.pause();
        }
    }

    fn resume(&self) {
        self.playing.store(true, Ordering::Relaxed);
        if let Some(stream) = &self.stream {
            let _ = stream.play();
        }
    }

    fn set_volume(&self, v: f32) {
        self.volume
            .store((v.clamp(0.0, 1.5) * 1000.0) as u64, Ordering::Relaxed);
    }
}

/// 等 ffmpeg 的退出码落地；超时按"没有失败信息"处理，宁可漏报一次也不误报
fn wait_exit(exit: &Arc<Mutex<Option<i32>>>, ms: u64) -> Option<i32> {
    let started = Instant::now();
    loop {
        if let Ok(slot) = exit.lock() {
            if let Some(code) = *slot {
                return Some(code);
            }
        }
        if started.elapsed() >= Duration::from_millis(ms) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 弹窗里给人看的一句话：原文照旧进 decoder.log，屏幕上只说人话
fn friendly_error(text: &str) -> String {
    let t = text.to_ascii_lowercase();
    if t.contains("nothing was written into output file")
        || t.contains("invalid data found")
        || t.contains("moov atom not found")
        || t.contains("could not find codec parameters")
    {
        return "这个文件解不出音频，可能已损坏或不是支持的音频格式（详见 decoder.log）".to_string();
    }
    if t.contains("no such file") || t.contains("error opening input") {
        return "文件打不开了，路径可能变了或盘没连上".to_string();
    }
    text.to_string()
}

/// 解码器说的话不弹窗，但得留痕：追加到 %LOCALAPPDATA%\MusicPlayer\decoder.log，
/// 超过 512KB 就整个换掉，避免跑久了把盘吃满
fn log_decoder(text: &str) {
    let dir = std::env::var("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join("MusicPlayer");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("decoder.log");
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 512 * 1024 {
            let _ = std::fs::remove_file(&path);
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        use std::io::Write;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{stamp}] {text}");
    }
}

fn fill(
    out: &mut [f32],
    consumer: &mut ringbuf::HeapCons<f32>,
    frames: &Arc<AtomicU64>,
    volume: &Arc<AtomicU64>,
    channels: usize,
    eq: &mut EqBank,
    eq_want: &Arc<Mutex<[f32; 10]>>,
) {
    let vol = volume.load(Ordering::Relaxed) as f32 / 1000.0;
    let read = consumer.pop_slice(out);
    for s in out[read..].iter_mut() {
        *s = 0.0;
    }
    if let Ok(want) = eq_want.lock() {
        if *want != eq.gains {
            eq.retune(*want);
        }
    }
    eq.apply(&mut out[..read]);
    for s in out[..read].iter_mut() {
        *s *= vol;
    }
    frames.fetch_add((read / channels.max(1)) as u64, Ordering::Relaxed);
}

/// 频谱下限/上限：40Hz 以下多是直流和噪声，12kHz 以上基本只剩齿音
const SPEC_F_MIN: f32 = 40.0;const SPEC_F_MAX: f32 = 12_000.0;
/// 显示动态范围：-72dB 压到 0，0dB 顶到 1
const SPEC_DB_FLOOR: f32 = 72.0;

/// 把一窗采样算成 SPECTRUM_BANDS 个频段能量（0..1），带峰值回落，
/// 回落沿用上一帧的值，所以柱子落下去是滑的、不是一帧跳空
fn spectrum_bands(samples: &[f32], rate: u32, prev: &mut [f32]) {
    let windowed = hann_window(samples);
    let Ok(spec) = samples_fft_to_spectrum(
        &windowed,
        rate,
        FrequencyLimit::All,
        Some(&divide_by_N),
    ) else {
        return;
    };

    let mut fresh = [0.0f32; SPECTRUM_BANDS];
    // 先按频率把窗口里的 bin 排好（FFT 数据本来升序），再按段扫
    let points: Vec<(f32, f32)> = spec
        .data()
        .iter()
        .map(|(fr, val)| (fr.val(), val.val()))
        .filter(|(f, _)| *f >= SPEC_F_MIN && *f <= SPEC_F_MAX)
        .collect();

    let ratio = SPEC_F_MAX / SPEC_F_MIN;
    let mut cursor = 0usize;
    for (band, slot) in fresh.iter_mut().enumerate() {
        let lo = SPEC_F_MIN * ratio.powf(band as f32 / SPECTRUM_BANDS as f32);
        let hi = SPEC_F_MIN * ratio.powf((band + 1) as f32 / SPECTRUM_BANDS as f32);
        while cursor < points.len() && points[cursor].0 < lo {
            cursor += 1;
        }
        let mut peak = 0.0f32;
        let mut hit = false;
        let mut j = cursor;
        while j < points.len() && points[j].0 < hi {
            peak = peak.max(points[j].1);
            hit = true;
            j += 1;
        }
        if !hit {
            // 低端一段只有几 Hz（44.1k/2048 点下一个 bin 就 21.5Hz），窄到落不进任何
            // bin 中心，直接留 0 就会有几根柱子永远不动。这里在左右两个 bin 之间按
            // 对数频率插值，比"照抄最近那个 bin"更顺，不会几根柱子抬得一样高。
            let mid = (lo * hi).sqrt();
            let at = points.partition_point(|p| p.0 < mid);
            let left = at.checked_sub(1).map(|i| points[i]);
            let right = points.get(at).copied();
            peak = match (left, right) {
                (Some(l), Some(r)) => {
                    let span = (r.0 / l.0).ln();
                    let t = if span > 0.0 {
                        ((mid / l.0).ln() / span).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    l.1 * (1.0 - t) + r.1 * t
                }
                (Some(l), None) => l.1,
                (None, Some(r)) => r.1,
                (None, None) => 0.0,
            };
        }
        *slot = peak;
        cursor = j;
    }

    for (i, raw) in fresh.iter().enumerate() {
        let db = 20.0 * raw.max(1e-6).log10();
        let level = ((db + SPEC_DB_FLOOR) / SPEC_DB_FLOOR).clamp(0.0, 1.0);
        prev[i] = level.max(prev[i] * 0.78);
    }
}

/// 10 段定点均衡的频点（Hz），和常见播放器的十段布局一致
pub const EQ_HZ: [f32; 10] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16_000.0,
];
/// 每段的 Q：点窄了会像梳状滤波，宽一点才像"调风格"而不是"调峰"
const EQ_Q: f32 = 1.1;
/// 增益不到这个量就别开滤波，省得白算
const EQ_EPS: f32 = 0.05;

pub struct EqPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub note: &'static str,
    /// 对应 EQ_HZ 十段的增益（dB）
    pub gains: [f32; 10],
}

/// 预设增益都压在 ±6dB 内：抬得再狠一些，低码率音源会直接把齿音放大成噪声
pub const EQ_PRESETS: &[EqPreset] = &[
    EqPreset {
        id: "flat",
        name: "关闭",
        note: "关掉均衡器，声音原样出来，一个频段都不动",
        gains: [0.0; 10],
    },
    EqPreset {
        id: "pop",
        name: "流行",
        note: "低频稍抬、中高频提亮，人声靠前",
        gains: [2.0, 2.5, 1.5, 0.5, -1.0, -0.5, 1.0, 2.0, 2.5, 1.5],
    },
    EqPreset {
        id: "rock",
        name: "摇滚",
        note: "鼓和贝斯有劲，吉他不糊",
        gains: [3.0, 2.5, 1.0, -1.0, -2.0, -0.5, 1.5, 3.0, 3.5, 2.5],
    },
    EqPreset {
        id: "classical",
        name: "古典",
        note: "整体平，只把厅堂感和弦乐亮度托起来",
        gains: [1.0, 0.5, -0.5, -1.5, -1.0, 0.0, 1.0, 1.5, 2.0, 2.5],
    },
    EqPreset {
        id: "vocal",
        name: "人声",
        note: "压低两头，中频站出来，听歌听词用",
        gains: [-3.0, -2.5, -1.5, 1.0, 3.0, 3.5, 2.5, 0.5, -1.5, -3.0],
    },
    EqPreset {
        id: "bass",
        name: "低音",
        note: "只加下盘，适合小音箱和耳机",
        gains: [5.0, 4.0, 3.0, 1.5, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0],
    },
];

pub fn eq_gains_for(id: &str) -> [f32; 10] {
    EQ_PRESETS
        .iter()
        .find(|p| p.id == id)
        .map(|p| p.gains)
        .unwrap_or([0.0; 10])
}

/// 自定义档的增益上限：和预设一样压在 ±6dB，别让用户把齿音推成噪声
pub const EQ_GAIN_MAX: f32 = 6.0;

/// 把外来增益夹到合法范围：数量不对、NaN、越界一律收进 ±6dB
pub fn sanitize_eq_gains(raw: &[f32]) -> [f32; 10] {
    let mut out = [0.0f32; 10];
    for (i, v) in out.iter_mut().enumerate() {
        let g = raw.get(i).copied().unwrap_or(0.0);
        *v = if g.is_finite() {
            g.clamp(-EQ_GAIN_MAX, EQ_GAIN_MAX)
        } else {
            0.0
        };
    }
    out
}

/// 每个声道一套十段滤波，系数变化时原地换系数、保留内部状态，切换预设不会"啪"一声
struct EqBank {
    channels: usize,
    rate: u32,
    gains: [f32; 10],
    active: bool,
    filters: Vec<DirectForm1<f32>>,
}

impl EqBank {
    fn new(rate: u32, channels: usize, gains: [f32; 10]) -> Self {
        let mut bank = Self {
            channels,
            rate,
            gains,
            active: false,
            filters: Vec::new(),
        };
        bank.rebuild(gains);
        bank
    }

    fn rebuild(&mut self, gains: [f32; 10]) {
        self.gains = gains;
        self.active = gains.iter().any(|g| g.abs() > EQ_EPS);
        self.filters.clear();
        if !self.active {
            return;
        }
        let fs = self.rate as f32;
        let q = EQ_Q;
        for _ in 0..self.channels.max(1) {
            for (i, hz) in EQ_HZ.iter().enumerate() {
                let coeffs = Coefficients::<f32>::from_params(
                    Type::PeakingEQ(gains[i]),
                    fs.hz(),
                    hz.hz(),
                    q,
                )
                .unwrap_or(Coefficients {
                    a1: 0.0,
                    a2: 0.0,
                    b0: 1.0,
                    b1: 0.0,
                    b2: 0.0,
                });
                self.filters.push(DirectForm1::<f32>::new(coeffs));
            }
        }
    }

    /// 换增益：滤波对象还在，只把系数换掉
    fn retune(&mut self, gains: [f32; 10]) {
        if gains == self.gains {
            return;
        }
        if !self.active || !gains.iter().any(|g| g.abs() > EQ_EPS) {
            self.rebuild(gains);
            return;
        }
        let fs = self.rate as f32;
        for i in 0..EQ_HZ.len() {
            let coeffs = Coefficients::<f32>::from_params(
                Type::PeakingEQ(gains[i]),
                fs.hz(),
                EQ_HZ[i].hz(),
                EQ_Q,
            );
            if let Ok(coeffs) = coeffs {
                for c in 0..self.channels.max(1) {
                    if let Some(f) = self.filters.get_mut(c * EQ_HZ.len() + i) {
                        f.update_coefficients(coeffs);
                    }
                }
            }
        }
        self.gains = gains;
    }

    fn apply(&mut self, samples: &mut [f32]) {
        if !self.active || self.filters.is_empty() {
            return;
        }
        let ch = self.channels.max(1);
        for frame in samples.chunks_exact_mut(ch) {
            for (c, s) in frame.iter_mut().enumerate() {
                let base = c * EQ_HZ.len();
                for b in 0..EQ_HZ.len() {
                    *s = self.filters[base + b].run(*s);
                }
            }
        }
    }
}

#[cfg(test)]
mod spectrum_tests {
    use super::*;

    /// 440Hz 正弦应该落在对数频轴的中低频段，且那一段是全谱最高的
    #[test]
    fn maps_sine_to_expected_band() {
        let rate = 44_100u32;
        let samples: Vec<f32> = (0..SPEC_SIZE)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / rate as f32).sin() * 0.5)
            .collect();
        let mut prev = vec![0.0f32; SPECTRUM_BANDS];
        spectrum_bands(&samples, rate, &mut prev);

        let peak = prev
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap();
        assert!(
            (17..=23).contains(&peak.0),
            "440Hz 落在第 {} 个频段，超出预期范围",
            peak.0
        );
        assert!(*peak.1 > 0.4, "峰值只有 {}", peak.1);
        assert!(prev[0] < 0.2 && prev[SPECTRUM_BANDS - 1] < 0.2, "旁瓣太吵");
    }

    /// 静音必须落在谷底，否则画面上会一直有柱子
    #[test]
    fn silence_stays_flat() {
        let mut prev = vec![0.0f32; SPECTRUM_BANDS];
        spectrum_bands(&vec![0.0f32; SPEC_SIZE], 44_100, &mut prev);
        assert!(prev.iter().all(|v| *v == 0.0));
    }

    /// 低端几段比一个 bin 还窄，不能让它们停在 0（真机上就是"几根柱子不动"）
    #[test]
    fn low_bands_do_not_stay_dead() {
        let rate = 44_100u32;
        for hz in [60.0f32, 110.0, 220.0] {
            let samples: Vec<f32> = (0..SPEC_SIZE)
                .map(|i| (2.0 * std::f32::consts::PI * hz * i as f32 / rate as f32).sin() * 0.5)
                .collect();
            let mut prev = vec![0.0f32; SPECTRUM_BANDS];
            spectrum_bands(&samples, rate, &mut prev);
            // 纯正弦本来就只在局部有能量，但能量区间里不该出现夹在中间的空段
            let first = prev.iter().position(|v| *v > 0.02);
            let last = prev.iter().rposition(|v| *v > 0.02);
            if let (Some(a), Some(b)) = (first, last) {
                let hole = (a..=b).any(|i| prev[i] == 0.0);
                assert!(!hole, "{hz}Hz 中间有空段：{prev:?}");
            }
        }
    }

    /// 低音预设：低频该被抬起，高频基本不动；平直预设必须原样穿过
    #[test]
    fn eq_boosts_bass_and_flat_is_identity() {
        let rate = 44_100u32;
        let sine = |hz: f32| -> Vec<f32> {
            (0..4096)
                .map(|i| (2.0 * std::f32::consts::PI * hz * i as f32 / rate as f32).sin() * 0.3)
                .collect()
        };
        let rms = |v: &[f32]| (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt();

        let low = sine(60.0);
        let high = sine(9_000.0);
        let (low_raw, high_raw) = (rms(&low), rms(&high));

        let mut bass = EqBank::new(rate, 1, eq_gains_for("bass"));
        let mut low_b = low.clone();
        let mut high_b = high.clone();
        bass.apply(&mut low_b);
        bass.apply(&mut high_b);
        assert!(
            rms(&low_b) > low_raw * 1.3,
            "60Hz 只涨到 {}（原来 {low_raw}）",
            rms(&low_b)
        );
        assert!(
            (rms(&high_b) - high_raw).abs() < high_raw * 0.15,
            "9kHz 不该被动到：{} vs {high_raw}",
            rms(&high_b)
        );

        let mut flat = EqBank::new(rate, 1, eq_gains_for("flat"));
        let mut low_f = low.clone();
        flat.apply(&mut low_f);
        assert_eq!(low_f, low, "关闭预设不能改采样");
    }

    #[test]
    fn custom_gains_are_clamped_and_padded() {
        // 只给 3 段、其中一段爆表：缺的补 0，多的夹到 ±6
        let g = sanitize_eq_gains(&[12.0, -9.0, 1.5]);
        assert_eq!(g, [6.0, -6.0, 1.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);

        // NaN / 无穷不能漏进滤波，否则整条链输出 NaN
        let g = sanitize_eq_gains(&[f32::NAN, f32::INFINITY, 3.0]);
        assert_eq!(g, [0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);

        // 用户自己拖的一套要有可听的变化：低端抬、高端压
        let mut bank = EqBank::new(44_100, 1, sanitize_eq_gains(&[5.0, 4.0, 2.0]));
        let mut x: Vec<f32> = (0..4096)
            .map(|i| (2.0 * std::f32::consts::PI * 60.0 * i as f32 / 44_100.0).sin() * 0.3)
            .collect();
        let before = (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt();
        bank.apply(&mut x);
        let after = (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt();
        assert!(after > before * 1.3, "自定义抬 5dB 后 60Hz 应明显变响：{after} vs {before}");
    }
}
