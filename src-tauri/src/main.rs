#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let args: Vec<String> = std::env::args().collect();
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
    qingfeng_mingyue_lib::run()
}
