#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

const USAGE: &str = "\
清风明月音乐播放器 v0.1.0 — 命令行入口

带参数运行走命令行，返回 JSON 到标准输出；不带参数直接开界面。

  --inspect <文件>              单曲规格自检：格式、采样率、位深、内容上限，以及 22kHz 以上还有没有东西
  --inspect-txt <文件> <输出>    同上，把测量数据写成 txt
  --inspect-all <目录>          目录内逐首自检，输出 JSON 列表
  --sweep <目录>                曲库分堆：把容器装得下 48kHz 以上的文件分成「真有料 / CD 升采样」
  --spectrum <文件> [秒]        文本频谱（谱线数据，不是图）
  --scan <目录>                 扫描目录，返回识别到的曲目
  --import <文件…> [--]         把文件写进曲库索引
  --play <文件> [秒] [起点ms]    无界面解码播放若干秒，回报实际播出情况
  --assets <文件>               取这首歌的歌词与封面（本地没有就现取）
  --lyrics <歌名> <歌手> [时长ms] 查歌词
  --cover <歌名> <歌手> [专辑]    查封面
  --audio-info                  音频输出设备信息
  --help, -h                    本说明
  --version, -V                 版本号

注意：release 构建是 windows_subsystem=\"windows\"，没有控制台，输出看不到；
命令行入口请在 debug 构建上用（见 README「开发 → 命令行入口」）。
";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{USAGE}");
        return;
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("qingfeng-mingyue {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--scan") {
        if let Some(path) = args.get(pos + 1) {
            println!("{}", qingfeng_mingyue_lib::cli_scan(path));
            return;
        }
    }
    if let Some(pos) = args.iter().position(|a| a == "--import") {
        let paths: Vec<String> = args[pos + 1..]
            .iter()
            .take_while(|a| !a.starts_with("--"))
            .cloned()
            .collect();
        println!("{}", qingfeng_mingyue_lib::cli_import(&paths));
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--play") {
        if let Some(path) = args.get(pos + 1) {
            let secs: u64 = args.get(pos + 2).and_then(|s| s.parse().ok()).unwrap_or(3);
            let start_ms: i64 = args.get(pos + 3).and_then(|s| s.parse().ok()).unwrap_or(0);
            println!("{}", qingfeng_mingyue_lib::cli_play(path, secs, start_ms));
            return;
        }
    }
    if let Some(pos) = args.iter().position(|a| a == "--sweep") {
        if let Some(path) = args.get(pos + 1) {
            println!("{}", qingfeng_mingyue_lib::cli_sweep(path));
            return;
        }
    }
    if let Some(pos) = args.iter().position(|a| a == "--assets") {
        if let Some(path) = args.get(pos + 1) {
            println!("{}", qingfeng_mingyue_lib::cli_assets(path));
            return;
        }
    }
    if let Some(pos) = args.iter().position(|a| a == "--lyrics") {
        let title = args.get(pos + 1).cloned().unwrap_or_default();
        let artist = args.get(pos + 2).cloned().unwrap_or_default();
        // 第三个参数是本机这版的时长（毫秒），用它挡掉同名不同版本的词
        let dur_ms: i64 = args
            .get(pos + 3)
            .and_then(|v| v.trim().parse::<i64>().ok())
            .unwrap_or(0);
        println!("{}", qingfeng_mingyue_lib::cli_lyrics(&title, &artist, dur_ms));
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--cover") {
        let title = args.get(pos + 1).cloned().unwrap_or_default();
        let artist = args.get(pos + 2).cloned().unwrap_or_default();
        let album = args.get(pos + 3).cloned().unwrap_or_default();
        println!("{}", qingfeng_mingyue_lib::cli_cover(&title, &artist, &album));
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--inspect") {
        if let Some(path) = args.get(pos + 1) {
            println!("{}", qingfeng_mingyue_lib::cli_inspect(path));
            return;
        }
    }
    if let Some(pos) = args.iter().position(|a| a == "--inspect-txt") {
        if let (Some(path), Some(dest)) = (args.get(pos + 1), args.get(pos + 2)) {
            println!("{}", qingfeng_mingyue_lib::cli_inspect_txt(path, dest));
            return;
        }
    }
    if let Some(pos) = args.iter().position(|a| a == "--inspect-all") {
        if let Some(dir) = args.get(pos + 1) {
            println!("{}", qingfeng_mingyue_lib::cli_inspect_all(dir));
            return;
        }
    }
    if args.iter().any(|a| a == "--audio-info") {
        println!("{}", qingfeng_mingyue_lib::cli_audio_info());
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--spectrum") {
        if let Some(path) = args.get(pos + 1) {
            let secs: u64 = args.get(pos + 2).and_then(|s| s.parse().ok()).unwrap_or(3);
            println!("{}", qingfeng_mingyue_lib::cli_spectrum(path, secs));
            return;
        }
    }
    // 认不出来又确实带了参数，就别悄悄开界面，直接把用法打出来
    if let Some(unknown) = args.iter().skip(1).find(|a| a.starts_with('-')) {
        eprintln!("未知参数：{unknown}\n");
        eprint!("{USAGE}");
        std::process::exit(2);
    }
    qingfeng_mingyue_lib::run()
}
