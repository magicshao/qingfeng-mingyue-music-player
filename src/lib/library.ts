import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open, save } from '@tauri-apps/plugin-dialog'

export interface TrackRow {
  id: number
  title: string
  artist: string
  album: string
  durationMs: number
  format: string
  path: string
  trackNo: number | null
  cueStartMs: number
  favorite: boolean
}

export interface ScanReport {
  root: string
  added: number
  skipped: number
  failed: number
}

export interface LyricLine {
  ms: number
  text: string
}

export interface MediaAssets {
  cover: string | null
  coverFrom: string
  lyrics: LyricLine[]
  lyricsFrom: string
}

export function inTauri(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window
}

export async function mediaAssets(path: string): Promise<MediaAssets> {
  return invoke<MediaAssets>('media_assets', { path })
}

/** 在线歌词，附带它来自哪个版本；取不到返回 null */
export interface OnlineLyrics {
  lines: LyricLine[]
  /** 命中版本的歌手，可能为空 */
  artist: string
  /** 命中版本的时长（毫秒），不知道时为 0 */
  durMs: number
  /** 和本机这版时长差太多：多半是别的版本的词，界面要说清楚 */
  suspect: boolean
}

export async function onlineLyrics(
  title: string,
  artist: string,
  durMs = 0,
): Promise<OnlineLyrics | null> {
  return invoke<OnlineLyrics | null>('lyrics_online', { title, artist, durMs })
}

export interface OnlineCover {
  data: string
  from: string
}

/** 在线封面：strict=true 时歌手必须也对得上（宁缺勿错）；取不到返回 null */
export async function onlineCover(
  title: string,
  artist: string,
  album: string,
  strict = true,
): Promise<OnlineCover | null> {
  return invoke<OnlineCover | null>('cover_online', { title, artist, album, strict })
}

/** 清空联网封面缓存（图像和"没找到"的记录一起清），返回删掉的文件数 */
export async function clearCoverCache(): Promise<number> {
  return invoke<number>('cover_cache_clear')
}

/** 拖放这类只能在真窗口里复现的问题，留痕到 %LOCALAPPDATA%\MusicPlayer\debug.log */
export async function debugLog(msg: string): Promise<void> {
  try {
    await invoke('debug_log', { msg })
  } catch {
    // 日志写不进去不影响功能
  }
}

export async function listTracks(): Promise<TrackRow[]> {
  return invoke<TrackRow[]>('list_tracks')
}

export async function listRoots(): Promise<string[]> {
  return invoke<string[]>('list_roots')
}

export async function scanDir(path: string, depth?: number): Promise<ScanReport> {
  return invoke<ScanReport>('scan_dir', { path, depth })
}

/** 拖进来的路径：目录入库为曲库根，单曲只登记一首，.cue 扫它所在目录
 *  rememberRoot = false 时只入库不记根（拖动进来的文件夹不进「我的音乐」） */
export async function importPaths(
  paths: string[],
  depth?: number,
  rememberRoot = true,
): Promise<ScanReport> {
  return invoke<ScanReport>('import_paths', { paths, depth, rememberRoot })
}

export async function pickDirectory(): Promise<string | null> {
  const picked = await open({ directory: true, multiple: false, title: '选择音乐目录' })
  return typeof picked === 'string' ? picked : null
}

/** 选缓存目录（和选音乐目录分开，标题不一样免得看错） */
export async function pickCacheDir(): Promise<string | null> {
  const picked = await open({ directory: true, multiple: false, title: '选择缓存目录' })
  return typeof picked === 'string' ? picked : null
}

/** 选一个或多个音频文件加进曲库（和拖单曲进来的路径相同） */
export async function pickFiles(): Promise<string[]> {
  const picked = await open({
    directory: false,
    multiple: true,
    title: '选择音乐文件',
    filters: [
      { name: '音频', extensions: ['mp3', 'flac', 'wav', 'ape', 'aif', 'aiff', 'm4a', 'ogg', 'dsf', 'dff', 'cue'] },
    ],
  })
  if (typeof picked === 'string') return [picked]
  return Array.isArray(picked) ? picked : []
}

/** 转换工具用的文件选择：可选的音频格式，外加当前构建额外支持的容器（公开构建为空） */
let extraExtsCache: string[] | null = null
async function extraInputExts(): Promise<string[]> {
  if (extraExtsCache) return extraExtsCache
  try {
    extraExtsCache = await invoke<string[]>('extra_input_exts')
  } catch {
    extraExtsCache = []
  }
  return extraExtsCache
}

export async function pickConvertSources(): Promise<string[]> {
  const extra = await extraInputExts()
  const picked = await open({
    directory: false,
    multiple: true,
    title: '选择要转换的文件',
    filters: [
      {
        name: '音频',
        extensions: ['mp3', 'flac', 'wav', 'ape', 'aif', 'aiff', 'm4a', 'ogg', 'wma', 'dsf', 'dff', ...extra],
      },
    ],
  })
  if (typeof picked === 'string') return [picked]
  return Array.isArray(picked) ? picked : []
}

/** 规格自检用的文件选择：只认标准音频，加密容器不在这里开 */
export async function pickInspectSource(): Promise<string | null> {
  const picked = await open({
    directory: false,
    multiple: false,
    title: '选择要自检的文件',
    filters: [
      {
        name: '音频',
        extensions: ['mp3', 'flac', 'wav', 'ape', 'aif', 'aiff', 'm4a', 'ogg', 'wma', 'dsf', 'dff'],
      },
    ],
  })
  return typeof picked === 'string' ? picked : null
}

export interface InspectReport {
  name: string
  format: string
  sampleRate: number
  bits: number
  channels: number
  durationMs: number
  sizeBytes: number
  bitrateKbps: number
  verdict: string
  tone: 'good' | 'warn' | 'bad' | 'plain'
  note: string
  fullDb: number | null
  probes: { hz: number; db: number }[]
  edgeHz: number
  lineDb: number | null
  spectrum: string
  cached: boolean
}

/** fixed：频谱图纵轴用统一 99kHz 尺子（true）还是贴着文件自己的上限（false） */
export async function inspectAudio(path: string, fixed = true): Promise<InspectReport> {
  return invoke<InspectReport>('inspect_audio', { path, fixed })
}

export async function inspectClearCache(): Promise<number> {
  return invoke<number>('inspect_clear_cache')
}

/** 把这次的频谱图另存到用户挑的位置：文件名默认带曲名，扩展名固定 png */
export async function saveInspectSpectrum(
  source: string,
  title: string,
  fixed = true,
): Promise<string | null> {
  const base = (title || '频谱图').replace(/[\\/:*?"<>|]/g, '_')
  const dest = await save({
    title: '保存频谱图',
    defaultPath: `${base}_频谱.png`,
    filters: [{ name: 'PNG 图片', extensions: ['png'] }],
  })
  if (typeof dest !== 'string' || !dest) return null
  return invoke<string>('inspect_export_spectrum', { path: source, dest, fixed })
}

/** 把规格与实测数据存成 txt：只存测出来的数，不写结论 */
export async function saveInspectReport(source: string, title: string): Promise<string | null> {
  const base = (title || '规格自检').replace(/[\\/:*?"<>|]/g, '_')
  const dest = await save({
    title: '保存测量记录',
    defaultPath: `${base}_规格.txt`,
    filters: [{ name: '文本文件', extensions: ['txt'] }],
  })
  if (typeof dest !== 'string' || !dest) return null
  return invoke<string>('inspect_export_report', { path: source, dest })
}

export interface SweepRow {
  name: string
  path: string
  format: string
  sampleRate: number
  bits: number
  edgeHz: number
  /** real = 真有料，upsample = CD 升采样 */
  class: 'real' | 'upsample'
  sizeBytes: number
  /** 抽样那一段各探测点的实测电平（dB），只在命令行校准时看 */
  probes?: [number, number][]
  /** 抽样那一段的整体电平（dB） */
  fullDb?: number
  /** 抽样取的是从第几秒开始的那一段 */
  clipStart?: number
}

/** 曲库分堆：扫一个目录，只挑容器 >48kHz 的抽样量，返回两堆结果 */
export async function sweepInspect(root: string): Promise<SweepRow[]> {
  return invoke<SweepRow[]>('inspect_sweep', { root })
}

/** 扫描进度：done / total，stage 是"看规格"或"抽样量" */
export function onSweepProgress(
  cb: (p: { done: number; total: number; stage: string; name: string }) => void,
): Promise<() => void> {
  return listen<[number, number, string, string]>('inspect://sweep-progress', (e) => {
    const [done, total, stage, name] = e.payload
    cb({ done, total, stage, name })
  })
}

export async function saveInspectSweep(): Promise<string | null> {
  const today = new Date()
  const stamp = `${today.getFullYear()}${String(today.getMonth() + 1).padStart(2, '0')}${String(today.getDate()).padStart(2, '0')}`
  const dest = await save({
    title: '保存分堆结果',
    defaultPath: `曲库分堆_${stamp}.csv`,
    filters: [{ name: 'CSV 表格', extensions: ['csv'] }],
  })
  if (typeof dest !== 'string' || !dest) return null
  return invoke<string>('inspect_export_sweep', { dest })
}

/** 红心开合，写库失败就抛错让前端回滚 */
export async function setFavorite(id: number, favorite: boolean): Promise<boolean> {
  return invoke<boolean>('set_favorite', { id, favorite })
}

/** 歌单里存的是有序的曲目 id，顺序就是列表顺序 */
export async function listPlaylist(): Promise<number[]> {
  return invoke<number[]>('list_playlist')
}

export async function playlistAdd(ids: number[]): Promise<number> {
  return invoke<number>('playlist_add', { ids })
}

export async function playlistRemove(ids: number[]): Promise<number> {
  return invoke<number>('playlist_remove', { ids })
}

export async function playlistClear(): Promise<number> {
  return invoke<number>('playlist_clear')
}

/** 从曲库移除：只删索引、记忽略规则，播放器不碰磁盘上的文件 */
export async function removeTracks(ids: number[]): Promise<number> {
  return invoke<number>('remove_tracks', { ids })
}

/** 按范围清除：album / artist / root / all，values 为空表示全部 */
export async function removeScope(scope: string, values: string[]): Promise<number> {
  return invoke<number>('remove_scope', { scope, values })
}

export interface Collection {
  id: number
  name: string
  count: number
}

export async function collectionsList(): Promise<Collection[]> {
  return invoke<Collection[]>('collections_list')
}

export async function collectionCreate(name: string): Promise<number> {
  return invoke<number>('collection_create', { name })
}

export async function collectionIds(id: number): Promise<number[]> {
  return invoke<number[]>('collection_ids', { id })
}

export async function collectionAdd(id: number, ids: number[]): Promise<number> {
  return invoke<number>('collection_add', { id, ids })
}

export async function collectionRemove(id: number, ids: number[]): Promise<number> {
  return invoke<number>('collection_remove', { id, ids })
}

/// 收藏夹内拖拽排序：把整条新顺序发过去，后端整体重写 pos
export async function collectionReorder(id: number, ids: number[]): Promise<void> {
  return invoke<void>('collection_reorder', { id, ids })
}

export interface ToolJob {
  id: number
  kind: string
  name: string
  state: 'queued' | 'running' | 'done' | 'failed' | 'canceled'
  progress: number
  note: string
}

export interface CdDrive {
  letter: string
  label: string
  tracks: string[]
}

export async function toolsJobs(): Promise<ToolJob[]> {
  return invoke<ToolJob[]>('tools_jobs')
}

export async function toolsConvert(files: string[], target: string, outDir: string): Promise<number> {
  return invoke<number>('tools_convert', { files, target, outDir })
}

export async function toolsCdScan(): Promise<[CdDrive[], boolean]> {
  return invoke<[CdDrive[], boolean]>('tools_cd_scan')
}

export async function toolsCdRip(
  letter: string,
  indexes: number[],
  target: string,
  outDir: string,
): Promise<number> {
  return invoke<number>('tools_cd_rip', { letter, indexes, target, outDir })
}

export async function toolsCancel(id: number): Promise<void> {
  return invoke<void>('tools_cancel', { id })
}

export async function toolsClearFinished(): Promise<void> {
  return invoke<void>('tools_clear_finished')
}

export async function collectionDelete(id: number): Promise<number> {
  return invoke<number>('collection_delete', { id })
}

export interface CacheInfo {
  dir: string
  usedBytes: number
  limitBytes: number
  files: number
  parts: number
}

export async function cacheInfo(): Promise<CacheInfo> {
  return invoke<CacheInfo>('cache_info')
}

/// 这首在网络盘上吗：网络盘才值得提示「正在读取网络盘」
export async function pathIsRemote(path: string): Promise<boolean> {
  return invoke<boolean>('path_is_remote', { path })
}

export async function cacheClear(): Promise<number> {
  return invoke<number>('cache_clear')
}

export async function cacheSetLimit(mb: number): Promise<CacheInfo> {
  return invoke<CacheInfo>('cache_set_limit', { mb })
}

export async function cacheSetDir(dir: string): Promise<CacheInfo> {
  return invoke<CacheInfo>('cache_set_dir', { dir })
}

/** 撤销最近一次清除/移除，返回 playlist / tracks / none */
export async function undoLast(): Promise<string> {
  return invoke<string>('undo_last')
}

export async function onScanProgress(cb: (done: number, added: number) => void) {
  return listen<[number, number]>('scan://progress', (e) => cb(e.payload[0], e.payload[1]))
}

export async function onPlaybackEnded(cb: () => void) {
  return listen('player://ended', () => cb())
}

// 网络盘上的歌要等后端拷一份到本地才能快起来：同一首只问一次，同时按也只拷一次
const preparedPath = new Map<string, string>()
const preparing = new Map<string, Promise<string>>()

export function prepareTrack(path: string): Promise<string> {
  if (!inTauri()) return Promise.resolve(path)
  const ready = preparedPath.get(path)
  if (ready) return Promise.resolve(ready)
  const running = preparing.get(path)
  if (running) return running
  // 后端最多为"拷本地"等 1.5 秒就回话；这里再兜一层，别让任何一版后端把播放永远押着
  const guard = new Promise<string>((resolve) => setTimeout(() => resolve(path), 6000))
  const job = Promise.race([invoke<string>('prepare_track', { path }), guard])
    .then((local) => {
      const use = local && local !== path ? local : path
      // 只有真拿到本地副本才记住；回的是源路径说明这次没拷成，下一遍还要再试
      if (use !== path) preparedPath.set(path, use)
      return use
    })
    .catch(() => path)
    .finally(() => {
      preparing.delete(path)
    })
  preparing.set(path, job)
  return job
}

export async function playFile(path: string, startMs = 0): Promise<void> {
  // 网上路径先换成缓存里的本地副本，ffmpeg 打开它只要几十毫秒
  const local = await prepareTrack(path)
  await invoke('player_play', { path: local, startMs })
}

export async function prefetchFile(path: string): Promise<void> {
  // 点选那一刻先把网络文件往本地缓存搬，跟起播走同一份缓存、不会重复拷
  void prepareTrack(path)
}

export async function pausePlayback(): Promise<void> {
  await invoke('player_pause')
}

export async function resumePlayback(): Promise<void> {
  await invoke('player_resume')
}

export async function stopPlayback(): Promise<void> {
  await invoke('player_stop')
}

export async function playbackPosition(): Promise<number> {
  return invoke<number>('player_position')
}

/// 频谱频段能量，0..1，长度固定
export async function playbackSpectrum(): Promise<number[]> {
  return invoke<number[]>('player_spectrum')
}

export interface EqPreset {
  id: string
  name: string
  note: string
  gains: number[]
}

export async function eqPresets(): Promise<EqPreset[]> {
  return invoke<EqPreset[]>('eq_presets')
}

export async function setEqPreset(id: string): Promise<void> {
  await invoke('player_set_eq', { id })
}

/// 自定义十段增益（dB），后端会夹到 ±6 并记住这套自己拖的
export async function setEqGains(gains: number[]): Promise<void> {
  await invoke('player_set_eq_gains', { gains })
}

export async function setVolume(volume: number): Promise<void> {
  await invoke('player_set_volume', { volume })
}

export interface EqState {
  preset: string
  gains: number[]
}

/// 回读后端当前均衡器（预设 id + 十段增益），启动时回填界面
export async function eqCurrent(): Promise<EqState> {
  return invoke<EqState>('eq_current')
}

export async function playerVolume(): Promise<number> {
  return invoke<number>('player_volume')
}

export async function lastPlayerError(): Promise<string | null> {
  return invoke<string | null>('player_error')
}
