# FFmpeg 集成说明

播放与转码都通过**独立进程**调用 ffmpeg，不做链接库集成：本项目以 MIT 发布，FFmpeg 保持独立分发，双方互不派生。

## 当前使用的构建

- 来源：https://github.com/BtbN/FFmpeg-Builds/releases （`ffmpeg-master-latest-win64-lgpl.zip`）
- 版本：N-131092-gd54a7f7220-20261229（2026-12-29 构建）
- 关键 configure 项：`--enable-version3`（即 LGPL-3.0），**无** `--enable-gpl`、**无** `--enable-nonfree`
- 放置位置：`src-tauri/ffmpeg/ffmpeg.exe`（已在 `.gitignore` 中排除，不进仓库）

运行时查找顺序：环境变量 `FFMPEG_PATH` → 可执行文件同目录 `ffmpeg.exe` → `resources/ffmpeg.exe` → 开发态 `src-tauri/ffmpeg/ffmpeg.exe`。

## 播放链路

```
文件 → ffmpeg(-f f32le -ar {设备采样率} -ac {设备声道数} -) → stdout
     → Rust ring buffer（3 秒） → cpal → WASAPI 共享模式输出
```

采样率与声道数取自当前默认输出设备的配置，重采样交给 ffmpeg 内置的 swr 完成，避免在 Rust 侧再写重采样。

## 许可义务

- 仓库内保留 FFmpeg 的 `LICENSE`/`COPYING` 说明与项目主页链接（见 README 第三方组件一节）。
- 对外分发安装包时，必须同时提供 FFmpeg 的许可文本与对应源码获取方式（指向 ffmpeg.org 或所用构建的源码地址），不得声称本项目的 MIT 许可覆盖 FFmpeg。
- 不得改用 GPL 构建（`--enable-gpl`）或含 nonfree 组件的构建，否则整个分发物必须按 GPL 处理。

## 升级方式

1. 下载同系列 LGPL 包，解压取 `bin/ffmpeg.exe` 覆盖 `src-tauri/ffmpeg/ffmpeg.exe`。
2. 运行 `qingfeng-mingyue.exe --play <文件> 3` 自检，确认能正常解码出声音且位置推进接近实时。
3. 更新本文档的版本行。
