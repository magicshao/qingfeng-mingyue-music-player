<script setup lang="ts">
import { computed, ref, watch, onMounted, nextTick } from 'vue'
import Icon from './components/Icon.vue'
import { FFTVisualizer } from '@fft-visualizer/vue'
import '@fft-visualizer/vue/style.css'
import { usePlayerStore, type PlayMode, type Track } from './stores/player'
import { WALLPAPERS, wallpaperUrl } from './lib/wallpapers'
import {
  cacheClear as clearCacheApi,
  cacheInfo as fetchCacheInfo,
  cacheSetDir as setCacheDirApi,
  cacheSetLimit as setCacheLimitApi,
  clearCoverCache as clearCoverCacheApi,
  collectionAdd as collectionAddApi,
  collectionCreate as collectionCreateApi,
  collectionDelete as collectionDeleteApi,
  collectionIds as fetchCollectionIds,
  collectionRemove as collectionRemoveApi,
  collectionReorder as collectionReorderApi,
  collectionsList as fetchCollections,
  debugLog,
  eqCurrent,
  eqPresets as fetchEqPresets,
  importPaths,
  inTauri,
  lastPlayerError,
  listPlaylist as fetchPlaylist,
  listRoots,
  listTracks,
  mediaAssets,
  onPlaybackEnded,
  onScanProgress,
  onlineCover,
  onlineLyrics,
  pausePlayback,
  pickCacheDir,
  pickConvertSources,
  pickDirectory,
  pickFiles,
  pickInspectSource,
  inspectAudio,
  inspectClearCache,
  saveInspectSpectrum,
  saveInspectReport,
  sweepInspect,
  saveInspectSweep,
  onSweepProgress,
  type SweepRow,
  pathIsRemote,
  playbackPosition,
  playbackSpectrum,
  playerVolume,
  playFile,
  playlistAdd as addToPlaylistApi,
  playlistClear as clearPlaylistApi,
  playlistRemove as removeFromPlaylistApi,
  prefetchFile,
  removeTracks as removeTracksApi,
  removeScope as removeScopeApi,
  resumePlayback,
  scanDir,
  setFavorite,
  setEqGains,
  setEqPreset,
  setVolume,
  toolsCancel,
  toolsCdScan,
  toolsCdRip,
  toolsClearFinished,
  toolsConvert,
  toolsJobs,
  undoLast as undoLastApi,
  type CdDrive,
  type CacheInfo,
  type Collection,
  type EqPreset,
  type InspectReport,
  type LyricLine,
  type OnlineLyrics,
  type ToolJob,
} from './lib/library'

const player = usePlayerStore()
const canScan = inTauri()
// 作者署名固定；版本号、构建日期由 vite 构建时注入（版本取自 Cargo.toml），这里不手改
const APP_AUTHOR = '綤翞'
const APP_VERSION = __APP_VERSION__
const APP_DATE = __APP_DATE__
const scanStatus = ref('')
const playError = ref('')
// 解码器原话可能有两三行，弹窗里只留开头，全文进 decoder.log
const playErrorText = computed(() => {
  const e = playError.value
  return e.length > 120 ? `${e.slice(0, 120)}…（完整报错见 decoder.log）` : e
})
const buffering = ref(false)
// 当前这首是不是在网络盘上：网络盘慢是常态，界面要说「正在读取网络盘」而不是「解码中」
const currentIsRemote = ref(false)
const query = ref('')
const searchInput = ref<HTMLInputElement | null>(null)
let silentSince = 0
// 网络盘卡住时界面只会一直转「解码中」，同一首歌只提醒一次，别反复弹
let slowNoticeFor = ''
let remoteProbeFor = ''

// 三分布局：左右两栏宽度可拖，存本地。缝宽和卡片内边距都取 --gap，保证上下左右一个数
const GAP = 12
const PAD = GAP * 2
const MIN_CONTENT = 520 // 中栏保底：曲目表各列不被挤变形，窗口再窄也不许压过去
const sideW = ref(Number(localStorage.getItem('layoutSide')) || 220)
const drawerW = ref(Number(localStorage.getItem('layoutDrawer')) || 320)

const appStyle = computed(() => ({
  gridTemplateColumns: `${sideW.value}px ${GAP}px 1fr ${GAP}px ${player.drawerOpen ? drawerW.value : 44}px`,
}))

function drawerCol() {
  return player.drawerOpen ? drawerW.value : 44
}

// 左栏最多能拖到哪：扣掉中栏保底之后剩多少
function maxSide() {
  const room = window.innerWidth - PAD - GAP * 2 - drawerCol() - MIN_CONTENT
  return Math.min(340, Math.max(176, room))
}

function maxDrawer() {
  const room = window.innerWidth - PAD - GAP * 2 - sideW.value - MIN_CONTENT
  return Math.min(520, Math.max(260, room))
}

function fitLayout() {
  sideW.value = Math.min(sideW.value, maxSide())
  drawerW.value = Math.min(drawerW.value, maxDrawer())
}

function startResize(e: PointerEvent, which: 'side' | 'drawer') {
  if (which === 'drawer' && !player.drawerOpen) return
  const el = e.currentTarget as HTMLElement
  const startX = e.clientX
  const base = which === 'side' ? sideW.value : drawerW.value
  el.setPointerCapture(e.pointerId)
  document.body.style.cursor = 'col-resize'
  document.body.style.userSelect = 'none'

  const move = (ev: PointerEvent) => {
    const dx = ev.clientX - startX
    if (which === 'side') sideW.value = Math.min(maxSide(), Math.max(176, base + dx))
    else drawerW.value = Math.min(maxDrawer(), Math.max(260, base - dx))
  }
  const up = () => {
    el.removeEventListener('pointermove', move)
    el.removeEventListener('pointerup', up)
    document.body.style.cursor = ''
    document.body.style.userSelect = ''
    localStorage.setItem(which === 'side' ? 'layoutSide' : 'layoutDrawer',
      String(which === 'side' ? sideW.value : drawerW.value))
  }
  el.addEventListener('pointermove', move)
  el.addEventListener('pointerup', up)
}

// 封面与歌词：内嵌优先，其次同目录图片 / 同名 .lrc，只读本地
const currentCover = ref<string | null>(null)
const lyricLines = ref<LyricLine[]>([])
const lyricOffsetMs = ref(Number(localStorage.getItem('lyricOffsetMs') || '0') || 0)
// 偏移框按「秒:毫秒」两段显示（00:00 / 05:30 / -02:15），前秒后百分秒，原生 number 框保不住格式才用文本框
const offsetDisplay = computed(() => {
  const sign = lyricOffsetMs.value < 0 ? '-' : ''
  const absMs = Math.abs(lyricOffsetMs.value)
  let sec = Math.floor(absMs / 1000)
  let cs = Math.round((absMs % 1000) / 10)
  if (cs >= 100) {
    sec += 1
    cs = 0
  }
  return `${sign}${String(sec).padStart(2, '0')}:${String(cs).padStart(2, '0')}`
})
// 在线拿走的那份词是不是来自别的版本，说明白，别让词静静地跟歌错开
const lyricsNote = ref('')

// 每首曲子自己记住的对齐量：翻唱版差的是前奏长短，全局一个数字根本不够用
const lyricOffsets = ref<Record<string, number>>(loadOffsets())

function loadOffsets(): Record<string, number> {
  try {
    const raw = JSON.parse(localStorage.getItem('lyricOffsets') || '{}')
    return raw && typeof raw === 'object' ? (raw as Record<string, number>) : {}
  } catch {
    return {}
  }
}

// 同一张合集里的翻唱版，前奏长短常常是一个模子出来的，对齐过一首就省下整张的活。
// 但实测同一张专辑里各曲对标的版本并不相同（张雨生 / 半吨兄弟 / 郭静…），
// 所以整张套用要带上"词源歌手"，对不上就宁可别用——否则套上去比不套更离谱
interface AlbumOffset {
  ms: number
  artist: string
}
const albumOffsets = ref<Record<string, AlbumOffset>>(loadAlbumOffsets())

function loadAlbumOffsets(): Record<string, AlbumOffset> {
  try {
    const raw = JSON.parse(localStorage.getItem('lyricAlbumOffsets') || '{}')
    if (!raw || typeof raw !== 'object') return {}
    const out: Record<string, AlbumOffset> = {}
    for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
      // 早一版存的是裸数字，没有词源信息，直接当它没写过
      if (typeof v === 'number') continue
      const it = v as Partial<AlbumOffset>
      if (typeof it?.ms === 'number' && typeof it?.artist === 'string') {
        out[k] = { ms: it.ms, artist: it.artist }
      }
    }
    return out
  } catch {
    return {}
  }
}

/// 专辑名缺失（母带、散装单曲）时不传播：那种"同一目录"里放的是完全不同的歌
function albumKeyOf(t?: { album?: string | null } | null): string {
  return (t?.album ?? '').trim().toLowerCase()
}

function normName(s: string): string {
  return s.replace(/\s+/g, '').toLowerCase()
}

// 这份在线词是从谁那一版拿的；本地 .lrc / 内嵌词时为空
const lyricsSourceArtist = ref('')

// 当前这首实际用的偏移：自己点过的最优先，其次是同专辑同一词源的，最后才回落设置里的全局值
const currentOffsetMs = computed(() => {
  const cur = player.current
  const path = cur?.path
  if (path && path in lyricOffsets.value) return lyricOffsets.value[path]
  const ak = albumKeyOf(cur)
  const shared = ak ? albumOffsets.value[ak] : undefined
  if (
    shared &&
    shared.artist &&
    lyricsSourceArtist.value &&
    normName(shared.artist) === normName(lyricsSourceArtist.value)
  ) {
    return shared.ms
  }
  return lyricOffsetMs.value
})

/** 播到某句时点那一行：把"现在"认成这句的起点，一下就把整首掰正，顺带整张合集 */
function alignToLine(i: number) {
  const line = lyricLines.value[i]
  const path = player.current?.path
  if (!line || line.ms < 0 || !path) return
  if (!player.playing) {
    showNotice('先让它放着，唱到这一句时再点', false, 3000)
    return
  }
  // 点偏了不乱改：只认"正在唱的那几句"附近的点击，免得滑一下就把整首带跑
  if (activeLyric.value >= 0 && Math.abs(i - activeLyric.value) > 3) {
    showNotice('要对齐就点正在唱的那一句', false, 3000)
    return
  }
  const off = Math.round((player.positionMs - line.ms) / 50) * 50
  if (Math.abs(off) > 180000) {
    showNotice('这差得太多，先看一眼点的是不是正在唱的那句', false, 4000)
    return
  }
  lyricOffsets.value = { ...lyricOffsets.value, [path]: off }
  localStorage.setItem('lyricOffsets', JSON.stringify(lyricOffsets.value))
  const ak = albumKeyOf(player.current)
  const src = lyricsSourceArtist.value
  if (ak && src) {
    albumOffsets.value = { ...albumOffsets.value, [ak]: { ms: off, artist: src } }
    localStorage.setItem('lyricAlbumOffsets', JSON.stringify(albumOffsets.value))
  }
  const sign = off >= 0 ? '晚' : '早'
  const span = Math.abs(off / 1000).toFixed(1)
  showNotice(
    ak && src
      ? `这首已对齐：整体${sign} ${span} 秒。这张合集里用同一版词的曲目也会跟着对齐`
      : `这首已对齐：整体${sign} ${span} 秒`,
    false,
    4000,
  )
}

/** 取消这首的手动对齐，退回全局设置 */
function clearOffsetForCurrent() {
  const cur = player.current
  const path = cur?.path
  const ak = albumKeyOf(cur)
  let hit = false
  if (path && path in lyricOffsets.value) {
    const next = { ...lyricOffsets.value }
    delete next[path]
    lyricOffsets.value = next
    localStorage.setItem('lyricOffsets', JSON.stringify(next))
    hit = true
  }
  if (ak && ak in albumOffsets.value) {
    const next = { ...albumOffsets.value }
    delete next[ak]
    albumOffsets.value = next
    localStorage.setItem('lyricAlbumOffsets', JSON.stringify(next))
    hit = true
  }
  if (!hit) return
  showNotice('这首和它那张合集的对齐都清掉了，回到设置里的偏移', false, 3000)
}

// 接受 秒:毫秒（05:30、-02:15）或纯秒数，统一转回秒交给 setLyricOffset 再 clamp
function parseOffset(raw: string): number {
  const t = raw.trim()
  if (!t) return 0
  const m = /^(-?)(\d+):(\d+)/.exec(t)
  if (m) {
    const sign = m[1] === '-' ? -1 : 1
    return sign * (Number(m[2]) + Number(m[3]) / 100)
  }
  const n = Number(t)
  return Number.isFinite(n) ? n : 0
}

function setLyricOffset(sec: number) {
  const ms = Number.isFinite(sec) ? Math.max(-20, Math.min(20, sec)) * 1000 : 0
  // 按 10ms 取整，对齐框里两位百分秒（0.01s）的显示粒度
  lyricOffsetMs.value = Math.round(ms / 10) * 10
  localStorage.setItem('lyricOffsetMs', String(lyricOffsetMs.value))
}


// 歌词开头的"作词/作曲/原唱"这类制作信息挤在头几秒里连着亮，看着像歌词抢跑，直接不显示。
// 有的 lrc 把它们排到十几秒之后、中间还夹一条"曲名-歌手"，所以不做"连续段"判断，
// 而是在开头十几行里逐行认标签
function cleanLyrics(lines: LyricLine[], title = ''): LyricLine[] {
  const keys = [
    '作词', '作曲', '编曲', '填词', '原唱', '演唱', '制作', '监制', '混音', '母带', '录音',
    '配唱', '和声', '吉他', '贝斯', '贝司', '键盘', '弦乐', '发行', '出品', '策划', '统筹',
    '宣发', '企划', '编写', '制作人', '录音师', '混音师', '出品人', '词', '曲',
    'lyric', 'compos', 'arrang', 'produc', 'mix', 'master', 'vocals', 'guitar', 'piano', 'op', 'sp',
  ]
  // 各家平台塞的授权声明，都不是歌词
  const marks = ['授权', '许可', '版权', '声明', '未经', '合法']
  const normTitle = title.replace(/\s+/g, '').toLowerCase()
  const isCredit = (line: LyricLine, index: number) => {
    const t = line.text.trim()
    if (!t) return true
    // 制作信息总是排在前一分钟里（有的 lrc 还把它们排到十几秒之后），
    // 按时间圈一个前缀段逐行认，比"连续几行"稳
    if (line.ms > 60000) return false
    if (marks.some(m => t.includes(m))) return true
    // 开头那条"曲名-歌手"，本来就不是要唱的词
    if (index < 6 && normTitle && t.replace(/\s+/g, '').toLowerCase().includes(normTitle)) return true
    const cut = Math.min(...[t.indexOf(':'), t.indexOf('：')].filter(i => i > 0))
    if (!isFinite(cut) || cut > 8) return false
    // 标签后面跟一长串的，多半是歌词里的"他说：……"，别当制作信息切掉
    if (t.length - cut > 24) return false
    const tag = t.slice(0, cut).replace(/\s/g, '').toLowerCase()
    return keys.some(k => tag.includes(k))
  }
  return lines.filter((line, i) => !isCredit(line, i))
}

const lyricBox = ref<HTMLElement | null>(null)
const lyricsLoading = ref(false)
const lyricsFrom = ref('')
const coverFrom = ref('')
// 封面来自文件本身（内嵌图 / 同目录图）还是刮来的：只有后者在关开关、清缓存时要让位
const isLocalCover = (from: string) => from === 'embed' || from === 'folder'
// 在线取词开关，默认开；关掉后只认本地内嵌与 .lrc
const onlineLyricsOn = ref(localStorage.getItem('lyricsOnline') !== 'off')
// 联网补封面：和在线取词分开开合，默认开
const onlineCoverOn = ref(localStorage.getItem('coverOnline') !== 'off')
// 严格匹配：歌手对不上就不给图；关掉后只要歌名相同就取，覆盖高但可能配错
const coverStrict = ref(localStorage.getItem('coverStrict') !== 'off')

function toggleCoverStrict() {
  coverStrict.value = !coverStrict.value
  localStorage.setItem('coverStrict', coverStrict.value ? 'on' : 'off')
  coverAsked.clear()
  currentCover.value = null
  coverFrom.value = ''
  // 判定标准变了，之前抓的图和"没找到"的记录都不再作数，一起清掉重来
  void clearCoverCacheApi().catch(() => 0)
  void loadOnlineCover()
}

const currentPath = computed(() => player.current?.path ?? '')

async function loadOnlineLyrics() {
  const track = player.current
  if (!track || !canScan || !onlineLyricsOn.value || lyricLines.value.length) return
  lyricsLoading.value = true
  try {
    const hit = await onlineLyrics(track.title, track.artist, track.durationMs ?? 0)
    if (currentPath.value !== track.path || lyricLines.value.length) return
    if (hit && hit.lines.length) {
      lyricLines.value = cleanLyrics(hit.lines, track.title)
      lyricsFrom.value = 'online'
      lyricsSourceArtist.value = hit.artist || ''
      lyricsNote.value = hit.suspect ? suspectNote(hit, track.durationMs ?? 0) : ''
    }
  } catch {
    // 取不到就算了，保持"未找到"
  } finally {
    lyricsLoading.value = false
  }
}

/** 时长对不上时给一句人话：这词是哪个版本的、这首多长 */
function suspectNote(hit: OnlineLyrics, localMs: number): string {
  const who = hit.artist ? `${hit.artist}版` : '另一个版本'
  const cand = hit.durMs > 0 ? fmt(hit.durMs) : ''
  const mine = localMs > 0 ? fmt(localMs) : ''
  const tail = '播到某一句时点那一行，就能把整首掰回来（同专辑同版词的会一起对齐）'
  if (cand && mine) return `这份词是${who}的（${cand}），这首是 ${mine}，可能对不上——${tail}`
  return `这份词可能来自别的版本，未必跟这首合得上——${tail}`
}

function toggleOnlineLyrics() {
  onlineLyricsOn.value = !onlineLyricsOn.value
  localStorage.setItem('lyricsOnline', onlineLyricsOn.value ? 'on' : 'off')
  if (onlineLyricsOn.value) void loadOnlineLyrics()
  else if (lyricsFrom.value === 'online') {
    lyricLines.value = []
    lyricsFrom.value = ''
    lyricsSourceArtist.value = ''
  }
}

// 封面：本地内嵌 / 同目录图都没有时，联网补一张。同一首只问一次，避免来回重试
const coverAsked = new Set<string>()

async function loadOnlineCover() {
  const track = player.current
  if (!track || !canScan || !onlineCoverOn.value || currentCover.value) return
  if (coverAsked.has(track.path)) return
  coverAsked.add(track.path)
  try {
    const hit = await onlineCover(track.title, track.artist, track.album ?? '', coverStrict.value)
    if (currentPath.value !== track.path || currentCover.value) return
    if (hit) {
      currentCover.value = hit.data
      coverFrom.value = hit.from
    }
  } catch {
    // 没有网络或没编译该模块就保持占位
  } finally {
    // 只用来挡同一首歌的并发重复请求：切走再切回来要能重新取（后端有文件缓存，很快）
    coverAsked.delete(track.path)
  }
}

function toggleOnlineCover() {
  onlineCoverOn.value = !onlineCoverOn.value
  localStorage.setItem('coverOnline', onlineCoverOn.value ? 'on' : 'off')
  if (onlineCoverOn.value) void loadOnlineCover()
  // 只有刮来的图才让位；内嵌封面和同目录图（embed / folder）不动
  else if (coverFrom.value !== '' && !isLocalCover(coverFrom.value)) {
    currentCover.value = null
    coverFrom.value = ''
  }
}

// 右栏只留一个总开关：封面和歌词本来就是一起刮的，分成两个按钮既占地方又容易只关一个
const scrapeOn = computed(() => onlineCoverOn.value || onlineLyricsOn.value)

function toggleScrapeAll() {
  const target = !scrapeOn.value
  if (onlineCoverOn.value !== target) toggleOnlineCover()
  if (onlineLyricsOn.value !== target) toggleOnlineLyrics()
}

async function clearCoverCache() {
  try {
    const n = await clearCoverCacheApi()
    coverAsked.clear()
    scanStatus.value = `已清掉 ${n} 个封面缓存文件`
    if (coverFrom.value !== '' && !isLocalCover(coverFrom.value)) {
      currentCover.value = null
      coverFrom.value = ''
      void loadOnlineCover()
    }
  } catch {
    scanStatus.value = '清缓存失败'
  }
}

// 批量刮削：先按专辑去重补封面，再逐首补歌词。全程串行，后端自带 500ms 限速
const scrapeRunning = ref(false)
const scrapeDone = ref(0)
const scrapeTotal = ref(0)
const scrapeNow = ref('')
const scrapeCovers = ref(0)
const scrapeLyrics = ref(0)
let scrapeAbort = false

interface ScrapeTarget {
  title: string
  artist: string
  album: string
}

function scrapeAlbumTargets(rows: Track[]): ScrapeTarget[] {
  const seen = new Map<string, ScrapeTarget>()
  for (const t of rows) {
    if (!t.title) continue
    const album = (t.album ?? '').trim()
    const artist = (t.artist ?? '').trim()
    const key = album
      ? `a:${album.toLowerCase()}|${artist.toLowerCase()}`
      : `t:${t.title.toLowerCase()}|${artist.toLowerCase()}`
    if (!seen.has(key)) seen.set(key, { title: t.title, artist, album })
  }
  return [...seen.values()]
}

async function scrapeLibrary() {
  if (scrapeRunning.value) {
    scrapeAbort = true
    return
  }
  if (!canScan) {
    scanStatus.value = '这个构建没有联网模块，刮削不可用'
    return
  }
  const rows = player.queue
  if (!rows.length) return
  const albums = scrapeAlbumTargets(rows)
  scrapeRunning.value = true
  scrapeAbort = false
  scrapeDone.value = 0
  scrapeTotal.value = albums.length + rows.length
  scrapeCovers.value = 0
  scrapeLyrics.value = 0

  try {
    for (const a of albums) {
      if (scrapeAbort) break
      scrapeNow.value = a.album ? `${a.album} — ${a.artist}` : `${a.title} — ${a.artist}`
      const hit = await onlineCover(a.title, a.artist, a.album, coverStrict.value)
      if (hit) scrapeCovers.value++
      scrapeDone.value++
    }
    for (const t of rows) {
      if (scrapeAbort) break
      scrapeNow.value = `${t.title} — ${t.artist}`
      const hit = await onlineLyrics(t.title, t.artist, t.durationMs ?? 0)
      if (hit && hit.lines.length) scrapeLyrics.value++
      scrapeDone.value++
    }
  } finally {
    scrapeRunning.value = false
    scrapeAbort = false
    scrapeNow.value = ''
    // 刚补到的那张可能正是正在放的这首
    if (!currentCover.value) void loadOnlineCover()
  }
}

watch(
  currentPath,
  async (path) => {
    currentCover.value = null
    coverFrom.value = ''
    lyricLines.value = []
    lyricsFrom.value = ''
    lyricsSourceArtist.value = ''
    lyricsNote.value = ''
    if (!path || !canScan) return
    try {
      const assets = await mediaAssets(path)
      if (currentPath.value !== path) return
      currentCover.value = assets.cover
      coverFrom.value = assets.coverFrom
      lyricLines.value = cleanLyrics(assets.lyrics, player.current?.title ?? '')
      lyricsFrom.value = assets.lyricsFrom
    } catch {
      // 缺封面或缺歌词不是错误，保持占位即可
    }
    if (!currentCover.value) void loadOnlineCover()
    if (!lyricLines.value.length) await loadOnlineLyrics()
  },
  { immediate: true },
)

const activeLyric = computed(() => {
  const lines = lyricLines.value
  if (!lines.length || lines[0].ms < 0) return -1
  // 翻唱、现场版的节奏跟前奏长短常跟网上那份词不一样，给一个手动位移去贴
  const pos = player.positionMs - currentOffsetMs.value
  let idx = -1
  for (let i = 0; i < lines.length; i++) {
    if (lines[i].ms <= pos) idx = i
    else break
  }
  return idx
})

watch(activeLyric, (i) => {
  if (i < 0) return
  const el = lyricBox.value?.querySelector<HTMLElement>(`[data-line="${i}"]`)
  el?.scrollIntoView({ block: 'center', behavior: 'smooth' })
})

// 换了歌或者换了一份词，先回到开头：不然接着上一首的滚动位置看，像歌词乱跑
watch(lyricLines, async () => {
  await nextTick()
  if (lyricBox.value) lyricBox.value.scrollTop = 0
})

interface NavGroup {
  key: string
  label: string
  icon: string
  items: { key: string; label: string }[]
}

const nav: NavGroup[] = [
  {
    key: 'music',
    label: '我的音乐',
    icon: 'library',
    items: [
      { key: 'all', label: '全部曲目' },
      { key: 'album', label: '专辑' },
      { key: 'artist', label: '歌手' },
      { key: 'folder', label: '本地目录' },
      { key: 'nas', label: '网络位置' },
    ],
  },
  {
    key: 'play',
    label: '播放',
    icon: 'queue',
    items: [
      { key: 'now', label: '正在播放' },
      { key: 'recent', label: '最近播放' },
      { key: 'playlist', label: '播放列表' },
    ],
  },
  {
    key: 'fav',
    label: '收藏',
    icon: 'bookmark',
    items: [{ key: 'mine', label: '我的收藏' }],
  },
  {
    key: 'tools',
    label: '工具',
    icon: 'wrench',
    items: [
      { key: 'inspect', label: '规格自检' },
      { key: 'convert', label: '格式转换' },
      { key: 'cd', label: 'CD 与抓轨' },
      { key: 'tasks', label: '任务中心' },
    ],
  },
  { key: 'settings', label: '设置', icon: 'settings', items: [] },
]

const expanded = ref<Record<string, boolean>>({ music: true, play: true, fav: true, tools: false })
const active = ref('music/all')

const TITLES: Record<string, string> = {
  'music/all': '全部曲目',
  'music/album': '专辑',
  'music/artist': '歌手',
  'music/folder': '本地目录',
  'music/nas': '网络位置',
  'play/now': '正在播放',
  'play/recent': '最近播放',
  'play/playlist': '播放列表',
  'fav/mine': '我的收藏',
  'tools/inspect': '规格自检',
  'tools/convert': '格式转换',
  'tools/cd': 'CD 与抓轨',
  'tools/tasks': '任务中心',
  settings: '设置',
}

type ViewMode =
  | 'tracks'
  | 'albums'
  | 'artists'
  | 'roots'
  | 'playlist'
  | 'collection'
  | 'now'
  | 'settings'
  | 'inspect'
  | 'convert'
  | 'cd'
  | 'tasks'
  | 'soon'

// 菜单点下去必须有反应：每个一级项/二级项都落到具体视图，没做的明确写"尚未接入"
const viewMode = computed<ViewMode>(() => {
  const [group, item] = active.value.split('/')
  if (group === 'music') {
    if (item === 'album') return 'albums'
    if (item === 'artist') return 'artists'
    if (item === 'folder' || item === 'nas') return 'roots'
    return 'tracks'
  }
  if (group === 'play') {
    if (item === 'now') return 'now'
    if (item === 'playlist') return 'playlist'
    return 'tracks'
  }
  if (group === 'fav') {
    if (item === 'mine') return 'tracks'
    // 自建收藏夹的 key 是 c + id
    if (item?.startsWith('c')) return 'collection'
    return 'soon'
  }
  if (group === 'settings') return 'settings'
  if (group === 'tools') {
    if (item === 'inspect') return 'inspect'
    if (item === 'convert') return 'convert'
    if (item === 'cd') return 'cd'
    if (item === 'tasks') return 'tasks'
    return 'soon'
  }
  return 'soon'
})

// 当前正在看的自建收藏夹（不是这个视图就是 null）
const activeCollectionId = computed(() => {
  const item = active.value.split('/')[1] ?? ''
  if (viewMode.value !== 'collection') return null
  const id = Number(item.slice(1))
  return Number.isFinite(id) ? id : null
})

const activeCollection = computed(() =>
  collections.value.find((c) => c.id === activeCollectionId.value) ?? null,
)

const viewTitle = computed(
  () => (viewMode.value === 'collection' ? activeCollection.value?.name ?? '收藏' : TITLES[active.value] ?? '未命名'),
)

// 专辑/歌手/目录点进去看里面的曲目，返回就是清空这一层
type Drill = { kind: 'album' | 'artist' | 'root'; value: string }
const drill = ref<Drill | null>(null)

function toggleGroup(key: string) {
  drill.value = null
  picked.value = null
  selectedIndex.value = null
  clearSel()
  closeMenu()
  if (!nav.find((g) => g.key === key)?.items.length) {
    active.value = key
    return
  }
  expanded.value[key] = !expanded.value[key]
}

function selectItem(group: string, item?: string) {
  drill.value = null
  picked.value = null
  selectedIndex.value = null
  clearSel()
  closeMenu()
  active.value = item ? `${group}/${item}` : group
}

const modeIcon = computed(() => `mode-${player.playMode}`)
const modeLabel: Record<PlayMode, string> = {
  order: '顺序播放',
  single: '单曲循环',
  shuffle: '随机播放',
}

function fmt(ms: number) {
  const total = Math.round(ms / 1000)
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, '0')}`
}

function loadDemo() {
  player.queue = [
    { id: 1, title: '夜的钢琴曲五', artist: '石进', album: '夜的钢琴曲', durationMs: 218000, format: 'FLAC', path: '' },
    { id: 2, title: 'River Flows in You', artist: 'Yiruma', album: 'First Love', durationMs: 189000, format: 'FLAC', path: '' },
    { id: 3, title: 'Merry Christmas Mr. Lawrence', artist: '坂本龍一', album: '1996', durationMs: 269000, format: 'APE', path: '' },
    { id: 4, title: '月光', artist: '久石让', album: 'Piano Stories', durationMs: 245000, format: 'WAV', path: '' },
    { id: 5, title: 'Kiss the Rain', artist: 'Yiruma', album: 'From the Yellow Room', durationMs: 253000, format: 'MP3', path: '' },
  ]
  player.currentIndex = 0
}

// 中文按汉语拼音、英文按字母序，中文整段排到英文前面；数字夹在中文和英文之间跟字母序走
const collator = new Intl.Collator('zh-Hans-CN', { numeric: true, sensitivity: 'base' })
const HAN = /^[\u3400-\u9fff\uf900-\ufaff]/

function hanFirst(a: string, b: string) {
  const ha = HAN.test(a.trim())
  const hb = HAN.test(b.trim())
  if (ha !== hb) return ha ? -1 : 1
  return collator.compare(a, b)
}

function cmpTrack(a: Track, b: Track) {
  return hanFirst(a.title, b.title) || hanFirst(a.artist, b.artist)
}

async function refresh() {
  const rows = await listTracks()
  const old = player.current
  const oldIndex = player.currentIndex
  const oldPlaying = player.playing
  player.queue = rows
    .map((r) => ({
      id: r.id,
      title: r.title,
      artist: r.artist,
      album: r.album,
      durationMs: r.durationMs,
      format: r.format,
      path: r.path,
      cueStartMs: r.cueStartMs ?? 0,
      favorite: r.favorite,
    }))
    .sort(cmpTrack)
  // 下标随重排全部失效：旧的播放顺序、随机顺序和后退历史都不能再套到新队列上
  player.order = []
  player.shuffleOrder = []
  player.shuffleCursor = -1
  player.history = []
  // 重排之后按下标找歌会找错，用 id 把正在放的那首对回去
  if (old) {
    const at = player.queue.findIndex((t) => t.id === old.id)
    if (at >= 0) {
      player.currentIndex = at
    } else if (oldPlaying) {
      // 正在放的那一首刚被移出曲库：先把它留在队列里放完这一遍，下次刷新自然消失
      const keep = Math.min(Math.max(oldIndex, 0), player.queue.length)
      player.queue.splice(keep, 0, old)
      player.currentIndex = keep
    } else {
      player.currentIndex = -1
    }
  } else if (player.queue.length) {
    player.currentIndex = 0
  }
}

// 最近播放：只记 id，存在本地，视图按这个顺序还原
const recentIds = ref<number[]>(JSON.parse(localStorage.getItem('recentIds') || '[]') as number[])

function remember(track: Track) {
  recentIds.value = [track.id, ...recentIds.value.filter((id) => id !== track.id)].slice(0, 120)
  localStorage.setItem('recentIds', JSON.stringify(recentIds.value))
}

// 曲库根：只用来在"本地目录/网络位置"里点进去筛曲目，不再挂到"我的音乐"菜单下面
const roots = ref<string[]>([])

async function loadRoots() {
  roots.value = await listRoots()
}

function rootName(p: string) {
  return p.split(/[\\/]/).filter(Boolean).pop() ?? p
}

function isNetRoot(p: string) {
  return p.startsWith('\\\\')
}

function inRoot(path: string, root: string) {
  const r = root.endsWith('\\') || root.endsWith('/') ? root : root + '\\'
  return path === root || path.startsWith(r)
}

interface Row {
  t: Track
  i: number
}

const baseRows = computed<Row[]>(() => {
  const all: Row[] = player.queue.map((t, i) => ({ t, i }))
  const d = drill.value
  if (active.value === 'play/playlist') {
    // 播放列表按歌单里存的顺序排，曲目本体还从曲库里取
    const byId = new Map(all.map((r) => [r.t.id, r]))
    return playlistIds.value.map((id) => byId.get(id)).filter((r): r is Row => !!r)
  }
  if (active.value === 'fav/mine') return all.filter((r) => r.t.favorite)
  if (active.value === 'play/recent') {
    const byId = new Map(all.map((r) => [r.t.id, r]))
    return recentIds.value.map((id) => byId.get(id)).filter((r): r is Row => !!r)
  }
  if (viewMode.value === 'collection') {
    const byId = new Map(all.map((r) => [r.t.id, r]))
    return collectionIds.value.map((id) => byId.get(id)).filter((r): r is Row => !!r)
  }
  if (d) {
    if (d.kind === 'album') return all.filter((r) => (r.t.album || '未知专辑') === d.value)
    if (d.kind === 'artist') return all.filter((r) => (r.t.artist || '未知歌手') === d.value)
    return all.filter((r) => inRoot(r.t.path, d.value))
  }
  return all
})

// 排序：默认按标题正序（中文按拼音在前），再点同一列切倒序。每次打开都回到标题正序
type SortKey = 'title' | 'artist' | 'album' | 'format' | 'duration'
const sortKey = ref<SortKey>('title')
const sortDir = ref<1 | -1>(1)

function sortBy(key: SortKey) {
  if (sortKey.value === key) sortDir.value = sortDir.value === 1 ? -1 : 1
  else {
    sortKey.value = key
    sortDir.value = 1
  }
}

function sortMark(key: SortKey) {
  if (sortKey.value !== key) return ''
  return sortDir.value === 1 ? '▲' : '▼'
}

function cmpRows(a: Row, b: Row) {
  if (sortKey.value === 'duration') {
    return a.t.durationMs - b.t.durationMs || hanFirst(a.t.title, b.t.title)
  }
  const av = String(a.t[sortKey.value] ?? '')
  const bv = String(b.t[sortKey.value] ?? '')
  return hanFirst(av, bv) || hanFirst(a.t.title, b.t.title)
}

const visibleTracks = computed(() => {
  const keys = query.value.trim().toLowerCase().split(/\s+/).filter(Boolean)
  const fmts = fmtFilter.value
  const rows = baseRows.value.filter(({ t }) => {
    if (fmts.length && !fmts.includes(t.format)) return false
    if (!keys.length) return true
    const hay = `${t.title} ${t.artist} ${t.album} ${t.format}`.toLowerCase()
    return keys.every((k) => hay.includes(k))
  })
  // 收藏夹默认按自己的顺序（就是拖拽出来的结果），点了列头才改成排序
  if (viewMode.value === 'collection' && sortKey.value === 'title' && sortDir.value === 1) return rows
  const sorted = [...rows].sort(cmpRows)
  return sortDir.value === 1 ? sorted : sorted.reverse()
})

// 列宽：标题列吃掉剩余宽度，其余四列可拖；宽度存本地
const COL_MIN: Record<SortKey, number> = { title: 120, artist: 70, album: 80, format: 54, duration: 52 }
const savedCols = (() => {
  try {
    return JSON.parse(localStorage.getItem('trackCols') || '{}') as Partial<Record<SortKey, number>>
  } catch {
    return {}
  }
})()
const colW = ref<Record<SortKey, number>>({
  title: savedCols.title ?? 0, // 0 = 跟随剩余空间
  artist: savedCols.artist ?? 180,
  album: savedCols.album ?? 210,
  format: savedCols.format ?? 74,
  duration: savedCols.duration ?? 62,
})

const colStyle = computed(() => ({
  '--c-title': colW.value.title > 0 ? `${colW.value.title}px` : 'minmax(140px, 2fr)',
  '--c-artist': `${colW.value.artist}px`,
  '--c-album': `${colW.value.album}px`,
  '--c-format': `${colW.value.format}px`,
  '--c-duration': `${colW.value.duration}px`,
}))

function startColResize(e: PointerEvent, key: SortKey) {
  e.stopPropagation()
  e.preventDefault()
  const el = e.currentTarget as HTMLElement
  const startX = e.clientX
  const base = colW.value[key] > 0 ? colW.value[key] : el.parentElement?.getBoundingClientRect().width ?? COL_MIN[key]
  document.body.style.cursor = 'col-resize'
  document.body.style.userSelect = 'none'
  const move = (ev: PointerEvent) => {
    const w = Math.round(Math.max(COL_MIN[key], Math.min(420, base + ev.clientX - startX)))
    colW.value = { ...colW.value, [key]: w }
  }
  const up = () => {
    window.removeEventListener('pointermove', move)
    window.removeEventListener('pointerup', up)
    window.removeEventListener('pointercancel', up)
    document.body.style.cursor = ''
    document.body.style.userSelect = ''
    localStorage.setItem('trackCols', JSON.stringify(colW.value))
  }
  window.addEventListener('pointermove', move)
  window.addEventListener('pointerup', up)
  window.addEventListener('pointercancel', up)
}

// 选中行：点一下只是挑中，双击或按底部播放键才真的起播
// 多选走 Ctrl/Cmd 点、Shift 连选；Delete 只对当前这几首生效
const selectedIndex = ref<number | null>(null)
const sel = ref<number[]>([])
const anchor = ref<number | null>(null)

function clearSel() {
  sel.value = []
  anchor.value = null
}

function selectRow(index: number, e?: MouseEvent) {
  const list = visibleTracks.value.map((r) => r.i)
  if (e && e.shiftKey && anchor.value != null) {
    const a = list.indexOf(anchor.value)
    const b = list.indexOf(index)
    if (a >= 0 && b >= 0) {
      const [from, to] = a <= b ? [a, b] : [b, a]
      sel.value = list.slice(from, to + 1)
      selectedIndex.value = index
      return
    }
  }
  if (e && (e.ctrlKey || e.metaKey)) {
    sel.value = sel.value.includes(index)
      ? sel.value.filter((i) => i !== index)
      : [...sel.value, index]
    anchor.value = index
    selectedIndex.value = index
    prefetchAt(index)
    return
  }
  sel.value = [index]
  anchor.value = index
  selectedIndex.value = index
  prefetchAt(index)
}

// 歌单：有序的曲目 id，顺序就是「播放列表」的显示顺序；曲库删行时后端会一并清掉引用
const playlistIds = ref<number[]>([])
const isPlaylistView = computed(() => viewMode.value === 'playlist')

async function loadPlaylist() {
  if (!canScan) return
  try {
    playlistIds.value = await fetchPlaylist()
  } catch {
    // 读不到就当空列表，不影响播放
  }
}

// 提示条：普通提示几秒自己消失；能撤销的动作上面挂一个「撤销」，别让人去猜怎么还原
const notice = ref<{ text: string; undo: boolean } | null>(null)
let noticeTimer: ReturnType<typeof setTimeout> | undefined

function showNotice(text: string, undo = false, ms = 5000) {
  notice.value = { text, undo }
  if (noticeTimer) clearTimeout(noticeTimer)
  noticeTimer = setTimeout(() => {
    notice.value = null
  }, ms)
}

function indicesToIds(indices: number[]): number[] {
  const ids: number[] = []
  for (const i of indices) {
    const id = player.queue[i]?.id
    if (typeof id === 'number') ids.push(id)
  }
  return ids
}

async function addToPlaylist(indices: number[]) {
  const ids = indicesToIds(indices)
  if (!ids.length) return
  try {
    const n = await addToPlaylistApi(ids)
    await loadPlaylist()
    showNotice(n ? `已加入播放列表 ${n} 首` : '这些歌已经在播放列表里了', false, 2200)
  } catch (e) {
    showNotice(`加入播放列表失败：${e}`)
  }
}

async function removeFromPlaylist(indices: number[]) {
  const ids = indicesToIds(indices)
  if (!ids.length) return
  try {
    const n = await removeFromPlaylistApi(ids)
    clearSel()
    await loadPlaylist()
    if (n) showNotice(`已移出播放列表 ${n} 首（曲库不变）`, true)
  } catch (e) {
    showNotice(`移出失败：${e}`)
  }
}

async function clearPlaylist() {
  if (!playlistIds.value.length) return
  try {
    const n = await clearPlaylistApi()
    clearSel()
    await loadPlaylist()
    showNotice(`已清空列表 ${n} 首（曲库不变）`, true)
  } catch (e) {
    showNotice(`清空失败：${e}`)
  }
}

// 自建收藏夹：名字自己起，左栏一个组里列出来，点进去就是那堆曲子
const collections = ref<Collection[]>([])
const collectionIds = ref<number[]>([])
const isCollectionView = computed(() => viewMode.value === 'collection')

async function loadCollections() {
  if (!canScan) return
  try {
    collections.value = await fetchCollections()
  } catch {
    // 读不到就留空，不影响播放
  }
}

async function loadCollection() {
  const id = activeCollectionId.value
  if (id == null) {
    collectionIds.value = []
    return
  }
  try {
    collectionIds.value = await fetchCollectionIds(id)
  } catch {
    collectionIds.value = []
  }
}

watch(activeCollectionId, () => {
  loadCollection()
})

const collectBox = ref<{ ids: number[]; title: string } | null>(null)
const collectName = ref('')

function openCollectBox(ids: number[] = []) {
  collectName.value = ''
  collectBox.value = { ids, title: ids.length ? `加入收藏（已选 ${ids.length} 首）` : '新建收藏' }
}

async function confirmCollect() {
  const name = collectName.value.trim()
  if (!name) {
    showNotice('先给收藏起个名字', false, 2000)
    return
  }
  const ids = collectBox.value?.ids ?? []
  try {
    const id = await collectionCreateApi(name)
    const added = ids.length ? await collectionAddApi(id, ids) : 0
    collectBox.value = null
    clearSel()
    await loadCollections()
    if (id === activeCollectionId.value) await loadCollection()
    showNotice(ids.length ? `已加入「${name}」${added} 首` : `已建好收藏「${name}」`, false, 2600)
  } catch (e) {
    showNotice(`建收藏失败：${e}`)
  }
}

async function addSelectionToCollection() {
  const ids = indicesToIds(sel.value)
  if (!ids.length) return
  openCollectBox(ids)
}

async function removeFromCollection(ids: number[]) {
  const cid = activeCollectionId.value
  if (cid == null || !ids.length) return
  try {
    const n = await collectionRemoveApi(cid, ids)
    clearSel()
    await loadCollection()
    await loadCollections()
    if (n) showNotice(`已移出收藏 ${n} 首`, false, 2200)
  } catch (e) {
    showNotice(`移出失败：${e}`)
  }
}

function askDeleteCollection() {
  const c = activeCollection.value
  if (!c) return
  confirmBox.value = {
    title: '删除收藏',
    body: `将删除收藏「${c.name}」（里面的 ${c.count} 首只是从这里移出，曲库和文件都不动）。`,
    ok: '删除',
    run: async () => {
      try {
        await collectionDeleteApi(c.id)
        active.value = 'fav/mine'
        await loadCollections()
        showNotice('已删除收藏', true)
      } catch (e) {
        showNotice(`删除失败：${e}`)
      }
    },
  }
}

// ---------- 工具：格式转换 / CD 抓轨 / 任务中心 ----------

// 输出格式只放没有专利池的：AAC、WMA 一律不出现在这里
const CONVERT_TARGETS = [
  { id: 'flac', label: 'FLAC 无损' },
  { id: 'alac', label: 'ALAC 无损' },
  { id: 'wav', label: 'WAV 24bit' },
  { id: 'aiff', label: 'AIFF 24bit' },
  { id: 'mp3', label: 'MP3 VBR V2' },
  { id: 'ogg', label: 'OGG Vorbis' },
]

const convertFiles = ref<string[]>([])
const convertTarget = ref('flac')
const convertOut = ref(localStorage.getItem('convertOut') || '')

const cdDrives = ref<CdDrive[]>([])
const cdCanRead = ref(false)
const cdScanning = ref(false)
const cdLetter = ref('')
const cdPicked = ref<number[]>([])
const cdTarget = ref('flac')
const cdOut = ref(localStorage.getItem('cdOut') || '')

const jobs = ref<ToolJob[]>([])
let jobsTimer: number | null = null

function basename(p: string) {
  return p.split(/[\\/]/).pop() || p
}

async function pickConvertFiles() {
  if (!canScan) {
    showNotice('这个功能要在桌面程序里用', false, 2200)
    return
  }
  try {
    const files = await pickConvertSources()
    if (files.length) convertFiles.value = [...new Set([...convertFiles.value, ...files])]
  } catch (e) {
    showNotice(`挑文件失败：${e}`)
  }
}

function dropConvertFile(i: number) {
  convertFiles.value = convertFiles.value.filter((_, n) => n !== i)
}

async function chooseConvertOut() {
  try {
    const d = await pickDirectory()
    if (d) {
      convertOut.value = d
      localStorage.setItem('convertOut', d)
    }
  } catch (e) {
    showNotice(`选目录失败：${e}`)
  }
}

async function startConvert() {
  if (!convertFiles.value.length || !convertOut.value) return
  try {
    const n = await toolsConvert(convertFiles.value, convertTarget.value, convertOut.value)
    convertFiles.value = []
    await loadJobs()
    showNotice(`已排入 ${n} 条转换任务`, true, 2400)
    active.value = 'tools/tasks'
  } catch (e) {
    showNotice(`加入队列失败：${e}`)
  }
}

async function loadJobs() {
  if (!canScan) return
  try {
    jobs.value = await toolsJobs()
  } catch {
    // 读不到就先空着，下一拍再试
  }
}

function startJobsPoll() {
  stopJobsPoll()
  jobsTimer = window.setInterval(loadJobs, 700)
}

function stopJobsPoll() {
  if (jobsTimer != null) {
    window.clearInterval(jobsTimer)
    jobsTimer = null
  }
}

async function cancelJob(id: number) {
  try {
    await toolsCancel(id)
    await loadJobs()
  } catch (e) {
    showNotice(`取消失败：${e}`)
  }
}

async function clearFinishedJobs() {
  try {
    await toolsClearFinished()
    await loadJobs()
  } catch (e) {
    showNotice(`清理失败：${e}`)
  }
}

function jobStateText(j: ToolJob) {
  if (j.state === 'queued') return '排队中'
  if (j.state === 'running') return `${Math.round(Math.max(0, j.progress) * 100)}%`
  if (j.state === 'done') return '完成'
  if (j.state === 'failed') return '失败'
  return '已取消'
}

// ---------- 工具：规格自检 ----------
// 看一个文件到底是多大码、高频有没有东西：容器规格 + 频段实测 + 频谱图一起给

const inspectPath = ref('')
const inspectReport = ref<InspectReport | null>(null)
const inspectBusy = ref(false)
const inspectError = ref('')
// 频谱图两种尺子：统一画到 99kHz 好跨文件比，贴上限看得清细节；默认统一尺子
const inspectFixed = ref(true)

function fmtSize(bytes: number) {
  if (bytes >= 1 << 30) return `${(bytes / (1 << 30)).toFixed(2)} GB`
  if (bytes >= 1 << 20) return `${(bytes / (1 << 20)).toFixed(1)} MB`
  return `${Math.round(bytes / 1024)} KB`
}

function fmtDuration(ms: number) {
  const total = Math.round(ms / 1000)
  const m = Math.floor(total / 60)
  const s = String(total % 60).padStart(2, '0')
  return `${m}:${s}`
}

async function pickInspectFile() {
  if (!canScan) {
    showNotice('这个功能要在桌面程序里用', false, 2200)
    return
  }
  try {
    const f = await pickInspectSource()
    if (!f) return
    inspectPath.value = f
    await runInspect()
  } catch (e) {
    showNotice(`挑文件失败：${e}`)
  }
}

async function runInspect() {
  if (!inspectPath.value || inspectBusy.value) return
  inspectBusy.value = true
  inspectError.value = ''
  inspectReport.value = null
  try {
    inspectReport.value = await inspectAudio(inspectPath.value, inspectFixed.value)
  } catch (e) {
    inspectError.value = String(e)
  } finally {
    inspectBusy.value = false
  }
}

/** 换尺子：量好的数据还在缓存里，这一步只会重画图 */
async function setInspectScale(fixed: boolean) {
  if (inspectFixed.value === fixed) return
  inspectFixed.value = fixed
  if (inspectPath.value) await runInspect()
}

// 曲库分堆：扫一遍目录，把容器装得下 48k 以上的文件分成真有料 / CD 升采样两堆

const sweepRows = ref<SweepRow[]>([])
const sweepBusy = ref(false)
const sweepStage = ref('')
const sweepName = ref('')
const sweepSeen = ref(0)
const sweepTotal = ref(0)
const realRows = computed(() => sweepRows.value.filter((r) => r.class === 'real'))
const upRows = computed(() => sweepRows.value.filter((r) => r.class !== 'real'))
let sweepUnlisten: (() => void) | null = null

async function ensureSweepHook() {
  if (sweepUnlisten) return
  sweepUnlisten = await onSweepProgress((p) => {
    sweepSeen.value = p.done
    sweepTotal.value = p.total
    sweepStage.value = p.stage
    sweepName.value = p.name
  })
}

async function startSweep(dir?: string) {
  if (sweepBusy.value) return
  if (!canScan) {
    showNotice('这个功能要在桌面程序里用', false, 2200)
    return
  }
  const root = dir ?? roots.value[0]
  if (!root) {
    showNotice('曲库里还没有根目录，先加一个音乐文件夹', false, 2600)
    return
  }
  sweepBusy.value = true
  sweepRows.value = []
  sweepSeen.value = 0
  sweepTotal.value = 0
  try {
    await ensureSweepHook()
    sweepRows.value = await sweepInspect(root)
    showNotice(
      `扫完：${realRows.value.length} 首真有料，${upRows.value.length} 首 CD 升采样`,
      true,
      3600,
    )
  } catch (e) {
    showNotice(`扫描失败：${e}`, false, 3600)
  } finally {
    sweepBusy.value = false
    sweepStage.value = ''
    sweepName.value = ''
  }
}

async function pickSweepDir() {
  if (sweepBusy.value) return
  const d = await pickDirectory()
  if (d) await startSweep(d)
}

async function exportSweep() {
  if (!sweepRows.value.length) return
  try {
    const dest = await saveInspectSweep()
    if (dest) showNotice(`分堆结果已存到 ${basename(dest)}`, true, 3200)
  } catch (e) {
    showNotice(`保存失败：${e}`, false, 3200)
  }
}

/** 表里任何一行都能点进来，跑一次全曲测量复核 */
async function openSweepRow(row: SweepRow) {
  inspectPath.value = row.path
  await runInspect()
}

/** 右键进来：先切到自检页再分析，省得人还要自己去点菜单 */
async function inspectSelected(indices: number[]) {
  const p = player.queue[indices[0]]?.path
  if (!p) return
  active.value = 'tools/inspect'
  inspectPath.value = p
  await runInspect()
}

async function clearInspectCache() {
  try {
    const n = await inspectClearCache()
    showNotice(`已清掉 ${n} 份自检缓存`, true, 2400)
  } catch (e) {
    showNotice(`清理失败：${e}`)
  }
}

const inspectSaving = ref(false)

async function saveSpectrum() {
  if (!inspectPath.value || inspectSaving.value) return
  inspectSaving.value = true
  try {
    const dest = await saveInspectSpectrum(
      inspectPath.value,
      inspectReport.value?.name ?? basename(inspectPath.value),
      inspectFixed.value,
    )
    if (dest) showNotice(`频谱图已存到 ${basename(dest)}`, true, 3200)
  } catch (e) {
    showNotice(`保存失败：${e}`)
  } finally {
    inspectSaving.value = false
  }
}

async function saveData() {
  if (!inspectPath.value || inspectSaving.value) return
  inspectSaving.value = true
  try {
    const dest = await saveInspectReport(inspectPath.value, inspectReport.value?.name ?? basename(inspectPath.value))
    if (dest) showNotice(`测量记录已存到 ${basename(dest)}`, true, 3200)
  } catch (e) {
    showNotice(`保存失败：${e}`)
  } finally {
    inspectSaving.value = false
  }
}

async function scanCd() {
  if (!canScan) {
    showNotice('这个功能要在桌面程序里用', false, 2200)
    return
  }
  cdScanning.value = true
  try {
    const [drives, canRead] = await toolsCdScan()
    cdDrives.value = drives
    cdCanRead.value = canRead
    if (drives.length && !drives.some((d) => d.letter === cdLetter.value)) {
      cdLetter.value = drives[0].letter
      cdPicked.value = []
    }
    if (!drives.length) showNotice('没找到音频 CD：确认光盘已放进光驱', false, 2400)
  } catch (e) {
    showNotice(`扫描光驱失败：${e}`)
  } finally {
    cdScanning.value = false
  }
}

function toggleCdTrack(letter: string, i: number) {
  if (cdLetter.value !== letter) {
    cdLetter.value = letter
    cdPicked.value = []
  }
  cdPicked.value = cdPicked.value.includes(i)
    ? cdPicked.value.filter((x) => x !== i)
    : [...cdPicked.value, i].sort((a, b) => a - b)
}

function pickAllCd(d: CdDrive) {
  cdLetter.value = d.letter
  cdPicked.value = d.tracks.map((_, i) => i)
}

async function chooseCdOut() {
  try {
    const d = await pickDirectory()
    if (d) {
      cdOut.value = d
      localStorage.setItem('cdOut', d)
    }
  } catch (e) {
    showNotice(`选目录失败：${e}`)
  }
}

async function startRip() {
  if (!cdLetter.value || !cdPicked.value.length || !cdOut.value) return
  try {
    const n = await toolsCdRip(cdLetter.value, cdPicked.value, cdTarget.value, cdOut.value)
    await loadJobs()
    showNotice(`已排入 ${n} 条抓轨任务`, true, 2400)
    active.value = 'tools/tasks'
  } catch (e) {
    showNotice(`加入队列失败：${e}`)
  }
}

// 只在工具视图里轮询任务，别在听歌时也一直打后端
watch(viewMode, (m) => {
  if (m === 'tasks' || m === 'convert' || m === 'cd') {
    loadJobs()
    startJobsPoll()
  } else {
    stopJobsPoll()
  }
})

// 收藏夹里拖拽排序：拖完把整条顺序发给后端
const dragTrackId = ref<number | null>(null)

function onRowDragStart(e: DragEvent, t: Track) {
  if (!isCollectionView.value) return
  dragTrackId.value = t.id
  if (e.dataTransfer) {
    e.dataTransfer.effectAllowed = 'move'
    e.dataTransfer.setData('text/plain', String(t.id))
  }
}

function onRowDragOver(e: DragEvent) {
  if (!isCollectionView.value || dragTrackId.value == null) return
  e.preventDefault()
  if (e.dataTransfer) e.dataTransfer.dropEffect = 'move'
}

async function onRowDrop(e: DragEvent, t: Track) {
  if (!isCollectionView.value || dragTrackId.value == null) return
  e.preventDefault()
  const from = dragTrackId.value
  dragTrackId.value = null
  if (from === t.id) return
  const ids = [...collectionIds.value]
  const fi = ids.indexOf(from)
  if (fi < 0) return
  ids.splice(fi, 1)
  const ti = ids.indexOf(t.id)
  ids.splice(ti < 0 ? ids.length : ti, 0, from)
  collectionIds.value = ids
  const cid = activeCollectionId.value
  if (cid == null) return
  try {
    await collectionReorderApi(cid, ids)
  } catch (e) {
    showNotice(`顺序没存住：${e}`)
    await loadCollection()
  }
}

function onRowDragEnd() {
  dragTrackId.value = null
}

// 屏里所有「清除 / 移除」都只动曲库索引：这个播放器不碰磁盘上的曲目文件，
// 所以文案里不再提"文件保留"这种废话，只讲索引怎么回来
const confirmBox = ref<{
  title: string
  body: string
  ok: string
  run: () => Promise<void>
} | null>(null)

function askRemoveFromLibrary(indices: number[]) {
  const ids = indicesToIds(indices)
  if (!ids.length) return
  confirmBox.value = {
    title: '从曲库移除',
    body: `将把这 ${ids.length} 首从曲库里移除（只删索引，以后重新添加它所在的目录就能回来）。`,
    ok: '移除',
    run: async () => {
      try {
        const n = await removeTracksApi(ids)
        clearSel()
        await refresh()
        await loadPlaylist()
        await loadCollections()
        await loadCollection()
        showNotice(`已从曲库移除 ${n} 首`, true)
      } catch (e) {
        showNotice(`移除失败：${e}`)
      }
    },
  }
}

type GroupKind = 'album' | 'artist' | 'root'
const GROUP_NOUN: Record<GroupKind, string> = { album: '专辑', artist: '歌手', root: '目录' }

function scopeCount(kind: GroupKind, value: string) {
  if (kind === 'album') return albumGroups.value.find((g) => g.name === value)?.count ?? 0
  if (kind === 'artist') return artistGroups.value.find((g) => g.name === value)?.count ?? 0
  return player.queue.filter((t) => inRoot(t.path, value)).length
}

async function clearScope(scope: 'album' | 'artist' | 'root' | 'all', values: string[], done: string) {
  try {
    const n = await removeScopeApi(scope, values)
    clearSel()
    if (scope === 'all' || scope === 'root') drill.value = null
    if (scope === 'album' && drill.value?.kind === 'album') drill.value = null
    if (scope === 'artist' && drill.value?.kind === 'artist') drill.value = null
    picked.value = null
    await refresh()
    await loadRoots()
    await loadPlaylist()
    await loadCollections()
    await loadCollection()
    if (n) showNotice(`${done}：已清除 ${n} 首`, true)
    else showNotice('这里本来就没有曲目', false, 1800)
  } catch (e) {
    showNotice(`清除失败：${e}`)
  }
}

// 清除一整个分组（右键或用选中状态点按钮）
function askClearGroup(kind: GroupKind, value: string) {
  const n = scopeCount(kind, value)
  const noun = GROUP_NOUN[kind]
  const name = kind === 'root' ? rootName(value) : value
  confirmBox.value = {
    title: `清除${noun}`,
    body: `将把「${name}」的 ${n} 首从曲库里清除（只删索引）。`,
    ok: '清除',
    run: () => clearScope(kind, [value], `已清除${noun}`),
  }
}

// 清除一条列表里的全部：专辑/歌手是整个曲库，目录只清当前这一侧的目录
function askClearAll(kind: 'albums' | 'artists' | 'roots') {
  if (kind === 'roots') {
    const list = rootGroups.value.map((g) => g.path)
    const n = rootGroups.value.reduce((s, g) => s + g.count, 0)
    const side = active.value === 'music/nas' ? '网络位置' : '本地目录'
    confirmBox.value = {
      title: `清除全部目录`,
      body: `将把${side}下这 ${list.length} 个目录、共 ${n} 首从曲库里清除，并把这些目录从列表里摘掉（只删索引，之后重新添加目录即可重建）。`,
      ok: '清除',
      run: () => clearScope('root', list, '已清除目录'),
    }
    return
  }
  const noun = kind === 'albums' ? '专辑' : '歌手'
  confirmBox.value = {
    title: `清除全部${noun}`,
    body: `将把整个曲库索引里的 ${player.queue.length} 首全部清除，曲库根也一起从列表里摘掉（只删索引，之后重新添加目录即可重建）。`,
    ok: '清除',
    run: () => clearScope('all', [], '已清除曲库'),
  }
}

async function doUndo() {
  try {
    const kind = await undoLastApi()
    notice.value = null
    if (kind === 'none') return
    await loadPlaylist()
    if (kind === 'tracks') {
      await refresh()
      await loadRoots()
    }
    if (kind === 'collection') {
      await loadCollections()
      await loadCollection()
      active.value = 'fav/mine'
    }
    showNotice('已撤销', false, 1600)
  } catch (e) {
    showNotice(`撤销失败：${e}`)
  }
}

async function removeSelected() {
  if (!sel.value.length) return
  if (isPlaylistView.value) await removeFromPlaylist(sel.value)
  // 在收藏夹里按 Delete 是把它从这个收藏里移出，不是从曲库移除
  else if (isCollectionView.value) await removeFromCollection(indicesToIds(sel.value))
  else askRemoveFromLibrary(sel.value)
}

// 右键菜单：只放当前这里真能做的事。一条都没有就不弹，别弹个空壳让人点
type MenuCtx =
  | { kind: 'tracks'; x: number; y: number; indices: number[] }
  | { kind: GroupKind; x: number; y: number; value: string }

const ctxMenu = ref<MenuCtx | null>(null)

const ctxItems = computed<{ text: string; run: () => void }[]>(() => {
  const m = ctxMenu.value
  if (!m) return []
  if (m.kind === 'tracks') {
    const items: { text: string; run: () => void }[] = []
    if (isPlaylistView.value) {
      items.push({ text: '移出播放列表', run: () => removeFromPlaylist(m.indices) })
      items.push({ text: '加入收藏', run: () => openCollectBox(indicesToIds(m.indices)) })
    } else if (isCollectionView.value) {
      items.push({ text: '移出收藏', run: () => removeFromCollection(indicesToIds(m.indices)) })
      items.push({ text: '加入播放列表', run: () => addToPlaylist(m.indices) })
    } else {
      items.push({ text: '加入播放列表', run: () => addToPlaylist(m.indices) })
      items.push({ text: '加入收藏', run: () => openCollectBox(indicesToIds(m.indices)) })
    }
    items.push({ text: '规格自检', run: () => void inspectSelected(m.indices) })
    items.push({ text: '从曲库移除', run: () => askRemoveFromLibrary(m.indices) })
    return items
  }
  return [{ text: `清除${m.kind === 'root' ? '这个目录' : `这张${GROUP_NOUN[m.kind]}`}`, run: () => askClearGroup(m.kind, m.value) }]
})

function openTrackMenu(e: MouseEvent, index: number) {
  if (!sel.value.includes(index)) {
    sel.value = [index]
    anchor.value = index
    selectedIndex.value = index
  }
  ctxMenu.value = { kind: 'tracks', x: e.clientX, y: e.clientY, indices: [...sel.value] }
}

function openGroupMenu(e: MouseEvent, kind: GroupKind, value: string) {
  pickGroup(kind, value)
  ctxMenu.value = { kind, x: e.clientX, y: e.clientY, value }
}

function closeMenu() {
  ctxMenu.value = null
}

// 分组行（专辑/歌手/目录）：单击挑中，双击进去
const picked = ref<{ kind: GroupKind; value: string } | null>(null)

function pickGroup(kind: GroupKind, value: string) {
  picked.value = { kind, value }
}

// 设置 → 主题：浅色、深色各 5 款，编号与 tokens.css 的 data-palette 一一对应
interface Skin {
  id: number
  name: string
  sw: [string, string, string]
}
const themeGroups: { mode: 'light' | 'dark'; list: Skin[] }[] = [
  {
    mode: 'light',
    list: [
      { id: 1, name: '纸墨', sw: ['#f4f1ea', '#fbfaf7', '#20201d'] },
      { id: 2, name: '青瓷', sw: ['#eef2ee', '#f8fbf8', '#2f4d40'] },
      { id: 3, name: '晨雾', sw: ['#eef1f6', '#f9fbfd', '#2c4568'] },
      { id: 4, name: '暖砂', sw: ['#f6efe4', '#fdf9f2', '#6d4a2a'] },
      { id: 5, name: '苔原', sw: ['#f0f2e9', '#fafbf4', '#3f5230'] },
    ],
  },
  {
    mode: 'dark',
    list: [
      { id: 1, name: '墨夜', sw: ['#141412', '#1c1c1a', '#e9e5da'] },
      { id: 2, name: '深蓝', sw: ['#0e131b', '#161c26', '#cfe0f5'] },
      { id: 3, name: '茶褐', sw: ['#16120e', '#201a15', '#f0dcc4'] },
      { id: 4, name: '松林', sw: ['#0f1512', '#151d18', '#cfe6d6'] },
      { id: 5, name: '紫黛', sw: ['#131017', '#1d1824', '#e6d8f2'] },
    ],
  },
]

// 设置 → 主题里的「背景」三档：只动面板实心程度和壁纸亮度，两套明暗都能用
const bgTones: { id: 'light' | 'mid' | 'dark'; name: string; hint: string; sw: string[] }[] = [
  { id: 'light', name: '浅', hint: '面板透一点，壁纸更跳', sw: ['#ffffff', '#f4f4f4', '#e8e8e8'] },
  { id: 'mid', name: '中', hint: '默认，面板与壁纸各让一半', sw: ['#dcdcdc', '#c8c8c8', '#b2b2b2'] },
  { id: 'dark', name: '深', hint: '面板更实，壁纸压暗', sw: ['#6e6e6e', '#4c4c4c', '#2f2f2f'] },
]

// 设置 → 壁纸：按"更适合浅色/更适合深色"分两排，选哪张都行，模式不限制
const wallGroups = computed(() => [
  { mode: 'light' as const, list: WALLPAPERS.filter((w) => w.mode === 'light') },
  { mode: 'dark' as const, list: WALLPAPERS.filter((w) => w.mode === 'dark') },
])

// 设置 → 均衡器：预设来自后端，选中的存 localStorage 也存进库，两边一致
const eqList = ref<EqPreset[]>([])
const eqId = ref('flat')
const activeEq = computed(() => eqList.value.find((p) => p.id === eqId.value) ?? null)

// 自定义档：十根竖推子，单位 dB，范围同后端 ±6
const EQ_HZ_TEXT = ['31', '62', '125', '250', '500', '1k', '2k', '4k', '8k', '16k']
const EQ_GAIN_MAX = 6
const customGains = ref<number[]>(new Array(10).fill(0))
let eqSendTimer = 0

const customTouched = computed(() => customGains.value.some((g) => Math.abs(g) > 0.05))

// 浏览器里没有后端（npm run dev 调样式时），给一份同名静态预设，省得设置页空着
const DEMO_EQ: EqPreset[] = [
  { id: 'flat', name: '关闭', note: '关掉均衡器，声音原样出来，一个频段都不动', gains: [] },
  { id: 'pop', name: '流行', note: '低频稍抬、中高频提亮，人声靠前', gains: [] },
  { id: 'rock', name: '摇滚', note: '鼓和贝斯有劲，吉他不糊', gains: [] },
  { id: 'classical', name: '古典', note: '整体平，只把厅堂感和弦乐亮度托起来', gains: [] },
  { id: 'vocal', name: '人声', note: '压低两头，中频站出来，听歌听词用', gains: [] },
  { id: 'bass', name: '低音', note: '只加下盘，适合小音箱和耳机', gains: [] },
]

async function loadEq() {
  if (!canScan) {
    eqList.value = DEMO_EQ
    return
  }
  try {
    eqList.value = await fetchEqPresets()
  } catch {
    // 拿不到预设就只留空列表，不影响播放
  }
}

async function chooseEq(id: string) {
  if (id === 'custom') {
    // 选自定义就先把手上这套推子交上去，声音立刻变成自己拖的那个样
    eqId.value = 'custom'
    await pushCustomGains()
    return
  }
  eqId.value = id
  try {
    await setEqPreset(id)
  } catch (e) {
    showNotice(`切换均衡器失败：${e}`)
  }
}

/// 推子一动就下发，但拖动时别每像素打一次后端，收尾再发
function applyFader(i: number, v: number) {
  const next = customGains.value.slice()
  next[i] = Number.isFinite(v) ? Math.max(-EQ_GAIN_MAX, Math.min(EQ_GAIN_MAX, Math.round(v * 2) / 2)) : 0
  customGains.value = next
  eqId.value = 'custom'
  if (eqSendTimer) clearTimeout(eqSendTimer)
  eqSendTimer = window.setTimeout(() => void pushCustomGains(), 120)
}

// 推子是自己画的：竖向 range 入力在各家 WebView 里刻度方向不一致，干脆按指针算
let faderDrag = -1

function faderValueAt(el: HTMLElement, clientY: number): number {
  const r = el.getBoundingClientRect()
  if (r.height <= 0) return 0
  const t = Math.max(0, Math.min(1, (clientY - r.top) / r.height))
  return EQ_GAIN_MAX - t * EQ_GAIN_MAX * 2
}

function startFader(i: number, e: PointerEvent) {
  const rail = e.currentTarget as HTMLElement
  faderDrag = i
  rail.setPointerCapture?.(e.pointerId)
  applyFader(i, faderValueAt(rail, e.clientY))
}

function moveFader(e: PointerEvent) {
  if (faderDrag < 0) return
  applyFader(faderDrag, faderValueAt(e.currentTarget as HTMLElement, e.clientY))
}

function endFader(e: PointerEvent) {
  if (faderDrag < 0) return
  ;(e.currentTarget as HTMLElement).releasePointerCapture?.(e.pointerId)
  faderDrag = -1
  void pushCustomGains()
}

function onFaderWheel(i: number, e: WheelEvent) {
  applyFader(i, customGains.value[i] - Math.sign(e.deltaY) * 0.5)
  if (eqSendTimer) clearTimeout(eqSendTimer)
  eqSendTimer = window.setTimeout(() => void pushCustomGains(), 220)
}

function onFaderKey(i: number, e: KeyboardEvent) {
  if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown' && e.key !== 'PageUp' && e.key !== 'PageDown') return
  e.preventDefault()
  const step = e.key === 'ArrowUp' ? 0.5 : e.key === 'ArrowDown' ? -0.5 : e.key === 'PageUp' ? 1 : -1
  applyFader(i, customGains.value[i] + step)
}

async function pushCustomGains() {
  try {
    await setEqGains(customGains.value)
  } catch (e) {
    showNotice(`自定义均衡器没发出去：${e}`)
  }
}

function resetCustomGains() {
  customGains.value = new Array(10).fill(0)
  void pushCustomGains()
}

// 设置 → 缓存：网络曲目副本的占用、上限、位置。播放器自己管，但不许无限长
const cache = ref<CacheInfo>({ dir: '', usedBytes: 0, limitBytes: 0, files: 0, parts: 0 })
const cacheLimitMb = ref(10240)
const cacheBusy = ref(false)
// 整轨母带一首六七百 MB，三档给到 5/10/15GB，默认 10GB 能放下十来首
const LIMIT_CHOICES = [5120, 10240, 15360]
// 库里可能还存着老版本的下拉值：不在三档里也照样显示出来，别让下拉框空着
const limitChoices = computed(() => {
  const list = [...LIMIT_CHOICES]
  const cur = cacheLimitMb.value
  if (cur && !list.includes(cur)) list.push(cur)
  return list.sort((a, b) => a - b)
})

function fmtBytes(n: number) {
  if (n >= 1024 * 1024 * 1024) return `${(n / 1024 ** 3).toFixed(2)} GB`
  return `${(n / 1024 ** 2).toFixed(1)} MB`
}

async function loadCache() {
  if (!canScan) return
  try {
    const info = await fetchCacheInfo()
    cache.value = info
    cacheLimitMb.value = Math.round(info.limitBytes / 1024 / 1024)
  } catch {
    // 读不到就留着上一次的数，不影响播放
  }
}

async function applyCacheLimit() {
  cacheBusy.value = true
  try {
    cache.value = await setCacheLimitApi(cacheLimitMb.value)
    showNotice(`缓存上限已改为 ${cacheLimitMb.value / 1024} GB`, false, 2200)
  } catch (e) {
    showNotice(`改上限失败：${e}`)
    await loadCache()
  } finally {
    cacheBusy.value = false
  }
}

async function clearCache() {
  cacheBusy.value = true
  try {
    const freed = await clearCacheApi()
    await loadCache()
    showNotice(freed ? `已清空缓存，释放 ${fmtBytes(freed)}` : '缓存本来就是空的', false, 2600)
  } catch (e) {
    showNotice(`清空缓存失败：${e}`)
  } finally {
    cacheBusy.value = false
  }
}

async function changeCacheDir() {
  const dir = await pickCacheDir()
  if (!dir) return
  cacheBusy.value = true
  try {
    cache.value = await setCacheDirApi(dir)
    showNotice('缓存已搬到新位置，旧目录清空后自动删掉', false, 3000)
  } catch (e) {
    showNotice(`换位置失败：${e}`)
  } finally {
    cacheBusy.value = false
  }
}

watch(
  () => viewMode.value,
  (v) => {
    if (v === 'settings') loadCache()
  },
)

const favoriteCount = computed(() => player.queue.filter((t) => t.favorite).length)

// 标题右边的计数：不同视图报不同口径，纯播放页不报
const headCount = computed(() => {
  if (viewMode.value === 'tracks') {
    const total = player.queue.length
    const shown = visibleTracks.value.length
    return shown === total ? `${total} 首` : `${shown} / ${total} 首`
  }
  if (viewMode.value === 'playlist') {
    const total = playlistIds.value.length
    const shown = visibleTracks.value.length
    return shown === total ? `${total} 首` : `${shown} / ${total} 首`
  }
  if (viewMode.value === 'collection') {
    const total = collectionIds.value.length
    const shown = visibleTracks.value.length
    return shown === total ? `${total} 首` : `${shown} / ${total} 首`
  }
  if (viewMode.value === 'albums') return `${albumGroups.value.length} 张专辑`
  if (viewMode.value === 'artists') return `${artistGroups.value.length} 位歌手`
  if (viewMode.value === 'roots') return `${rootGroups.value.length} 个目录`
  return ''
})

// 音乐格式筛选：只列曲库里真实存在的格式，可多选
const fmtOpen = ref(false)
const fmtFilter = ref<string[]>([])

const allFormats = computed(() =>
  [...new Set(player.queue.map((t) => t.format).filter(Boolean))].sort((a, b) => hanFirst(a, b)),
)

const formatCount = computed(() => {
  const m: Record<string, number> = {}
  for (const t of player.queue) if (t.format) m[t.format] = (m[t.format] ?? 0) + 1
  return m
})

function toggleFormat(f: string) {
  fmtFilter.value = fmtFilter.value.includes(f)
    ? fmtFilter.value.filter((x) => x !== f)
    : [...fmtFilter.value, f]
}

const albumGroups = computed(() => {
  const map = new Map<string, { name: string; artist: string; count: number; ms: number }>()
  for (const t of player.queue) {
    const name = t.album || '未知专辑'
    const g = map.get(name) ?? { name, artist: t.artist || '未知歌手', count: 0, ms: 0 }
    g.count += 1
    g.ms += t.durationMs
    map.set(name, g)
  }
  return [...map.values()].sort((a, b) => hanFirst(a.name, b.name))
})

const artistGroups = computed(() => {
  const map = new Map<string, { name: string; count: number; ms: number }>()
  for (const t of player.queue) {
    const name = t.artist || '未知歌手'
    const g = map.get(name) ?? { name, count: 0, ms: 0 }
    g.count += 1
    g.ms += t.durationMs
    map.set(name, g)
  }
  return [...map.values()].sort((a, b) => hanFirst(a.name, b.name))
})

const rootGroups = computed(() => {
  const wantNet = active.value === 'music/nas'
  return roots.value
    .filter((r) => isNetRoot(r) === wantNet)
    .map((r) => ({
      path: r,
      name: rootName(r),
      count: player.queue.filter((t) => inRoot(t.path, r)).length,
    }))
    .sort((a, b) => hanFirst(a.name, b.name))
})

const drillLabel = computed(() => {
  const d = drill.value
  if (!d) return ''
  return d.kind === 'root' ? rootName(d.value) : d.value
})

// 钻到某个专辑/歌手/目录里，中间栏就换成曲目表，不再显示分组列表
const showTracks = computed(
  () =>
    viewMode.value === 'tracks' ||
    viewMode.value === 'playlist' ||
    viewMode.value === 'collection' ||
    !!drill.value,
)

function openAlbum(name: string) {
  drill.value = { kind: 'album', value: name }
  picked.value = null
}

function openArtist(name: string) {
  drill.value = { kind: 'artist', value: name }
  picked.value = null
}

function openRoot(path: string) {
  drill.value = { kind: 'root', value: path }
  picked.value = null
}

function playFirstMatch() {
  const first = visibleTracks.value[0]
  if (first) void playFromList(first.i)
}

// 从当前这张列表起播：把列表顺序交给播放器，顺序/循环/随机都在这个范围里走
async function playFromList(index: number) {
  player.setOrder(visibleTracks.value.map((r) => r.i))
  selectedIndex.value = index
  await playIndex(index)
}

let seekGuard = 0
const pendingSeekMs = ref<number | null>(null)

async function playIndex(index: number) {
  playError.value = ''
  player.playAt(index)
  const track = player.current
  if (track) remember(track)
  if (!canScan || !track?.path) return
  seekGuard = Date.now() + 700
  await playFile(track.path, track.cueStartMs ?? 0)
}

function prefetchAt(index: number) {
  const track = player.queue[index]
  if (canScan && track?.path) void prefetchFile(track.path)
}

async function togglePlay() {
  // 暂停状态下手动挑了一首：底部播放键就是从这首起播，而不是接着放旧的
  if (!player.playing && selectedIndex.value != null && selectedIndex.value !== player.currentIndex) {
    await playFromList(selectedIndex.value)
    return
  }
  if (!canScan) {
    player.togglePlay()
    return
  }
  if (player.playing) {
    player.playing = false
    await pausePlayback()
    return
  }
  if (player.currentIndex < 0) {
    await playIndex(0)
    return
  }
  const track = player.current
  const pending = pendingSeekMs.value
  pendingSeekMs.value = null
  player.playing = true
  seekGuard = Date.now() + 700
  // 暂停时拖动过进度条：解码进程已经停了，只能按新位置重新起播
  if (pending != null && track?.path) {
    await playFile(track.path, (track.cueStartMs ?? 0) + pending)
    return
  }
  await resumePlayback()
}

async function skip(direction: 1 | -1) {
  if (direction === 1) player.next()
  else player.prev()
  const track = player.current
  if (track) remember(track)
  if (!canScan || !track?.path || !player.playing) return
  seekGuard = Date.now() + 700
  await playFile(track.path, track.cueStartMs ?? 0)
}

async function toggleFavorite(track: Track) {
  const next = !track.favorite
  if (!canScan) {
    track.favorite = next
    return
  }
  try {
    await setFavorite(track.id, next)
    track.favorite = next
  } catch (e) {
    scanStatus.value = `收藏失败：${e}`
  }
}

// 进度条：按住就能拖着走，松手才真的换位置；拖的时候只改预览，不反复起播
const progressEl = ref<HTMLElement | null>(null)
const dragging = ref(false)
const dragRatio = ref(0)

function progressPct() {
  if (dragging.value) return dragRatio.value * 100
  return player.duration ? (player.positionMs / player.duration) * 100 : 0
}

function ratioAt(clientX: number) {
  const el = progressEl.value
  if (!el) return 0
  const r = el.getBoundingClientRect()
  return Math.max(0, Math.min(1, (clientX - r.left) / r.width))
}

function startSeek(e: PointerEvent) {
  const el = progressEl.value
  if (!el || !player.duration) return
  el.setPointerCapture(e.pointerId)
  dragging.value = true
  dragRatio.value = ratioAt(e.clientX)
  const move = (ev: PointerEvent) => {
    dragRatio.value = ratioAt(ev.clientX)
  }
  const up = (ev: PointerEvent) => {
    el.removeEventListener('pointermove', move)
    el.removeEventListener('pointerup', up)
    el.removeEventListener('pointercancel', up)
    dragging.value = false
    void applySeek(ratioAt(ev.clientX))
  }
  el.addEventListener('pointermove', move)
  el.addEventListener('pointerup', up)
  el.addEventListener('pointercancel', up)
}

async function applySeek(ratio: number) {
  const track = player.current
  if (!track) return
  const target = Math.round(ratio * player.duration)
  player.positionMs = target
  seekGuard = Date.now() + 900
  if (!canScan || !track.path) return
  // 起播偏移要带上 cue 分轨的段首，否则整轨镜像会从头放
  if (player.playing) await playFile(track.path, (track.cueStartMs ?? 0) + target)
  else pendingSeekMs.value = target
}

// 拖放：落在左栏=加进曲库，落在中栏=入库后直接入队播放
const AUDIO_RE = /\.(mp3|flac|wav|ape|aiff|aif|m4a|ogg|dsf|dff)$/i
const dropZone = ref<'' | 'library' | 'player'>('')

function zoneAt(cssX: number): 'library' | 'player' {
  return cssX < GAP + sideW.value + GAP / 2 ? 'library' : 'player'
}

async function handleDrop(paths: string[], zone: 'library' | 'player') {
  if (!paths.length) return
  scanStatus.value = `已接收 ${paths.length} 个路径，导入中…`
  try {
    const r = await importPaths(paths, SCAN_DEPTH, false)
    scanStatus.value = `入库 ${r.added} 首 · 跳过 ${r.skipped} 首 · 失败 ${r.failed} 首`
    await loadRoots()
    await refresh()
  } catch (e) {
    scanStatus.value = `导入失败：${e}`
    return
  }
  if (zone !== 'player') return
  const audio = paths.find((p) => AUDIO_RE.test(p))
  if (!audio) {
    scanStatus.value = '拖进来的不是音频文件'
    return
  }
  const i = player.queue.findIndex((t) => t.path === audio && !t.cueStartMs)
  if (i >= 0) await playIndex(i)
}

async function setupDragDrop() {
  try {
    const { getCurrentWebview } = await import('@tauri-apps/api/webview')
    await getCurrentWebview().onDragDropEvent(async (e) => {
      const p = e.payload
      if (p.type === 'leave') {
        void debugLog('drag leave')
        dropZone.value = ''
        return
      }
      if (p.type === 'enter' || p.type === 'over') {
        dropZone.value = zoneAt(p.position.x / window.devicePixelRatio)
        void debugLog(`drag ${p.type} x=${p.position.x}`)
        return
      }
      const zone = zoneAt(p.position.x / window.devicePixelRatio)
      dropZone.value = ''
      void debugLog(`drag drop zone=${zone} paths=${p.paths.join(' | ')}`)
      await handleDrop(p.paths, zone)
    })
  } catch (err) {
    void debugLog(`drag setup failed: ${err}`)
    scanStatus.value = `拖放初始化失败：${err}`
  }
}

// 音量：条可点可拖，静音记住原音量；后端在音频回调里实时乘这个值
const volumeBar = ref<HTMLElement | null>(null)
let lastVolume = 0.8

// 喇叭分四档：0% 打叉，33% 以内一道波，66% 以内两道，再往上三道
const volumeIcon = computed(() => {
  const v = player.volume
  if (v <= 0) return 'volume-mute'
  if (v <= 0.33) return 'volume-low'
  if (v <= 0.66) return 'volume-mid'
  return 'volume-high'
})

async function applyVolume(v: number) {
  const val = Math.max(0, Math.min(1, v))
  player.volume = val
  if (canScan) await setVolume(val)
}

function volumeAt(clientX: number) {
  const el = volumeBar.value
  if (!el) return 0
  const r = el.getBoundingClientRect()
  return Math.max(0, Math.min(1, (clientX - r.left) / r.width))
}

function startVolume(e: PointerEvent) {
  const el = e.currentTarget as HTMLElement
  el.setPointerCapture(e.pointerId)
  void applyVolume(volumeAt(e.clientX))
  const move = (ev: PointerEvent) => void applyVolume(volumeAt(ev.clientX))
  const up = () => {
    el.removeEventListener('pointermove', move)
    el.removeEventListener('pointerup', up)
  }
  el.addEventListener('pointermove', move)
  el.addEventListener('pointerup', up)
}

function toggleMute() {
  if (player.volume > 0) {
    lastVolume = player.volume
    void applyVolume(0)
  } else {
    void applyVolume(lastVolume || 0.8)
  }
}

// 目录深度：默认往下 7 层子文件夹（拖进来的那个目录本身不算），再深多是备份
// key 换名，避免读到旧版存下的 6 继续生效
const SCAN_DEPTH = Number(localStorage.getItem('scanSubDepth')) || 7

async function addFolder() {
  const dir = await pickDirectory()
  if (!dir) return
  scanStatus.value = '扫描中…'
  const report = await scanDir(dir, SCAN_DEPTH)
  scanStatus.value = `入库 ${report.added} 首 · 跳过 ${report.skipped} 首 · 失败 ${report.failed} 首`
  await loadRoots()
  await refresh()
}

async function addFiles() {
  const files = await pickFiles()
  if (!files.length) return
  scanStatus.value = `导入 ${files.length} 个文件…`
  try {
    const report = await importPaths(files, SCAN_DEPTH, false)
    scanStatus.value = `入库 ${report.added} 首 · 跳过 ${report.skipped} 首 · 失败 ${report.failed} 首`
    await loadRoots()
    await refresh()
  } catch (e) {
    scanStatus.value = `导入失败：${e}`
  }
}

let ticker: ReturnType<typeof setInterval> | undefined

onMounted(async () => {
  player.applyTheme()
  // 主题令牌是挂载后才落到 <html> 上的，频谱颜色必须在这之后再读一次，
  // 否则冷启动会拿着 :root 的兜底色去画（真机 release 上就是靠这条修正的）
  specAccent.value = themeAccent()
  specText.value = themeText()
  void debugLog('app start')
  if (canScan) {
    // 后端数据库是 EQ/音量的唯一源：启动时按后端实际状态回填界面，不再从本地存储反推、也不重复下发
    try {
      const vol = await playerVolume()
      player.volume = Math.max(0, Math.min(1, vol))
    } catch {
      // 读不到就保留默认音量
    }
    try {
      const eq = await eqCurrent()
      eqId.value = eq.preset
      if (eq.gains.length === 10) {
        customGains.value = eq.gains.map((g) => Math.max(-EQ_GAIN_MAX, Math.min(EQ_GAIN_MAX, g)))
      }
    } catch {
      // 读不到就用默认 flat
    }
  }
  void loadEq()
  fitLayout()
  // 窗口一变，按 rect 算出来的浮层位置就失效了，直接收起比跟着追更省事
  window.addEventListener('resize', () => {
    fitLayout()
    closeSpecPick()
  })
  // WebView 自己的右键菜单（返回/刷新/另存为/打印）对播放器毫无意义，
  // 一律按掉；输入框里还要留着，粘贴得靠它
  window.addEventListener('contextmenu', (e) => {
    const el = e.target as HTMLElement | null
    const editable =
      !!el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable)
    if (editable) return
    e.preventDefault()
  })
  // 展开右栏后中栏可能被压到保底以下，收开都要重新夹一次
  watch(() => player.drawerOpen, () => nextTick(fitLayout))
  window.addEventListener('keydown', (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') {
      e.preventDefault()
      searchInput.value?.focus()
      searchInput.value?.select()
      return
    }
    if (e.key === 'Escape') {
      closeMenu()
      closeSpecPick()
      confirmBox.value = null
      return
    }
    const el = e.target as HTMLElement | null
    const typing = !!el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable)
    // 和资源管理器一个习惯：Ctrl+A 全选当前列表，Esc 取消选择
    if (!typing && (e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'a' && showTracks.value) {
      e.preventDefault()
      sel.value = visibleTracks.value.map((r) => r.i)
      anchor.value = sel.value[0] ?? null
      return
    }
    // 搜索框里按 Delete 是在删字，不能顺手把选中的歌移掉
    if (!typing && (e.key === 'Delete' || e.key === 'Backspace') && sel.value.length) {
      e.preventDefault()
      void removeSelected()
    }
  })
  window.addEventListener('pointerdown', closeMenu)
  window.addEventListener('pointerdown', closeSpecPick)
  if (!canScan) {
    loadDemo()
    return
  }
  await onScanProgress((done, added) => {
    scanStatus.value = `已扫描 ${done} 个文件，入库 ${added} 首`
  })
  await setupDragDrop()
  await loadRoots()
  await refresh()
  await loadPlaylist()
  await loadCollections()
  ticker = setInterval(async () => {
    if (!player.playing) return
    const err = await lastPlayerError()
    if (err) {
      playError.value = err
      player.playing = false
      return
    }
    const pos = await playbackPosition()
    // 刚 seek/换歌，后端还在换 ffmpeg，这期间的旧读数会把进度条拽回去
    if (Date.now() < seekGuard) return
    const rel = Math.max(0, pos - (player.current?.cueStartMs ?? 0))
    player.positionMs = rel
    const now = Date.now()
    if (rel === 0) {
      if (!silentSince) {
        silentSince = now
        currentIsRemote.value = false
      }
      const waited = now - silentSince
      const key = `${player.currentIndex}:${player.current?.path ?? ''}`
      // 900ms 时先问一句这首在不在网络盘上，1.5 秒还没出声时文案才是准的
      if (waited > 900 && remoteProbeFor !== key) {
        remoteProbeFor = key
        const p = player.current?.path
        if (p) {
          void pathIsRemote(p).then((v) => {
            if (remoteProbeFor === key) currentIsRemote.value = v
          })
        }
      }
      buffering.value = waited > 1500
      if (buffering.value && waited > 15000) {
        if (slowNoticeFor !== key) {
          slowNoticeFor = key
          showNotice(
            '这首歌 15 秒还没出声：网络盘可能断了，或者确实很慢。已经直接读源文件了，先看看那个盘还连着没有',
            false,
            9000,
          )
        }
      }
    } else {
      silentSince = 0
      buffering.value = false
      remoteProbeFor = ''
    }
    if (player.duration && rel >= player.duration) {
      // 结尾这一下仍由后端事件裁决，这里只把进度条补满等事件到达
      player.positionMs = player.duration
    }
  }, 500)

  // 后端等缓冲放空后才发播完事件，不会把尾巴截断，也不会重复触发
  await onPlaybackEnded(async () => {
    player.positionMs = player.duration || player.positionMs
    player.onEnded()
    const track = player.current
    if (track) remember(track)
    if (player.playing && track?.path) {
      seekGuard = Date.now() + 700
      await playFile(track.path, track.cueStartMs ?? 0)
    }
  })
})

/* 频谱：后端从解码出来的采样里算好 48 段能量，这里只管画。
   音频走 cpal 输出，WebView 里没有 audio 元素，Web Audio API 那条路拿不到数据，
   所以第三方可视化库也吃不到 AnalyserNode——统一走它家的 external 模式，
   把算好的能量重采样成 0..255 的 Uint8Array 喂进去。 */
const specCanvas = ref<HTMLCanvasElement | null>(null)
const specLib = ref<any>(null)
let specRaf = 0
// 辐条环中心那张封面：只缓存解码好的 Image，绘制时直接 drawImage
let specCoverImg: HTMLImageElement | null = null
let specLevels: number[] = []
let specShown: number[] = []
let specPeakArr: number[] = []
// 峰值点的悬停截止时刻：被电平顶到时重置，到点才开始往下掉
let specHold: number[] = []
let specPrevMs = 0
let specPolling = false
let specLastPoll = 0
let specDemoT = 0

type GradientStop = { stop: number; color: string }

interface SpecStyle {
  id: string
  name: string
  note: string
  group: 'main' | 'more'
  engine: 'canvas' | 'lib'
  bands?: 10 | 20 | 40 | 80
  showPeaks?: boolean
  barSpace?: number
  ledBars?: boolean
  ledShape?: 'segment' | 'meter'
  lumiBars?: boolean
  radial?: boolean
  radialInner?: number
  reflexRatio?: number
  reflexAlpha?: number
  glow?: number
  colorMode?: 'gradient' | 'bar-level'
  rotation?: 0 | 90 | 180 | 270
}

// 主区五款全部是本项目自己画的 canvas，颜色只从主题令牌取，不存自己的明暗，跟着主题翻；
// 原有七款留在「更多样式」里，交给 fft-visualizer 渲染（MIT，见「感谢」）
const SPEC_STYLES: SpecStyle[] = [
  { id: 'dot', name: '点阵柱', note: '柱体由细方格拼起来，越往上格子越淡，顶端压一道峰值虚线', group: 'main', engine: 'canvas' },
  { id: 'feather', name: '羽状线束', note: '以中线为轴上下对称，低频处线束张开、高频自然收窄', group: 'main', engine: 'canvas' },
  { id: 'contour', name: '等高包络', note: '一条实线外轮廓，里面几条内缩线，像等高线一样长出来', group: 'main', engine: 'canvas' },
  { id: 'spoke', name: '辐条环', note: '中心圆往外发一圈辐条，辐条长短就是能量', group: 'main', engine: 'canvas' },
  { id: 'curve', name: '频谱曲线', note: '对数横轴、分贝纵轴，细网格配一条峰值保持线', group: 'main', engine: 'canvas' },
  { id: 'fine', name: '细柱', note: '自绘的细柱，上冲快、下落慢，静音就落到底', group: 'more', engine: 'canvas' },
  {
    id: 'bars',
    name: '柱状',
    note: '整根柱加顶端峰值线，最像传统频谱',
    group: 'more',
    engine: 'lib',
    barSpace: 0.22,
    showPeaks: true,
  },
  {
    id: 'led',
    name: 'LED 段灯',
    note: '一格一格的灯段，老式功放表头那种',
    group: 'more',
    engine: 'lib',
    barSpace: 0.34,
    ledBars: true,
    ledShape: 'segment',
  },
  {
    id: 'meter',
    name: '电平表',
    note: '短而宽的灯条，整条按当前电平变色',
    group: 'more',
    engine: 'lib',
    barSpace: 0.3,
    ledBars: true,
    ledShape: 'meter',
    colorMode: 'bar-level',
  },
  {
    id: 'two',
    name: '双色柱',
    note: '整根柱按响度分深浅，安静时是一排淡影',
    group: 'more',
    engine: 'lib',
    barSpace: 0.24,
    colorMode: 'bar-level',
    showPeaks: false,
  },
  {
    id: 'ring',
    name: '环形',
    note: '角度是频率、半径是强度，绕成一圈',
    group: 'more',
    engine: 'lib',
    radial: true,
    radialInner: 0.42,
    barSpace: 0.12,
  },
  {
    id: 'mirror',
    name: '镜像辉光',
    note: '上下镜像加一层辉光，夜里看很足',
    group: 'more',
    engine: 'lib',
    reflexRatio: 0.42,
    reflexAlpha: 0.55,
    glow: 0.6,
    barSpace: 0.18,
    showPeaks: false,
  },
]

const specStyleId = ref(localStorage.getItem('specStyle') || 'dot')
const specStyle = computed(() => SPEC_STYLES.find((s) => s.id === specStyleId.value) ?? SPEC_STYLES[0])
const specMain = computed(() => SPEC_STYLES.filter((s) => s.group === 'main'))
const specMoreList = computed(() => SPEC_STYLES.filter((s) => s.group === 'more'))
// 「更多样式」默认收起；当前选的如果是旧样式，就自动展开，否则设置页看不见选中在哪
const specMore = ref(SPEC_STYLES.find((s) => s.id === specStyleId.value)?.group === 'more')
const specAccent = ref(themeAccent())
const specText = ref(themeText())
// 只有竖排柱状这一路的样式吃上下压淡，LED 段灯和环形保持原样
const specFade = computed(() => !specStyle.value.radial && !specStyle.value.ledBars)

function themeAccent(): string {
  return getComputedStyle(document.documentElement).getPropertyValue('--accent').trim() || '#7f7f7f'
}

// 「正在播放」页右上角那枚快捷切换：点开浮层 → 选一款 → 收起，和设置页共用同一份选中状态
const specPickOpen = ref(false)
const specPickBtn = ref<HTMLButtonElement | null>(null)
// 浮层挂在 body 上（fixed），中栏 now 视图是 overflow:hidden，绝对定位在这里会被裁掉
const specPickPos = ref({ top: '0px', right: '0px' })
function toggleSpecPick() {
  if (specPickOpen.value) {
    specPickOpen.value = false
    return
  }
  const r = specPickBtn.value?.getBoundingClientRect()
  if (r) specPickPos.value = { top: `${Math.round(r.bottom + 8)}px`, right: `${Math.round(window.innerWidth - r.right)}px` }
  specPickOpen.value = true
}
function chooseSpec(id: string) {
  setSpecStyle(id)
  specPickOpen.value = false
}
function closeSpecPick() {
  specPickOpen.value = false
}

function setSpecStyle(id: string) {
  specStyleId.value = id
  localStorage.setItem('specStyle', id)
  nextTick(() => {
    specShown = []
    specPeakArr = []
    specHold = []
    startSpectrum()
  })
}

/// #rrggbb 加点透明度；别的写法原样交回去，让库自己去解
function withAlpha(color: string, a: number): string {
  const m = /^#([0-9a-f]{6})$/i.exec(color.trim())
  if (!m) return color
  const n = parseInt(m[1], 16)
  return `rgba(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}, ${a})`
}

/// 两个 #rrggbb 按 t 调和，用来把安静那端的颜色往底色压；不是 hex 就退回前者
function blendHex(a: string, b: string, t: number): string {
  const pa = /^#([0-9a-f]{6})$/i.exec(a.trim())
  const pb = /^#([0-9a-f]{6})$/i.exec(b.trim())
  if (!pa || !pb) return a
  const na = parseInt(pa[1], 16)
  const nb = parseInt(pb[1], 16)
  const ch = (n: number, s: number) => (n >> s) & 255
  const mix = (s: number) => Math.round(ch(na, s) * (1 - t) + ch(nb, s) * t)
  return `rgb(${mix(16)}, ${mix(8)}, ${mix(0)})`
}

function themeBg(): string {
  return getComputedStyle(document.documentElement).getPropertyValue('--bg').trim() || '#808080'
}

function hslHex(h: number, s: number, l: number): string {
  const c = (1 - Math.abs(2 * l - 1)) * s
  const x = c * (1 - Math.abs(((h / 60) % 2) - 1))
  const m = l - c / 2
  const seg = Math.floor(h / 60) % 6
  const [r, g, b] =
    seg === 0
      ? [c, x, 0]
      : seg === 1
        ? [x, c, 0]
        : seg === 2
          ? [0, c, x]
          : seg === 3
            ? [0, x, c]
            : seg === 4
              ? [x, 0, c]
              : [c, 0, x]
  const to = (v: number) => Math.round((v + m) * 255).toString(16).padStart(2, '0')
  return `#${to(r)}${to(g)}${to(b)}`
}

/// 低饱和 + 高对比的强调色：几乎是无彩色、只留一点色相，明度朝背景的反方向拉满。
/// 深色主题上偏亮（近白），浅色主题上偏深（近黑），比"同行一样灰"的强调色更能顶出来
function peakAccent(accent: string): string {
  const m = /^#([0-9a-f]{6})$/i.exec(accent.trim())
  if (!m) return accent
  const n = parseInt(m[1], 16)
  const r = ((n >> 16) & 255) / 255
  const g = ((n >> 8) & 255) / 255
  const b = (n & 255) / 255
  const max = Math.max(r, g, b)
  const min = Math.min(r, g, b)
  const d = max - min
  let h = 0
  if (d > 0) {
    if (max === r) h = ((g - b) / d) % 6
    else if (max === g) h = (b - r) / d + 2
    else h = (r - g) / d + 4
    h = (h * 60 + 360) % 360
  }
  return hslHex(h, 0.18, player.theme === 'dark' ? 1 : 0.14)
}

function themeText(): string {
  return getComputedStyle(document.documentElement).getPropertyValue('--text').trim() || '#808080'
}

// 频谱配色跟着主题走。
// 注意：库把渐变烘成 LUT 纹理再乘到画布上，带 alpha 的色标在 WebGL 合成时会串色
// （淡紫会跑成土黄），所以这里一律给不透明色，上淡下实的层次改由 .spec-lib 的
// 遮罩去压，色相才稳。
const specGradient = computed<GradientStop[]>(() => {
  const a = specAccent.value
  if (specStyle.value.colorMode === 'bar-level') {
    return [
      { stop: 0, color: blendHex(a, themeBg(), 0.5) },
      { stop: 1, color: a },
    ]
  }
  return [
    { stop: 0, color: a },
    { stop: 1, color: a },
  ]
})

// 换主题/换配色后重算颜色，别让频谱还留着上一套皮肤
watch(
  () => [player.theme, player.palette.light, player.palette.dark],
  () => {
    specAccent.value = themeAccent()
    specText.value = themeText()
  },
)

const specLibProps = computed(() => {
  const s = specStyle.value
  return {
    mode: 'external' as const,
    bands: 40 as const,
    showStats: false,
    background: 'rgba(0,0,0,0)',
    gradient: specGradient.value,
    gradientDirection: 'vertical' as const,
    colorMode: s.colorMode ?? ('gradient' as const),
    smoothing: 0.2,
    showPeaks: s.showPeaks ?? true,
    peakDecay: 0.985,
    barSpace: s.barSpace ?? 0.25,
    ledBars: !!s.ledBars,
    ledShape: s.ledShape ?? ('segment' as const),
    lumiBars: !!s.lumiBars,
    radial: !!s.radial,
    radialInnerRadius: s.radialInner ?? 0.42,
    reflexRatio: s.reflexRatio ?? 0,
    reflexAlpha: s.reflexAlpha ?? 0.25,
    glow: s.glow ?? 0,
    rotation: s.rotation ?? (0 as const),
  }
})

// 封面换人时重新解码一张，解码完补画一帧——停播时没有 rAF 在跑，
// 不然要等到下次播放才看见中心那张图
watch(currentCover, (src) => {
  if (!src) {
    specCoverImg = null
    drawSpectrum()
    return
  }
  const img = new Image()
  img.onload = () => {
    specCoverImg = img
    drawSpectrum()
  }
  img.onerror = () => {
    specCoverImg = null
    drawSpectrum()
  }
  img.src = src
})

function startSpectrum() {
  if (specRaf) return
  const step = () => {
    specRaf = requestAnimationFrame(step)
    pollSpectrum()
    if (specStyle.value.engine === 'canvas') drawSpectrum()
    else specLib.value?.feedData(spectrumBytes())
  }
  specRaf = requestAnimationFrame(step)
}

function stopSpectrum() {
  if (specRaf) cancelAnimationFrame(specRaf)
  specRaf = 0
}

// 没有新数据也别每帧都问后端，30 次/秒足够跟得上画面
function pollSpectrum() {
  const now = performance.now()
  if (specPolling || now - specLastPoll <= 33) return
  specLastPoll = now
  if (!canScan) {
    // 浏览器里调样式没有后端，给一条会走的假数据，好看清每款长什么样
    specDemoT += 0.05
    specLevels = Array.from({ length: 48 }, (_, i) => {
      const bass = Math.exp(-i / 9) * (0.62 + 0.25 * Math.sin(specDemoT * 2.1))
      const mid = Math.exp(-Math.abs(i - 20) / 10) * 0.4 * (0.5 + 0.5 * Math.sin(specDemoT * 3.3 + i * 0.4))
      const top = Math.exp(-(48 - i) / 7) * 0.22 * (0.5 + 0.5 * Math.sin(specDemoT * 4.7 + i))
      return Math.min(1, bass + mid + top)
    })
    return
  }
  specPolling = true
  void playbackSpectrum()
    .then((v) => {
      specLevels = v
    })
    .catch(() => {
      specLevels = []
    })
    .finally(() => {
      specPolling = false
    })
}

/// 后端给 48 段，可视化库的档位只有 10/20/40/80，重采样到 40 段（每段取桶内最大值，峰不丢）
function spectrumBytes(): Uint8Array {
  const out = new Uint8Array(40)
  const src = specLevels
  if (!src.length) return out
  for (let b = 0; b < 40; b++) {
    const from = Math.floor((b * src.length) / 40)
    const to = Math.max(from + 1, Math.floor(((b + 1) * src.length) / 40))
    let peak = 0
    for (let i = from; i < to; i++) peak = Math.max(peak, src[i] ?? 0)
    out[b] = Math.round(Math.min(1, Math.max(0, peak)) * 255)
  }
  return out
}

function drawSpectrum() {
  const cv = specCanvas.value
  if (!cv) return

  const dpr = window.devicePixelRatio || 1
  const w = cv.clientWidth
  const h = cv.clientHeight
  if (w < 2 || h < 2) return
  if (cv.width !== Math.round(w * dpr) || cv.height !== Math.round(h * dpr)) {
    cv.width = Math.round(w * dpr)
    cv.height = Math.round(h * dpr)
  }
  const ctx = cv.getContext('2d')
  if (!ctx) return
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0)
  ctx.clearRect(0, 0, w, h)
  const n = specLevels.length || 48
  if (specShown.length !== n) specShown = new Array(n).fill(0)
  if (specPeakArr.length !== n) specPeakArr = new Array(n).fill(0)

  // 暂停或没在播时慢慢落到底，别让柱子僵在那儿；浏览器里调样式没在播也照画
  const active = (player.playing || !canScan) && specLevels.length > 0
  if (specHold.length !== n) specHold = new Array(n).fill(0)
  const nowMs = performance.now()
  const dt = specPrevMs ? Math.min(0.1, (nowMs - specPrevMs) / 1000) : 0.016
  specPrevMs = nowMs
  for (let i = 0; i < n; i++) {
    const target = active ? (specLevels[i] ?? 0) : 0
    const prev = specShown[i] ?? 0
    // 上冲快、下落慢，看起来才像有惯性
    specShown[i] = target > prev ? prev + (target - prev) * 0.55 : prev * 0.88
    // 峰值：被电平顶到就跟着上去、并重新计时；悬停满 0.6 秒后才开始掉，掉速按秒算不受帧率影响
    if (specShown[i] >= (specPeakArr[i] ?? 0) - 0.002) {
      specPeakArr[i] = specShown[i]
      specHold[i] = nowMs + 600
    } else if (nowMs >= (specHold[i] ?? 0)) {
      specPeakArr[i] = Math.max(specShown[i], (specPeakArr[i] ?? 0) - 0.85 * dt)
    }
  }

  const accent = specAccent.value
  const id = specStyleId.value
  if (id === 'dot') drawDotMatrix(ctx, w, h, specShown, specPeakArr, accent)
  else if (id === 'feather') drawFeatherLines(ctx, w, h, specShown, accent)
  else if (id === 'contour') drawContourLines(ctx, w, h, specShown, accent)
  else if (id === 'spoke') drawSpokeRing(ctx, w, h, specShown, specPeakArr, accent)
  else if (id === 'curve') drawSpectrumCurve(ctx, w, h, specShown, specPeakArr, accent, specText.value)
  else drawFineBars(ctx, w, h, specShown, accent)
}

/// 把一串点连成平滑曲线，样稿和正片共用这一套
function smoothSpecPath(ctx: CanvasRenderingContext2D, pts: Array<[number, number]>) {
  if (!pts.length) return
  ctx.beginPath()
  ctx.moveTo(pts[0][0], pts[0][1])
  for (let i = 0; i < pts.length - 1; i++) {
    const p0 = pts[Math.max(0, i - 1)]
    const p1 = pts[i]
    const p2 = pts[i + 1]
    const p3 = pts[Math.min(pts.length - 1, i + 2)]
    ctx.bezierCurveTo(
      p1[0] + (p2[0] - p0[0]) / 6,
      p1[1] + (p2[1] - p0[1]) / 6,
      p2[0] - (p3[0] - p1[0]) / 6,
      p2[1] - (p3[1] - p1[1]) / 6,
      p2[0],
      p2[1],
    )
  }
}

function drawFineBars(ctx: CanvasRenderingContext2D, w: number, h: number, v: number[], accent: string) {
  const n = v.length
  const paint = ctx.createLinearGradient(0, h, 0, 0)
  paint.addColorStop(0, accent)
  paint.addColorStop(1, 'rgba(127, 127, 127, 0.08)')
  const slot = w / n
  const barW = Math.max(2, slot * 0.62)
  const radius = Math.min(barW / 2, 4)
  ctx.fillStyle = paint
  for (let i = 0; i < n; i++) {
    // 静音时别留一排 1px 的短桩，空白就是空白
    if (v[i] < 0.012) continue
    const barH = Math.max(2, v[i] * (h - 8))
    ctx.beginPath()
    ctx.roundRect(i * slot + (slot - barW) / 2, h - barH, barW, barH, [radius, radius, 0, 0])
    ctx.fill()
  }
}

function drawDotMatrix(ctx: CanvasRenderingContext2D, w: number, h: number, v: number[], pk: number[], accent: string) {
  const n = v.length
  const padX = 14
  const padY = 16
  const top = padY
  const bottom = h - padY
  // 一段一列小方点：列间留白才是一颗颗点，三段并排挤在一起就糊成横条了
  const colW = (w - padX * 2) / n
  const dot = Math.max(3.5, Math.min(colW * 0.28, 6))
  const stepY = dot * 2.4
  const rows = Math.max(2, Math.floor((bottom - top) / stepY))
  const half = dot / 2
  // 整段都没能量时连底点也不铺：待机就应该是干净的空白，一片灰点会让人以为界面糊了
  if (!v.some((x) => x > 0.012)) return
  for (let i = 0; i < n; i++) {
    const cx = padX + (i + 0.5) * colW
    const level = Math.min(1, Math.pow(v[i], 0.85))
    const count = Math.round(level * rows)
    // 没点亮的格子留一排极淡的底点，整片才像点阵屏，不然只有一撮浮着的亮块
    for (let r = 0; r < rows; r++) {
      const y = bottom - r * stepY - dot
      const lit = r < count
      const a = lit ? 0.3 + 0.62 * (1 - r / Math.max(1, rows - 1)) : 0.06
      ctx.fillStyle = withAlpha(accent, Math.min(1, a))
      ctx.fillRect(cx - half, y, dot, dot)
    }
    // 峰值就是悬在最上面的同一颗点：尺寸跟亮点一样，但换成低饱和高对比色，
    // 靠颜色而不是靠位置区分，转成灰底也能一眼看见
    if (pk[i] > 0.02) {
      const lp = Math.min(1, Math.pow(pk[i], 0.85))
      const rp = Math.min(rows - 1, Math.max(count, Math.ceil(lp * rows)))
      const y = bottom - rp * stepY - dot
      // 深色主题拉成纯白，浅色主题压到近黑：跟底下的亮块始终隔着一段明度，不靠大小说话
      ctx.fillStyle = withAlpha(peakAccent(accent), player.theme === 'dark' ? 1 : 0.95)
      ctx.fillRect(cx - half, y, dot, dot)
    }
  }
}

function drawFeatherLines(ctx: CanvasRenderingContext2D, w: number, h: number, v: number[], accent: string) {
  const n = v.length
  const mid = h / 2
  const padX = 24
  const amp = h * 0.45
  const xAt = (i: number) => padX + (w - padX * 2) * (i / Math.max(1, n - 1))
  const layers = 12
  for (let k = layers; k >= 1; k--) {
    const s = k / layers
    const up: Array<[number, number]> = []
    const dn: Array<[number, number]> = []
    for (let i = 0; i < n; i++) {
      // 下限别归零，不然高频那头会收成一个尖，整束线挤成一根针
      // 开方提亮：安静段落的中小信号也能撑出层次，不然整束线贴在中间那条上
      const val = Math.max(0.1, Math.pow(v[i], 0.72) * (1 + 0.06 * Math.sin(i * 0.62 + k * 0.9)))
      up.push([xAt(i), mid - val * amp * s])
      dn.push([xAt(i), mid + val * amp * s])
    }
    ctx.strokeStyle = withAlpha(accent, 0.08 + 0.26 * (1 - s))
    ctx.lineWidth = 1
    smoothSpecPath(ctx, up)
    ctx.stroke()
    smoothSpecPath(ctx, dn)
    ctx.stroke()
  }
  ctx.strokeStyle = withAlpha(accent, 0.34)
  ctx.lineWidth = 1
  ctx.beginPath()
  ctx.moveTo(padX, mid)
  ctx.lineTo(w - padX, mid)
  ctx.stroke()
}

function drawContourLines(ctx: CanvasRenderingContext2D, w: number, h: number, v: number[], accent: string) {
  const n = v.length
  const padX = 24
  const padY = 18
  const baseY = h - padY
  const amp = h - padY * 2
  const xAt = (i: number) => padX + (w - padX * 2) * (i / Math.max(1, n - 1))
  const outer = v.map((val, i): [number, number] => [xAt(i), baseY - Math.pow(val, 0.72) * amp])

  const paint = ctx.createLinearGradient(0, padY, 0, baseY)
  paint.addColorStop(0, withAlpha(accent, 0.14))
  paint.addColorStop(1, withAlpha(accent, 0))
  ctx.beginPath()
  smoothSpecPath(ctx, outer)
  ctx.lineTo(w - padX, baseY)
  ctx.lineTo(padX, baseY)
  ctx.closePath()
  ctx.fillStyle = paint
  ctx.fill()

  const lines = 7
  for (let k = lines; k >= 0; k--) {
    const s = 1 - k * 0.085
    ctx.strokeStyle = withAlpha(accent, k === 0 ? 0.9 : 0.08 + 0.24 * (1 - k / lines))
    ctx.lineWidth = k === 0 ? 1.6 : 1
    smoothSpecPath(ctx, v.map((val, i): [number, number] => [xAt(i), Math.min(baseY, Math.max(padY, baseY - Math.pow(val, 0.72) * amp * s))]))
    ctx.stroke()
  }
}

function drawSpokeRing(ctx: CanvasRenderingContext2D, w: number, h: number, v: number[], pk: number[], accent: string) {
  const n = v.length
  const cx = w / 2
  const cy = h / 2
  const rOut = Math.min(w, h) / 2 - 4
  const rIn = rOut * 0.42
  if (rOut < 20) return

  ctx.beginPath()
  ctx.arc(cx, cy, rIn, 0, Math.PI * 2)
  ctx.fillStyle = withAlpha(accent, 0.03)
  ctx.fill()

  // 中心放当前曲目的封面：圆裁铺满，没图时还是原来那个空淡圆
  if (specCoverImg && specCoverImg.complete && specCoverImg.naturalWidth > 0) {
    ctx.save()
    ctx.beginPath()
    ctx.arc(cx, cy, rIn, 0, Math.PI * 2)
    ctx.clip()
    ctx.drawImage(specCoverImg, cx - rIn, cy - rIn, rIn * 2, rIn * 2)
    ctx.restore()
  }

  ctx.beginPath()
  ctx.arc(cx, cy, rIn, 0, Math.PI * 2)
  ctx.strokeStyle = withAlpha(accent, 0.36)
  ctx.lineWidth = 1.2
  ctx.stroke()

  const per = 3
  const total = n * per
  for (let i = 0; i < n; i++) {
    for (let s = 0; s < per; s++) {
      const a = -Math.PI / 2 + ((i * per + s) / total) * Math.PI * 2
      const inner = rIn + 5 + s * 2.5
      // 开方提亮：辐条是唯一靠长度说话的样式，不加权的话安静段落圆环外几乎看不出起伏
      const len = (rOut - inner) * Math.max(0.03, Math.pow(v[i], 0.6))
      const cos = Math.cos(a)
      const sin = Math.sin(a)
      ctx.beginPath()
      ctx.moveTo(cx + cos * inner, cy + sin * inner)
      ctx.lineTo(cx + cos * (inner + len), cy + sin * (inner + len))
      ctx.strokeStyle = withAlpha(accent, 0.26 + 0.64 * Math.pow(v[i], 0.6))
      ctx.lineWidth = 1.1
      ctx.stroke()
      const pl = (rOut - inner) * Math.pow(pk[i], 0.6)
      if (pl > len + 5) {
        ctx.beginPath()
        ctx.moveTo(cx + cos * (inner + pl), cy + sin * (inner + pl))
        ctx.lineTo(cx + cos * (inner + pl + 2.5), cy + sin * (inner + pl + 2.5))
        ctx.strokeStyle = withAlpha(accent, 0.2)
        ctx.stroke()
      }
    }
  }
}

function drawSpectrumCurve(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  v: number[],
  pk: number[],
  accent: string,
  text: string,
) {
  const n = v.length
  const padL = 40
  const padR = 16
  const padT = 14
  const padB = 22
  const iw = w - padL - padR
  const ih = h - padT - padB
  if (iw < 20 || ih < 20) return
  const xAt = (i: number) => padL + iw * (i / Math.max(1, n - 1))
  const yAt = (val: number) => padT + ih * (1 - val)

  ctx.strokeStyle = withAlpha(text, 0.09)
  ctx.lineWidth = 1
  for (let r = 0; r <= 6; r++) {
    const y = padT + ih * (r / 6)
    ctx.beginPath()
    ctx.moveTo(padL, y)
    ctx.lineTo(padL + iw, y)
    ctx.stroke()
  }
  for (let k = 0; k <= 4; k++) {
    const x = padL + iw * (k / 4)
    ctx.beginPath()
    ctx.moveTo(x, padT)
    ctx.lineTo(x, padT + ih)
    ctx.stroke()
  }

  ctx.fillStyle = withAlpha(text, 0.3)
  ctx.font = '10px "Microsoft YaHei UI", sans-serif'
  ctx.textAlign = 'center'
  const xs = ['40Hz', '250', '1k', '4k', '12k']
  xs.forEach((s, k) => ctx.fillText(s, padL + iw * (k / 4), h - 6))
  ctx.textAlign = 'right'
  ;['0', '-24', '-48', '-72'].forEach((s, k) => ctx.fillText(s, padL - 6, padT + ih * (k / 3) + 3))

  const paint = ctx.createLinearGradient(0, padT, 0, padT + ih)
  paint.addColorStop(0, withAlpha(accent, 0.16))
  paint.addColorStop(1, withAlpha(accent, 0))
  ctx.beginPath()
  smoothSpecPath(ctx, v.map((val, i): [number, number] => [xAt(i), yAt(val)]))
  ctx.lineTo(xAt(n - 1), padT + ih)
  ctx.lineTo(xAt(0), padT + ih)
  ctx.closePath()
  ctx.fillStyle = paint
  ctx.fill()

  ctx.beginPath()
  smoothSpecPath(ctx, pk.map((val, i): [number, number] => [xAt(i), yAt(val)]))
  ctx.strokeStyle = withAlpha(accent, 0.24)
  ctx.lineWidth = 1
  ctx.stroke()

  ctx.beginPath()
  smoothSpecPath(ctx, v.map((val, i): [number, number] => [xAt(i), yAt(val)]))
  ctx.strokeStyle = withAlpha(accent, 0.95)
  ctx.lineWidth = 1.8
  ctx.stroke()
}

watch(
  viewMode,
  (mode) => {
    if (mode === 'now') nextTick(startSpectrum)
    else stopSpectrum()
  },
  { immediate: true },
)
</script>

<template>
  <div
    class="app"
    :class="{ 'drop-library': dropZone === 'library', 'drop-player': dropZone === 'player' }"
    :style="appStyle"
  >
    <div class="wallpaper" />

    <div v-if="playError" class="toast" @click="playError = ''">播放失败：{{ playErrorText }}</div>
    <header class="topbar">
      <span class="brand">清风明月</span>
      <div class="search">
        <input
          ref="searchInput"
          v-model="query"
          type="text"
          placeholder="搜索歌名、歌手、专辑或格式，空格分隔多个条件"
          @keydown.enter="playFirstMatch"
        />
        <button v-if="query" class="search-clear" title="清空" @click="query = ''">×</button>
        <button class="search-go" title="搜索（等同回车）" @click="playFirstMatch">
          <Icon name="search" :size="16" />
        </button>
      </div>
      <div class="top-actions">
        <button
          class="ghost theme-btn"
          :title="player.theme === 'light' ? '切换深色' : '切换浅色'"
          @click="player.toggleTheme()"
        >
          <Icon :name="player.theme === 'light' ? 'moon' : 'sun'" :size="18" />
        </button>
      </div>
    </header>

    <nav class="sidebar">
      <div v-for="group in nav" :key="group.key" class="group">
        <button
          class="nav-item level1"
          :class="{ active: active === group.key }"
          @click="toggleGroup(group.key)"
        >
          <Icon :name="group.icon" :size="18" />
          <span class="label">{{ group.label }}</span>
          <span v-if="group.items.length" class="chev" :class="{ open: expanded[group.key] }">›</span>
        </button>
        <div v-if="group.items.length && expanded[group.key]" class="children">
          <button
            v-for="item in group.items"
            :key="item.key"
            class="nav-item level2"
            :class="{ active: active === `${group.key}/${item.key}` }"
            @click="selectItem(group.key, item.key)"
          >
            <span class="label">{{ item.label }}</span>
            <span v-if="item.key === 'mine' && favoriteCount" class="badge">{{ favoriteCount }}</span>
            <span v-else-if="item.key === 'playlist' && playlistIds.length" class="badge">{{ playlistIds.length }}</span>
            <span v-else-if="item.key === 'recent' && recentIds.length" class="badge">{{ recentIds.length }}</span>
          </button>
          <!-- 收藏下面挂用户自建的收藏夹；没有就只留"新建收藏"一条 -->
          <template v-if="group.key === 'fav'">
            <button
              v-for="c in collections"
              :key="`c${c.id}`"
              class="nav-item level2"
              :class="{ active: active === `fav/c${c.id}` }"
              :title="c.name"
              @click="selectItem('fav', `c${c.id}`)"
            >
              <span class="label">{{ c.name }}</span>
              <span v-if="c.count" class="badge">{{ c.count }}</span>
            </button>
            <button class="nav-item level2 add-collect" title="新建一个收藏夹" @click="openCollectBox()">
              <span class="label">＋ 新建收藏</span>
            </button>
          </template>
        </div>
      </div>
    </nav>

    <div class="gap" title="拖动调整宽度" @pointerdown="startResize($event, 'side')">
      <span class="grip" />
    </div>

    <main class="content" :class="{ 'now-mode': viewMode === 'now' }">
      <div class="content-head">
        <h1>{{ viewTitle }}</h1>
        <span v-if="headCount" class="dim">{{ headCount }}</span>
        <template v-if="sel.length">
          <span class="sel-count">已选 {{ sel.length }} 首</span>
          <button v-if="isPlaylistView" class="ghost pill" @click="removeFromPlaylist(sel)">移出列表</button>
          <button
            v-else-if="isCollectionView"
            class="ghost pill"
            @click="removeFromCollection(indicesToIds(sel))"
          >
            移出收藏
          </button>
          <button class="ghost pill" @click="addSelectionToCollection">加入收藏</button>
          <button class="ghost pill" @click="clearSel">取消选择</button>        </template>
        <div v-if="viewMode === 'now'" class="spec-pick" @pointerdown.stop>
          <button
            ref="specPickBtn"
            class="ghost pill spec-pick-btn"
            :title="`当前频谱：${specStyle.name}　点开换一款`"
            @click="toggleSpecPick"
          >
            <svg class="spec-pick-icon" viewBox="0 0 16 16" aria-hidden="true">
              <rect x="1.6" y="8.6" width="2.6" height="5.6" rx="1.1" />
              <rect x="6.7" y="4.4" width="2.6" height="9.8" rx="1.1" />
              <rect x="11.8" y="6.8" width="2.6" height="7.4" rx="1.1" />
            </svg>
            <span>{{ specStyle.name }}</span>
            <span class="spec-pick-caret" :class="{ open: specPickOpen }">▾</span>
          </button>
          <Teleport to="body">
            <div
              v-if="specPickOpen"
              class="spec-pick-pop"
              :style="{ top: specPickPos.top, right: specPickPos.right }"
              @pointerdown.stop
            >
              <div class="spec-pick-label">自选</div>
              <div class="spec-pick-list">
                <button
                  v-for="s in specMain"
                  :key="s.id"
                  class="eq-chip"
                  :class="{ on: s.id === specStyleId }"
                  :title="s.note"
                  @click="chooseSpec(s.id)"
                >
                  {{ s.name }}
                </button>
              </div>
              <div class="spec-pick-label">更多</div>
              <div class="spec-pick-list">
                <button
                  v-for="s in specMoreList"
                  :key="s.id"
                  class="eq-chip"
                  :class="{ on: s.id === specStyleId }"
                  :title="s.note"
                  @click="chooseSpec(s.id)"
                >
                  {{ s.name }}
                </button>
              </div>
            </div>
          </Teleport>
        </div>
        <button
          v-if="isCollectionView && activeCollection"
          class="ghost pill"
          title="删掉这个收藏夹（曲子只是从这里移出，曲库不动）"
          @click="askDeleteCollection"
        >
          删除收藏
        </button>
        <button
          v-if="isPlaylistView && playlistIds.length"
          class="ghost pill"
          title="只清空这个列表，曲库不动"
          @click="clearPlaylist"
        >
          清空列表
        </button>
        <button
          v-if="viewMode === 'albums' && picked?.kind === 'album'"
          class="ghost pill"
          title="把这张专辑从曲库里清除（只删索引）"
          @click="askClearGroup('album', picked.value)"
        >
          清除专辑
        </button>
        <button
          v-if="viewMode === 'albums' && albumGroups.length"
          class="ghost pill"
          @click="askClearAll('albums')"
        >
          清除全部专辑
        </button>
        <button
          v-if="viewMode === 'artists' && picked?.kind === 'artist'"
          class="ghost pill"
          title="把这位歌手的曲目从曲库里清除（只删索引）"
          @click="askClearGroup('artist', picked.value)"
        >
          清除歌手
        </button>
        <button
          v-if="viewMode === 'artists' && artistGroups.length"
          class="ghost pill"
          @click="askClearAll('artists')"
        >
          清除全部歌手
        </button>
        <button
          v-if="viewMode === 'roots' && picked?.kind === 'root'"
          class="ghost pill"
          title="把这个目录从曲库里清除（只删索引）"
          @click="askClearGroup('root', picked.value)"
        >
          清除目录
        </button>
        <button
          v-if="viewMode === 'roots' && rootGroups.length"
          class="ghost pill"
          @click="askClearAll('roots')"
        >
          清除全部目录
        </button>
        <button
          v-if="viewMode === 'tracks'"
          class="ghost pill"
          :class="{ on: fmtFilter.length > 0 || fmtOpen }"
          @click="fmtOpen = !fmtOpen"
        >
          音乐格式<span v-if="fmtFilter.length" class="pill-num">{{ fmtFilter.length }}</span>
        </button>
        <button
          v-if="canScan && !sel.length && (active === 'music/all' || viewMode === 'roots')"
          class="ghost pill"
          @click="addFiles"
        >
          添加文件
        </button>
        <button
          v-if="canScan && !sel.length && (active === 'music/all' || viewMode === 'roots')"
          class="ghost pill"
          @click="addFolder"
        >
          添加目录
        </button>
      </div>

      <div v-if="fmtOpen && showTracks" class="fmt-bar">
        <button class="chip" :class="{ on: !fmtFilter.length }" @click="fmtFilter = []">全部</button>
        <button
          v-for="f in allFormats"
          :key="f"
          class="chip"
          :class="{ on: fmtFilter.includes(f) }"
          @click="toggleFormat(f)"
        >
          {{ f }}<span class="chip-num">{{ formatCount[f] }}</span>
        </button>
        <span v-if="!allFormats.length" class="dim">曲库里还没有格式可筛</span>
      </div>

      <div v-if="drill" class="crumb">
        <button class="link" @click="drill = null">‹ 返回</button>
        <span class="dim">{{ drillLabel }}</span>
      </div>

      <template v-if="showTracks">
        <div class="tracks" :style="colStyle">
          <div class="track-header">
            <span class="col-index">序号</span>
            <span class="col-title s-th" @click="sortBy('title')">
              标题<i class="sort-mark">{{ sortMark('title') }}</i>
              <span class="col-grip" title="拖动调整宽度" @pointerdown="startColResize($event, 'title')" />
            </span>
            <span class="col-artist s-th" @click="sortBy('artist')">
              歌手<i class="sort-mark">{{ sortMark('artist') }}</i>
              <span class="col-grip" title="拖动调整宽度" @pointerdown="startColResize($event, 'artist')" />
            </span>
            <span class="col-album s-th" @click="sortBy('album')">
              专辑<i class="sort-mark">{{ sortMark('album') }}</i>
              <span class="col-grip" title="拖动调整宽度" @pointerdown="startColResize($event, 'album')" />
            </span>
            <span class="col-format s-th" @click="sortBy('format')">
              格式<i class="sort-mark">{{ sortMark('format') }}</i>
              <span class="col-grip" title="拖动调整宽度" @pointerdown="startColResize($event, 'format')" />
            </span>
            <span class="col-time s-th" @click="sortBy('duration')">
              时长<i class="sort-mark">{{ sortMark('duration') }}</i>
              <span class="col-grip" title="拖动调整宽度" @pointerdown="startColResize($event, 'duration')" />
            </span>
          </div>
          <div class="track-list">
            <div
              v-for="(row, n) in visibleTracks"
              :key="`${row.t.id}-${row.t.cueStartMs ?? 0}`"
              class="track-row"
              :class="{
                current: player.currentIndex === row.i,
                selected: sel.includes(row.i),
                grabable: isCollectionView,
              }"
              :draggable="isCollectionView"
              @dragstart="onRowDragStart($event, row.t)"
              @dragover="onRowDragOver($event)"
              @drop="onRowDrop($event, row.t)"
              @dragend="onRowDragEnd"
              @click="selectRow(row.i, $event)"
              @dblclick="playFromList(row.i)"
              @contextmenu.prevent="openTrackMenu($event, row.i)"
            >
              <span class="col-index dim">{{ n + 1 }}</span>
              <span class="col-title">
                <span class="title-text">{{ row.t.title }}</span>
                <button
                  class="heart"
                  :class="{ on: row.t.favorite }"
                  :title="row.t.favorite ? '取消收藏' : '收藏'"
                  @click.stop="toggleFavorite(row.t)"
                >
                  <Icon :name="row.t.favorite ? 'heart-filled' : 'heart'" :size="13" />
                </button>
                <button
                  v-if="isPlaylistView"
                  class="row-act"
                  title="从播放列表移出（曲库不变）"
                  @click.stop="removeFromPlaylist([row.i])"
                >
                  ×
                </button>
                <button
                  v-else
                  class="row-act"
                  title="加入播放列表"
                  @click.stop="addToPlaylist([row.i])"
                >
                  ＋
                </button>
              </span>
              <span class="col-artist dim">{{ row.t.artist }}</span>
              <span class="col-album dim">{{ row.t.album }}</span>
              <span class="col-format dim">{{ row.t.format }}</span>
              <span class="col-time dim">{{ fmt(row.t.durationMs) }}</span>
            </div>
            <div v-if="!visibleTracks.length" class="empty-tip">
              {{
                query
                  ? `没有匹配「${query}」的曲目`
                  : isPlaylistView
                    ? '播放列表还是空的：到曲库视图里把歌加进来（行尾 ＋ 或右键）'
                    : isCollectionView
                      ? '这个收藏还是空的：到曲库视图里选好歌，点「加入收藏」'
                      : active === 'fav/mine'
                      ? '还没有收藏，点歌名后面的空心红心即可收藏'
                      : '这里还没有曲目'
              }}
            </div>
          </div>
        </div>
      </template>

      <template v-else-if="viewMode === 'albums'">
        <div class="group-header"><span>专辑</span><span>歌手</span><span>首数</span><span>时长</span></div>
        <div
          v-for="g in albumGroups"
          :key="g.name"
          class="group-row"
          :class="{ selected: picked?.kind === 'album' && picked.value === g.name }"
          @click="pickGroup('album', g.name)"
          @dblclick="openAlbum(g.name)"
          @contextmenu.prevent="openGroupMenu($event, 'album', g.name)"
          title="双击进入这张专辑，右键可清除"
        >
          <span class="g-name">{{ g.name }}</span>
          <span class="dim">{{ g.artist }}</span>
          <span class="dim">{{ g.count }}</span>
          <span class="dim">{{ fmt(g.ms) }}</span>
        </div>
        <div v-if="!albumGroups.length" class="empty-tip">曲库还是空的，先添加目录或拖一个文件夹进来</div>
      </template>

      <template v-else-if="viewMode === 'artists'">
        <div class="group-header artist"><span>歌手</span><span>首数</span><span>时长</span></div>
        <div
          v-for="g in artistGroups"
          :key="g.name"
          class="group-row artist"
          :class="{ selected: picked?.kind === 'artist' && picked.value === g.name }"
          @click="pickGroup('artist', g.name)"
          @dblclick="openArtist(g.name)"
          @contextmenu.prevent="openGroupMenu($event, 'artist', g.name)"
          title="双击进入这位歌手的曲目，右键可清除"
        >
          <span class="g-name">{{ g.name }}</span>
          <span class="dim">{{ g.count }}</span>
          <span class="dim">{{ fmt(g.ms) }}</span>
        </div>
        <div v-if="!artistGroups.length" class="empty-tip">曲库还是空的，先添加目录或拖一个文件夹进来</div>
      </template>

      <template v-else-if="viewMode === 'roots'">
        <div class="group-header root"><span>目录</span><span>位置</span><span>首数</span></div>
        <div
          v-for="g in rootGroups"
          :key="g.path"
          class="group-row root"
          :class="{ selected: picked?.kind === 'root' && picked.value === g.path }"
          @click="pickGroup('root', g.path)"
          @dblclick="openRoot(g.path)"
          @contextmenu.prevent="openGroupMenu($event, 'root', g.path)"
          title="双击进入这个目录，右键可清除"
        >
          <span class="g-name" :title="g.path">{{ g.name }}</span>
          <span class="dim">{{ isNetRoot(g.path) ? '网络' : '本地' }}</span>
          <span class="dim">{{ g.count }}</span>
        </div>
        <div v-if="!rootGroups.length" class="empty-tip">
          {{
            active === 'music/nas'
              ? '还没有网络位置。把 NAS 上的目录拖进来（或用「添加目录」选它）就会出现在这里'
              : '还没有本地目录。用「添加目录」挑一个，或者把文件夹拖进窗口左侧'
          }}
        </div>
      </template>

      <div v-else-if="viewMode === 'now'" class="now-view">
        <div class="now-top">
          <div class="now-cover">
            <img v-if="currentCover" :src="currentCover" alt="专辑封面" />
            <span v-else class="dim">无封面</span>
          </div>
          <div class="now-meta">
            <h2>{{ player.current?.title ?? '未在播放' }}</h2>
            <p class="dim">
              {{ player.current ? `${player.current.artist} · ${player.current.album} · ${player.current.format}` : '选一首歌开始' }}
            </p>
            <p class="dim">{{ player.playing ? '正在播放' : '已暂停' }} · {{ fmt(player.positionMs) }} / {{ fmt(player.duration) }}</p>
          </div>
        </div>
        <div class="now-spec">
          <canvas v-if="specStyle.engine === 'canvas'" ref="specCanvas" class="spec-canvas" />
          <FFTVisualizer
            v-else
            ref="specLib"
            class="spec-lib"
            :class="{ 'spec-fade': specFade }"
            v-bind="specLibProps"
          />
          <p v-if="!player.current" class="dim spec-hint">选一首歌开始，频谱会在这里跳动</p>
        </div>
      </div>

      <div v-else-if="viewMode === 'inspect'" class="tool-view">
        <section class="set-card">
          <div class="set-head">
            <h2>要看的文件</h2>
            <span class="dim">读容器规格、量各频段能量、出全曲频谱图；同一个文件只算一次</span>
          </div>
          <div class="tool-row">
            <button class="ghost pill" @click="pickInspectFile">选择文件</button>
            <span class="dim tool-path" :title="inspectPath">
              {{ inspectPath ? basename(inspectPath) : '还没选文件' }}
            </span>
          </div>
          <div v-if="inspectBusy" class="tool-row">
            <span class="dim">正在解码测量…（整轨母带会多等几秒）</span>
          </div>
          <p v-if="inspectError" class="dim tool-note">分析失败：{{ inspectError }}</p>
        </section>

        <section v-if="inspectReport" class="set-card">
          <div class="set-head">
            <h2>结论</h2>
            <span class="dim">{{ inspectReport.cached ? '这份是缓存结果' : '刚算出来的' }}</span>
          </div>
          <div class="inspect-verdict" :class="`t-${inspectReport.tone}`">
            <strong>{{ inspectReport.verdict }}</strong>
            <span>{{ inspectReport.note }}</span>
          </div>
          <div class="inspect-grid">
            <div><span class="dim">格式</span><b>{{ inspectReport.format }}</b></div>
            <div><span class="dim">采样率</span><b>{{ (inspectReport.sampleRate / 1000).toFixed(1) }} kHz</b></div>
            <div><span class="dim">位深</span><b>{{ inspectReport.bits }} bit</b></div>
            <div><span class="dim">声道</span><b>{{ inspectReport.channels }}</b></div>
            <div><span class="dim">时长</span><b>{{ fmtDuration(inspectReport.durationMs) }}</b></div>
            <div><span class="dim">大小</span><b>{{ fmtSize(inspectReport.sizeBytes) }}</b></div>
            <div><span class="dim">码率</span><b>{{ inspectReport.bitrateKbps }} kb/s</b></div>
          </div>
          <div class="inspect-probes">
            <div>
              <span class="dim">内容上限</span>
              <b v-if="inspectReport.edgeHz">≈ {{ (inspectReport.edgeHz / 1000).toFixed(1) }} kHz</b>
              <b v-else>高频全空</b>
            </div>
            <div class="inspect-probe-list">
              <span
                v-for="p in inspectReport.probes"
                :key="p.hz"
                class="inspect-probe"
                :class="{ on: p.db > (inspectReport.lineDb ?? -86) }"
              >
                {{ (p.hz / 1000).toFixed(1) }}k · {{ p.db.toFixed(1) }}dB
              </span>
            </div>
          </div>
          <p class="dim tool-note">
            判定口径：在 22.05k / 44.1k / 48k / 60k / 80k 几个点上量全曲能量，判定线压在这首曲子整体电平以下 70dB，轻重不同的曲子用的是同一把尺子。亮着的点就是"这一段还有东西"，最高那个亮点的频率就是内容上限。位深和体积只看容器，不看内容。
          </p>
          <div v-if="inspectReport.spectrum" class="inspect-spec">
            <div class="inspect-spec-bar">
              <span class="dim">纵轴</span>
              <button class="ghost pill" :class="{ on: inspectFixed }" @click="setInspectScale(true)">
                统一 99kHz
              </button>
              <button class="ghost pill" :class="{ on: !inspectFixed }" @click="setInspectScale(false)">
                贴内容上限
              </button>
              <span class="dim">
                {{
                  inspectFixed
                    ? '不管这个文件装得下多少，所有图同一把尺子，适合跨文件比'
                    : `画到内容上限 ${((inspectReport.edgeHz || 24000) / 1000).toFixed(1)}kHz 上方一点，细节铺满整张图`
                }}
              </span>
            </div>
            <img :src="inspectReport.spectrum" alt="全曲频谱图" />
            <p class="dim inspect-spec-note">
              横轴是全曲时间，纵轴是频率，越亮代表能量越大。上面那片黑就是"这里没东西"——CD 升采样的文件在 22kHz 上方是一条刀切的直线。
            </p>
          </div>
          <div class="tool-row">
            <button class="ghost pill" :disabled="inspectSaving" @click="saveSpectrum">
              {{ inspectSaving ? '正在保存…' : '保存频谱图' }}
            </button>
            <button class="ghost pill" :disabled="inspectSaving" @click="saveData">
              保存数据 txt
            </button>
            <button class="ghost pill" @click="runInspect">重新分析</button>
            <button class="ghost pill" @click="clearInspectCache">清空自检缓存</button>
          </div>
        </section>

        <section class="set-card">
          <div class="set-head">
            <h2>曲库分堆</h2>
            <span class="dim">
              扫一遍目录，只挑容器装得下 48k 以上的文件；每首抽 3 段共 45 秒，只看 22.05k 上面还有没有东西
            </span>
          </div>
          <div class="tool-row">
            <button class="ghost pill" :disabled="sweepBusy" @click="startSweep()">
              {{ sweepBusy ? '扫描中…' : '扫描曲库' }}
            </button>
            <button class="ghost pill" :disabled="sweepBusy" @click="pickSweepDir">换个目录</button>
            <span v-if="sweepBusy" class="dim">
              {{ sweepStage }} {{ sweepSeen }}/{{ sweepTotal }}
              <template v-if="sweepName"> · {{ sweepName }}</template>
            </span>
            <span v-else-if="sweepRows.length" class="dim">
              候选 {{ sweepRows.length }} 首：真有料 {{ realRows.length }}，CD 升采样 {{ upRows.length }}
            </span>
          </div>
          <div v-if="sweepRows.length" class="sweep-box">
            <div class="sweep-col">
              <h3>真有料 <span class="dim">{{ realRows.length }}</span></h3>
              <p v-if="!realRows.length" class="dim sweep-empty">这一堆是空的</p>
              <button v-for="r in realRows" :key="r.path" class="sweep-row" @click="openSweepRow(r)">
                <b>{{ r.name }}</b>
                <span class="dim">
                  {{ r.format }} · {{ (r.sampleRate / 1000).toFixed(1) }}kHz/{{ r.bits }}bit · 上限
                  {{ r.edgeHz ? `${(r.edgeHz / 1000).toFixed(1)}kHz` : '—' }}
                </span>
              </button>
            </div>
            <div class="sweep-col">
              <h3>CD 升采样 <span class="dim">{{ upRows.length }}</span></h3>
              <p v-if="!upRows.length" class="dim sweep-empty">这一堆是空的</p>
              <button v-for="r in upRows" :key="r.path" class="sweep-row" @click="openSweepRow(r)">
                <b>{{ r.name }}</b>
                <span class="dim">
                  {{ r.format }} · {{ (r.sampleRate / 1000).toFixed(1) }}kHz/{{ r.bits }}bit ·
                  22.05k 以上是空的
                </span>
              </button>
            </div>
          </div>
          <div v-if="sweepRows.length" class="tool-row">
            <button class="ghost pill" @click="exportSweep">导出 CSV</button>
            <span class="dim">表里带"分类"列，Excel 双击打开就是中文，点任意一行能进单曲复核</span>
          </div>
        </section>
      </div>

      <div v-else-if="viewMode === 'convert'" class="tool-view">
        <section class="set-card">
          <div class="set-head">
            <h2>要转的文件</h2>
            <span class="dim">可以一次挑多个；不会覆盖原文件，同名自动加 -1、-2</span>
          </div>
          <div class="tool-row">
            <button class="ghost pill" @click="pickConvertFiles">选择文件</button>
            <span class="dim">{{ convertFiles.length ? `已选 ${convertFiles.length} 个` : '还没选文件' }}</span>
          </div>
          <div v-if="convertFiles.length" class="file-list">
            <div v-for="(f, i) in convertFiles" :key="f" class="file-row" :title="f">
              <span class="file-name">{{ basename(f) }}</span>
              <button class="ghost pill tiny" title="去掉这个文件" @click="dropConvertFile(i)">×</button>
            </div>
          </div>
        </section>

        <section class="set-card">
          <div class="set-head">
            <h2>输出</h2>
            <span class="dim">格式里没有 AAC、WMA：那两样有专利池，不碰</span>
          </div>
          <div class="tool-row">
            <span class="set-label">格式</span>
            <div class="skin-chips">
              <button
                v-for="t in CONVERT_TARGETS"
                :key="t.id"
                class="skin-chip"
                :class="{ on: convertTarget === t.id }"
                @click="convertTarget = t.id"
              >
                {{ t.label }}
              </button>
            </div>
          </div>
          <div class="tool-row">
            <span class="set-label">目录</span>
            <span class="dim tool-path" :title="convertOut">{{ convertOut || '还没选输出目录' }}</span>
            <button class="ghost pill" @click="chooseConvertOut">选目录</button>
          </div>
          <div class="tool-row">
            <button class="ghost pill" :disabled="!convertFiles.length || !convertOut" @click="startConvert">
              加入队列
            </button>
            <span class="dim">转好的文件落在你选的目录，进度在「任务中心」看，随时能取消</span>
          </div>
        </section>
      </div>

      <div v-else-if="viewMode === 'cd'" class="tool-view">
        <section class="set-card">
          <div class="set-head">
            <h2>光驱</h2>
            <span class="dim">放好音频 CD 后点重新扫描；能识别盘片不代表能抓轨，看下面那行</span>
          </div>
          <div class="tool-row">
            <button class="ghost pill" @click="scanCd">{{ cdScanning ? '正在扫描…' : '重新扫描' }}</button>
            <span class="dim">
              {{ cdDrives.length ? `发现 ${cdDrives.length} 张音频 CD` : '暂未发现音频 CD' }}
            </span>
          </div>
          <p v-if="cdDrives.length && !cdCanRead" class="dim tool-note">
            当前这份 ffmpeg 构建不带 CD 读取（libcdio），能认出盘片但抓不了轨。换一份带 libcdio 的 ffmpeg 就能正常抓。
          </p>
          <p v-if="!cdDrives.length" class="empty-tip">没有检测到音频 CD：确认光盘已放进光驱，然后点重新扫描</p>
          <div v-for="d in cdDrives" :key="d.letter" class="cd-drive">
            <div class="cd-head">
              <strong>{{ d.label }}</strong>
              <span class="dim">{{ d.tracks.length }} 轨</span>
              <button class="ghost pill tiny" @click="pickAllCd(d)">全选</button>
              <span v-if="cdLetter === d.letter" class="dim">已选 {{ cdPicked.length }} 轨</span>
            </div>
            <div class="cd-tracks">
              <button
                v-for="(tk, i) in d.tracks"
                :key="tk"
                class="cd-track"
                :class="{ on: cdLetter === d.letter && cdPicked.includes(i) }"
                @click="toggleCdTrack(d.letter, i)"
              >
                {{ tk.replace(/\.cda$/i, '') }}
              </button>
            </div>
          </div>
        </section>

        <section v-if="cdDrives.length" class="set-card">
          <div class="set-head">
            <h2>抓轨设置</h2>
            <span class="dim">按选中的轨道逐轨导出</span>
          </div>
          <div class="tool-row">
            <span class="set-label">格式</span>
            <div class="skin-chips">
              <button
                v-for="t in CONVERT_TARGETS"
                :key="t.id"
                class="skin-chip"
                :class="{ on: cdTarget === t.id }"
                @click="cdTarget = t.id"
              >
                {{ t.label }}
              </button>
            </div>
          </div>
          <div class="tool-row">
            <span class="set-label">目录</span>
            <span class="dim tool-path" :title="cdOut">{{ cdOut || '还没选输出目录' }}</span>
            <button class="ghost pill" @click="chooseCdOut">选目录</button>
          </div>
          <div class="tool-row">
            <button
              class="ghost pill"
              :disabled="!cdLetter || !cdPicked.length || !cdOut || !cdCanRead"
              @click="startRip"
            >
              开始抓轨
            </button>
            <span class="dim">轨道序号按盘上的 TrackXX.cda 顺序，抓出来也是这个名字</span>
          </div>
        </section>
      </div>

      <div v-else-if="viewMode === 'tasks'" class="tool-view">
        <section class="set-card">
          <div class="set-head">
            <h2>任务中心</h2>
            <span class="dim">任务只活在本次运行里，重启就清空；转好的文件已经落在你选的目录</span>
          </div>
          <div class="tool-row">
            <button class="ghost pill" @click="clearFinishedJobs">清理已结束</button>
            <span class="dim">{{ jobs.length ? `共 ${jobs.length} 条` : '还没有任务' }}</span>
          </div>
          <div v-if="!jobs.length" class="empty-tip">
            还没有任务：去「格式转换」或「CD 与抓轨」发起一个，进度会在这里实时跳
          </div>
          <div v-for="j in jobs" :key="j.id" class="job-row">
            <span class="job-kind">{{ j.kind === 'cd' ? '抓轨' : '转换' }}</span>
            <span class="job-name" :title="j.name">{{ j.name }}</span>
            <span class="job-bar">
              <i :style="{ width: `${Math.round(Math.max(0, j.progress) * 100)}%` }" />
            </span>
            <span class="job-state" :class="j.state">{{ jobStateText(j) }}</span>
            <button
              v-if="j.state === 'queued' || j.state === 'running'"
              class="ghost pill tiny"
              @click="cancelJob(j.id)"
            >
              取消
            </button>
            <span v-else class="dim job-note" :title="j.note">{{ j.note }}</span>
          </div>
        </section>
      </div>

      <div v-else-if="viewMode === 'settings'" class="settings-view">
        <section class="set-card">
          <div class="set-head">
            <h2>主题</h2>
            <span class="dim">浅色、深色各 5 款配色，点哪款就用哪款</span>
          </div>
          <div v-for="group in themeGroups" :key="group.mode" class="skin-row">
            <span class="set-label">{{ group.mode === 'light' ? '浅色' : '深色' }}</span>
            <div class="skin-chips">
              <button
                v-for="skin in group.list"
                :key="skin.id"
                class="skin-chip"
                :class="{ on: player.theme === group.mode && player.palette[group.mode] === skin.id }"
                :title="skin.name"
                @click="player.useSkin(group.mode, skin.id)"
              >
                <span class="skin-dots">
                  <i :style="{ background: skin.sw[0] }" />
                  <i :style="{ background: skin.sw[1] }" />
                  <i :style="{ background: skin.sw[2] }" />
                </span>
                {{ skin.name }}
              </button>
            </div>
          </div>
          <div class="skin-row">
            <span class="set-label">背景</span>
            <div class="skin-chips">
              <button
                v-for="tone in bgTones"
                :key="tone.id"
                class="skin-chip"
                :class="{ on: player.bgTone === tone.id }"
                :title="tone.hint"
                @click="player.setBgTone(tone.id)"
              >
                <span class="skin-dots">
                  <i :style="{ background: tone.sw[0] }" />
                  <i :style="{ background: tone.sw[1] }" />
                  <i :style="{ background: tone.sw[2] }" />
                </span>
                {{ tone.name }}
              </button>
            </div>
          </div>
          <p class="set-note dim">
            背景只调面板的实心程度和壁纸的明暗，跟上面选的配色不是一回事：浅一点壁纸更跳、深一点面板更实，
            浅色深色两套里都能用，默认「中」。
          </p>
        </section>

        <section class="set-card">
          <div class="set-head">
            <h2>壁纸</h2>
            <span class="dim">主题会自己配一张合适的；不想用它挑的，点下面任意一张就能换，两种模式通用</span>
          </div>
          <div class="wall-modes">
            <button
              class="ghost pill"
              :class="{ on: player.wallpaper === 'auto' }"
              @click="player.setWallpaper('auto')"
            >
              跟随主题
            </button>
            <button
              class="ghost pill"
              :class="{ on: player.wallpaper === 'blob' }"
              @click="player.setWallpaper('blob')"
            >
              主题色团
            </button>
          </div>
          <div v-for="g in wallGroups" :key="g.mode" class="skin-row">
            <span class="set-label">{{ g.mode === 'light' ? '适合浅色' : '适合深色' }}</span>
            <div class="wall-thumbs">
              <button
                v-for="w in g.list"
                :key="w.id"
                class="wall-thumb"
                :class="{ on: player.wallpaper === w.id }"
                :title="w.name"
                @click="player.setWallpaper(w.id)"
              >
                <img :src="wallpaperUrl(w.id)" :alt="w.name" loading="lazy" />
              </button>
            </div>
          </div>
        </section>

        <section class="set-card">
          <div class="set-head">
            <h2>频谱</h2>
            <span class="dim">「正在播放」页下方那张图；颜色一律跟着当前主题走，不单独选明暗</span>
          </div>
          <div class="eq-chips">
            <button
              v-for="s in specMain"
              :key="s.id"
              class="eq-chip"
              :class="{ on: s.id === specStyleId }"
              :title="s.note"
              @click="setSpecStyle(s.id)"
            >
              {{ s.name }}
            </button>
          </div>
          <p class="set-note dim">{{ specStyle.note }}。</p>
          <div class="spec-more">
            <button class="ghost pill" :class="{ on: specMore }" @click="specMore = !specMore">
              更多样式（{{ specMoreList.length }}）
            </button>
            <div v-if="specMore" class="eq-chips spec-more-chips">
              <button
                v-for="s in specMoreList"
                :key="s.id"
                class="eq-chip"
                :class="{ on: s.id === specStyleId }"
                :title="s.note"
                @click="setSpecStyle(s.id)"
              >
                {{ s.name }}
              </button>
            </div>
          </div>
        </section>

        <section class="set-card">
          <div class="set-head">
            <h2>均衡器</h2>
            <span class="dim">十段定点，点一下立刻生效，下次启动沿用上次的选择</span>
          </div>
          <div class="eq-chips">
            <button
              v-for="p in eqList"
              :key="p.id"
              class="eq-chip"
              :class="{ on: p.id === eqId }"
              :title="p.note"
              @click="chooseEq(p.id)"
            >
              {{ p.name }}
            </button>
            <button
              class="eq-chip"
              :class="{ on: eqId === 'custom' }"
              title="十段自己拖，拖完就是一套自己的预设"
              @click="chooseEq('custom')"
            >
              自定义
            </button>
          </div>

          <div class="eq-sliders" :class="{ live: eqId === 'custom' }">
            <div v-for="(g, i) in customGains" :key="i" class="eq-fader">
              <span class="eq-db">{{ g > 0 ? '+' : '' }}{{ g.toFixed(1) }}</span>
              <div
                class="eq-rail"
                role="slider"
                tabindex="0"
                :aria-label="`${EQ_HZ_TEXT[i]} Hz`"
                :aria-valuenow="g"
                :aria-valuemin="-6"
                :aria-valuemax="6"
                :title="`${EQ_HZ_TEXT[i]} Hz · 双击归零`"
                @pointerdown.prevent="startFader(i, $event)"
                @pointermove="moveFader"
                @pointerup="endFader"
                @pointercancel="endFader"
                @wheel.prevent="onFaderWheel(i, $event)"
                @keydown="onFaderKey(i, $event)"
                @dblclick="applyFader(i, 0)"
              >
                <span class="eq-rail-line" />
                <span class="eq-rail-zero" />
                <span
                  class="eq-rail-fill"
                  :class="{ neg: g < 0 }"
                  :style="{ height: `${(Math.abs(g) / 12) * 100}%` }"
                />
                <span class="eq-knob" :style="{ bottom: `${((g + 6) / 12) * 100}%` }" />
              </div>
              <span class="eq-hz dim">{{ EQ_HZ_TEXT[i] }}</span>
            </div>
          </div>
          <div class="eq-custom-foot">
            <span class="dim">
              {{ eqId === 'custom' && customTouched ? '正在按这套推子出声，想回到预设就点上面任意一款' : '推子一动就切到自定义' }}
            </span>
            <span class="eq-custom-actions">
              <button class="ghost pill" :disabled="!customTouched" @click="resetCustomGains">归零</button>
            </span>
          </div>
          <p class="set-note dim">
            {{ eqId === 'custom' ? `自定义：${customGains.map((g) => (g > 0 ? '+' : '') + g.toFixed(1)).join(' / ')} dB（31 到 16k）` : activeEq ? `${activeEq.name}：${activeEq.note}` : '预设没读出来，重启一下程序试试' }}
          </p>
        </section>

        <section class="set-card">
          <div class="set-head">
            <h2>缓存</h2>
            <span class="dim">网络盘上的曲目会在本地留一份副本，下次播同一首直接读本地</span>
          </div>
          <div class="set-row">
            <span class="set-label">占用</span>
            <span class="set-val">
              {{ fmtBytes(cache.usedBytes) }} / {{ fmtBytes(cache.limitBytes) }}
              <span class="dim">
                （{{ cache.files }} 个文件<template v-if="cache.parts">，含 {{ cache.parts }} 个没拷完</template>）
              </span>
            </span>
          </div>
          <div class="set-row">
            <span class="set-label">位置</span>
            <span class="set-val set-path" :title="cache.dir">{{ cache.dir }}</span>
          </div>
          <div class="set-row">
            <span class="set-label">容量上限</span>
            <span class="set-val">
              <select v-model.number="cacheLimitMb" class="set-select" :disabled="cacheBusy" @change="applyCacheLimit">
                <option v-for="mb in limitChoices" :key="mb" :value="mb">{{ mb / 1024 }} GB</option>
              </select>
            </span>
          </div>
          <div class="set-row">
            <span class="set-label">操作</span>
            <span class="set-val set-actions">
              <button class="ghost pill" :disabled="cacheBusy" @click="changeCacheDir">更换位置…</button>
              <button class="ghost pill" :disabled="cacheBusy || !cache.files" @click="clearCache">清空缓存</button>
            </span>
          </div>
          <p class="set-note dim">
            网络盘上的曲目先拷到本地再播，本地盘直接读。单首 2GB 以内都会缓存，整轨母带也算在内；超过上限按最后访问时间从旧的删，一周没动过的副本启动时清掉，没拷完的残片超过 1 小时就删。正在播放的曲目不受影响。
          </p>
        </section>

        <section class="set-card">
          <div class="set-head">
            <h2>在线刮削</h2>
            <span class="dim">本地没有封面或歌词时联网补一份，只落在本地缓存，不改音乐文件</span>
          </div>
          <div class="set-row has-desc">
            <span class="set-label">封面</span>
            <div class="set-line">
              <div class="set-actions">
                <button class="ghost pill" @click="toggleOnlineCover">
                  {{ onlineCoverOn ? '联网补图：开' : '联网补图：关' }}
                </button>
              </div>
              <span class="dim set-desc">{{ onlineCoverOn ? '本地图缺了才去网上找，同一张专辑只找一次' : '只用内嵌图和同目录图片' }}</span>
            </div>
          </div>
          <div class="set-row has-desc">
            <span class="set-label">歌词</span>
            <div class="set-line">
              <div class="set-actions">
                <button class="ghost pill" @click="toggleOnlineLyrics">
                  {{ onlineLyricsOn ? '联网取词：开' : '联网取词：关' }}
                </button>
              </div>
              <span class="dim set-desc">{{ onlineLyricsOn ? '本地没词时按歌名歌手去找' : '只用内嵌歌词和同名 .lrc' }}</span>
            </div>
          </div>
          <div class="set-row has-desc">
            <span class="set-label">歌词偏移</span>
            <div class="set-line">
              <div class="set-actions">
                <input
                  class="set-num"
                  type="text"
                  inputmode="decimal"
                  :value="offsetDisplay"
                  @change="setLyricOffset(parseOffset(($event.target as HTMLInputElement).value))"
                />
                <button
                  v-if="player.current && currentOffsetMs !== lyricOffsetMs"
                  class="ghost pill"
                  @click="clearOffsetForCurrent"
                >
                  清对齐
                </button>
              </div>
              <span class="dim set-desc">秒:毫秒显示，负数让歌词早出现、正数让歌词晚出现；嫌麻烦就在播放时直接点正在唱的那行对齐一次，同专辑里用同一版词的曲目也跟着对齐。</span>
            </div>
          </div>
          <div class="set-row has-desc">
            <span class="set-label">整库刮削</span>
            <div class="set-line">
              <div class="set-actions">
                <button
                  class="ghost pill"
                  :disabled="!canScan || (!scrapeRunning && !player.queue.length)"
                  @click="scrapeLibrary"
                >
                  {{ scrapeRunning ? '停止' : '开始刮削' }}
                </button>
              </div>
              <span class="dim set-desc">
                <template v-if="scrapeRunning || scrapeDone">
                  {{ scrapeDone }} / {{ scrapeTotal }}，封面 {{ scrapeCovers }} 张、歌词 {{ scrapeLyrics }} 首
                </template>
                <template v-else>先把库里缺的部分补齐，跑一次以后就不用管了</template>
              </span>
            </div>
          </div>
          <div class="set-row has-desc">
            <span class="set-label">匹配方式</span>
            <div class="set-line">
              <div class="set-actions">
                <button class="ghost pill" @click="toggleCoverStrict">
                  {{ coverStrict ? '严格：歌手对不上就不给图' : '宽松：同名就取（可能配错）' }}
                </button>
              </div>
              <span class="dim set-desc">{{ coverStrict ? '歌手对不上的留空；歌手和专辑都空、歌名里也拆不出歌手的，直接不取图' : '同名就取，翻唱合集容易配到别人那张专辑' }}</span>
            </div>
          </div>
          <div class="set-row has-desc">
            <span class="set-label">封面缓存</span>
            <div class="set-line">
              <div class="set-actions">
                <button class="ghost pill" :disabled="!canScan" @click="clearCoverCache">清空封面缓存</button>
              </div>
              <span class="dim set-desc">图配错了或换了规则想重抓，先清掉这里</span>
            </div>
          </div>
          <p v-if="scrapeRunning" class="set-note dim">正在处理：{{ scrapeNow }}</p>
          <p class="set-note dim">
            先按专辑去重补封面、再逐首补歌词，每次请求之间至少隔半秒，整库第一遍大约要一个多小时，中途可以点停止；
            第二次跑有缓存和"没找到"的记录，几分钟就过完。封面存在 %LOCALAPPDATA%\MusicPlayer\covers，不写回音乐目录，
            也不改文件里的标签；没找到的专辑记一笔，三十天后才会再试（网络故障不算"没找到"，下次还会补）。
          </p>
        </section>

        <section class="set-card">
          <div class="set-head">
            <h2>关于</h2>
            <span class="dim">清风明月音乐播放器</span>
          </div>
          <div class="set-row">
            <span class="set-label">作者</span>
            <span class="set-val">{{ APP_AUTHOR }}</span>
          </div>
          <div class="set-row">
            <span class="set-label">版本</span>
            <span class="set-val">{{ APP_VERSION }}</span>
          </div>
          <div class="set-row">
            <span class="set-label">日期</span>
            <span class="set-val">{{ APP_DATE }}</span>
          </div>
        </section>

        <section class="set-card">
          <div class="set-head">
            <h2>感谢</h2>
            <span class="dim">这个播放器是站在这些项目肩膀上做出来的，排名不分先后</span>
          </div>
          <ul class="thanks">
            <li>
              <span class="th-name">FFmpeg</span>
              <span class="th-use dim">音频解码，LGPL，构建时静态链接</span>
              <span class="th-link dim">ffmpeg.org</span>
            </li>
            <li>
              <span class="th-name">spectrum-analyzer</span>
              <span class="th-use dim">「正在播放」页的频谱分析，MIT，作者 Philipp Schuster</span>
              <span class="th-link dim">github.com/phip1611/spectrum-analyzer</span>
            </li>
            <li>
              <span class="th-name">microfft</span>
              <span class="th-use dim">spectrum-analyzer 内部用的 FFT，MIT</span>
              <span class="th-link dim">crates.io/crates/microfft</span>
            </li>
            <li>
              <span class="th-name">fft-visualizer</span>
              <span class="th-use dim">「正在播放」页除「细柱」外的六款频谱样式，WebGL 渲染，MIT，作者 Wouter Vernaillen</span>
              <span class="th-link dim">github.com/harmonics-audio/fft-visualizer</span>
            </li>
            <li>
              <span class="th-name">biquad</span>
              <span class="th-use dim">均衡器的十段 IIR 滤波，MIT / Apache-2.0，作者 Emil Fresk</span>
              <span class="th-link dim">github.com/korken89/biquad-rs</span>
            </li>
            <li>
              <span class="th-name">lofty</span>
              <span class="th-use dim">音频标签与内嵌封面读取，MIT / Apache-2.0</span>
              <span class="th-link dim">crates.io/crates/lofty</span>
            </li>
            <li>
              <span class="th-name">cpal</span>
              <span class="th-use dim">音频输出设备，Apache-2.0</span>
              <span class="th-link dim">crates.io/crates/cpal</span>
            </li>
            <li>
              <span class="th-name">ringbuf</span>
              <span class="th-use dim">解码与输出之间的采样环形缓冲，MIT / Apache-2.0</span>
              <span class="th-link dim">crates.io/crates/ringbuf</span>
            </li>
            <li>
              <span class="th-name">rusqlite</span>
              <span class="th-use dim">本地曲库数据库，MIT</span>
              <span class="th-link dim">crates.io/crates/rusqlite</span>
            </li>
            <li>
              <span class="th-name">walkdir</span>
              <span class="th-use dim">目录递归扫描，Unlicense / MIT</span>
              <span class="th-link dim">crates.io/crates/walkdir</span>
            </li>
            <li>
              <span class="th-name">rayon</span>
              <span class="th-use dim">并行扫描与解析，MIT / Apache-2.0</span>
              <span class="th-link dim">crates.io/crates/rayon</span>
            </li>
            <li>
              <span class="th-name">encoding_rs</span>
              <span class="th-use dim">中文标签编码解码，Apache-2.0 / MIT / BSD-3-Clause</span>
              <span class="th-link dim">crates.io/crates/encoding_rs</span>
            </li>
            <li>
              <span class="th-name">serde</span>
              <span class="th-use dim">数据序列化，MIT / Apache-2.0</span>
              <span class="th-link dim">crates.io/crates/serde</span>
            </li>
            <li>
              <span class="th-name">ureq</span>
              <span class="th-use dim">HTTP 客户端，MIT / Apache-2.0</span>
              <span class="th-link dim">crates.io/crates/ureq</span>
            </li>
            <li>
              <span class="th-name">LRCLIB</span>
              <span class="th-use dim">开放同步歌词数据库，免费 API，源码 MIT</span>
              <span class="th-link dim">lrclib.net</span>
            </li>
            <li>
              <span class="th-name">MusicBrainz</span>
              <span class="th-use dim">开放音乐元数据库，核心数据 CC0、贡献内容 CC BY-NC-SA</span>
              <span class="th-link dim">musicbrainz.org</span>
            </li>
            <li>
              <span class="th-name">Cover Art Archive</span>
              <span class="th-use dim">专辑封面归档，MetaBrainz 维护，随 MusicBrainz 记录取用</span>
              <span class="th-link dim">coverartarchive.org</span>
            </li>
            <li>
              <span class="th-name">tauri-plugin-dialog</span>
              <span class="th-use dim">目录选择弹窗，Apache-2.0 / MIT</span>
              <span class="th-link dim">crates.io/crates/tauri-plugin-dialog</span>
            </li>
            <li>
              <span class="th-name">pinia</span>
              <span class="th-use dim">前端状态管理，MIT</span>
              <span class="th-link dim">npmjs.com/package/pinia</span>
            </li>
            <li>
              <span class="th-name">Tauri · Vue · Rust</span>
              <span class="th-use dim">外壳、界面与播放内核，MIT / Apache-2.0</span>
              <span class="th-link dim">tauri.app · vuejs.org · rust-lang.org</span>
            </li>
          </ul>
          <p class="set-note dim">
            界面、图标和壁纸都是本项目自己画的，只对上面这些第三方依赖标注出处；带专利池或授权不清的格式一律没有接进代码。
          </p>
        </section>
      </div>

      <div v-else class="soon">
        <p class="soon-title">{{ viewTitle }}</p>
        <p class="dim">这一项已经在菜单里占位，功能还没接上。</p>
      </div>
    </main>

    <div v-if="player.drawerOpen" class="gap" title="拖动调整宽度" @pointerdown="startResize($event, 'drawer')">
      <span class="grip" />
    </div>

    <aside class="drawer" :class="{ collapsed: !player.drawerOpen }">
      <div class="drawer-head">
        <Icon name="lyrics" :size="16" />
        <span class="head-title">正在播放</span>
        <button
          class="ghost small online"
          :title="scrapeOn ? '关闭在线刮削，封面和歌词都只用本地的' : '本地缺封面或歌词时联网补'"
          @click="toggleScrapeAll"
        >
          {{ scrapeOn ? '在线刮削 ✓' : '在线刮削 ✗' }}
        </button>
        <button
          class="ghost small toggle"
          :title="player.drawerOpen ? '收起歌词栏' : '展开歌词栏'"
          @click="player.drawerOpen = !player.drawerOpen"
        >
          <span v-if="player.drawerOpen">收起</span>
          <span v-else class="chevron">‹</span>
        </button>
      </div>
      <div class="cover">
        <img v-if="currentCover" :src="currentCover" alt="专辑封面" />
        <span v-else class="cover-empty dim">无封面</span>
      </div>
      <div class="drawer-title">{{ player.current?.title ?? '未在播放' }}</div>
      <div class="drawer-sub dim">{{ player.current ? `${player.current.artist} · ${player.current.album}` : '选一首歌开始' }}</div>
      <div ref="lyricBox" class="lyrics">
        <p v-if="lyricsNote" class="lyrics-note dim">{{ lyricsNote }}</p>
        <p
          v-for="(line, i) in lyricLines"
          :key="i"
          :data-line="i"
          :class="{ active: i === activeLyric }"
          title="唱到这一句时点它，整首就能对齐"
          @click="alignToLine(i)"
        >
          {{ line.text }}
        </p>
        <p v-if="!lyricLines.length && lyricsLoading" class="dim">正在联网找词…</p>
        <div v-else-if="!lyricLines.length && player.current" class="lyrics-empty">
          <p class="pure-music">纯音乐</p>
          <p class="pure-note dim">没有内嵌歌词，也没有同名 .lrc，多半是纯演奏</p>
        </div>
        <p v-else-if="!lyricLines.length" class="dim">歌词将在此滚动显示</p>
      </div>
    </aside>

    <footer class="playerbar">
      <div class="np">
        <div class="np-cover">
          <img v-if="currentCover" :src="currentCover" alt="" />
        </div>
        <div class="np-text">
          <div class="np-title">
            {{ player.current?.title ?? '未在播放' }}
            <span v-if="buffering" class="np-buffering">{{ currentIsRemote ? '正在读取网络盘…' : '解码中…' }}</span>
          </div>
          <div class="np-artist dim">{{ player.current?.artist ?? '—' }}</div>
        </div>
      </div>

      <div class="controls">
        <div class="buttons">
          <button class="ghost" title="上一首" @click="skip(-1)">
            <Icon name="prev" :size="16" />
          </button>
          <button class="play" :title="player.playing ? '暂停' : '播放'" @click="togglePlay()">
            <Icon :name="player.playing ? 'pause' : 'play'" :size="15" />
          </button>
          <button class="ghost" title="下一首" @click="skip(1)">
            <Icon name="next" :size="16" />
          </button>
        </div>
        <div class="progress-line">
          <span class="time">{{ fmt(player.positionMs) }}</span>
          <div ref="progressEl" class="progress" @pointerdown="startSeek">
            <div class="progress-fill" :style="{ width: progressPct() + '%' }">
              <span class="thumb" />
            </div>
          </div>
          <span class="time">{{ fmt(player.duration) }}</span>
        </div>
      </div>

      <div class="extras">
        <button class="ghost mode" :title="modeLabel[player.playMode]" @click="player.cyclePlayMode()">
          <Icon :name="modeIcon" :size="18" />
        </button>
        <button class="ghost mute" :title="player.volume > 0 ? '静音' : '取消静音'" @click="toggleMute">
          <Icon :name="volumeIcon" :size="18" />
        </button>
        <div ref="volumeBar" class="volume" title="拖动调整音量" @pointerdown="startVolume">
          <div class="volume-fill" :style="{ width: player.volume * 100 + '%' }" />
        </div>
      </div>
    </footer>

    <div v-if="notice" class="toast notice">
      <span class="notice-text">{{ notice.text }}</span>
      <button v-if="notice.undo" class="toast-undo" @click="doUndo">撤销</button>
      <button class="toast-x" title="关闭" @click="notice = null">×</button>
    </div>

    <div
      v-if="ctxMenu && ctxItems.length"
      class="ctx"
      :style="{ left: ctxMenu.x + 'px', top: ctxMenu.y + 'px' }"
      @pointerdown.stop
    >
      <button v-for="item in ctxItems" :key="item.text" @click="item.run(); closeMenu()">
        {{ item.text }}
      </button>
    </div>

    <div v-if="collectBox" class="mask" @click.self="collectBox = null">
      <div class="dialog">
        <p class="dialog-title">{{ collectBox.title }}</p>
        <p class="dialog-body">
          {{
            collectBox.ids.length
              ? '给这个收藏起个名字；也可以点下面已有的名字，把选中的歌追加进去。'
              : '给新收藏起个名字，之后在曲库里选中歌点「加入收藏」就能往里放。'
          }}
        </p>
        <input
          v-model="collectName"
          class="set-input"
          placeholder="收藏名称，例如：深夜钢琴"
          @keyup.enter="confirmCollect"
        />
        <div v-if="collections.length" class="collect-chips">
          <button v-for="c in collections" :key="c.id" class="chip" @click="collectName = c.name">
            {{ c.name }}<span class="chip-num">{{ c.count }}</span>
          </button>
        </div>
        <div class="dialog-actions">
          <button class="ghost pill" @click="collectBox = null">取消</button>
          <button class="ghost pill" @click="confirmCollect">{{ collectBox.ids.length ? '加入' : '建好' }}</button>
        </div>
      </div>
    </div>

    <div v-if="confirmBox" class="mask" @click.self="confirmBox = null">
      <div class="dialog">
        <p class="dialog-title">{{ confirmBox.title }}</p>
        <p class="dialog-body">{{ confirmBox.body }}</p>
        <div class="dialog-actions">
          <button class="ghost pill" @click="confirmBox = null">取消</button>
          <button class="ghost pill" @click="confirmBox.run(); confirmBox = null">
            {{ confirmBox.ok }}
          </button>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.app {
  display: grid;
  height: 100%;
  grid-template-rows: var(--top-bar-h) 1fr var(--player-h);
  grid-template-areas:
    'top top top top top'
    'sidebar g1 content g2 drawer'
    'player player player player player';
  position: relative;
  isolation: isolate;
  /* 上下左右用同一个缝宽：竖缝靠 grid 里那两个 GAP 轨道，所以 column-gap 必须为 0，
     否则 12(轨道) + 12(列间距)x2 会撑成 36px，比上下缝宽一倍多 */
  padding: var(--gap);
  column-gap: 0;
  row-gap: var(--gap);
}

.wallpaper {
  position: fixed;
  inset: -60px;
  z-index: -1;
  background:
    radial-gradient(36% 40% at 16% 22%, var(--wall-1) 0%, transparent 60%),
    radial-gradient(40% 44% at 80% 14%, var(--wall-2) 0%, transparent 62%),
    radial-gradient(44% 48% at 64% 84%, var(--wall-3) 0%, transparent 64%),
    radial-gradient(38% 42% at 8% 90%, var(--wall-4) 0%, transparent 62%),
    var(--wall-base);
  filter: blur(26px) saturate(1.15) brightness(var(--wall-bright, 1));
  transform: scale(1.04);
}
/* 换成实拍/插画壁纸后：不糊、不留边，只压一层同色系薄纱，保证面板上的字还看得清 */
[data-wall='image'] .wallpaper {
  inset: 0;
  background: var(--wall-img) center / cover no-repeat;
  filter: brightness(var(--wall-bright, 1));
  transform: none;
}
[data-wall='image'] .wallpaper::after {
  content: '';
  position: absolute;
  inset: 0;
  background: var(--wall-veil);
}

.topbar {
  grid-area: top;
  align-self: center;
  display: flex;
  align-items: center;
  gap: 12px;
  height: 100%;
  padding: 0 8px 0 14px;
  width: 100%;
  background: var(--panel);
  border: 1px solid var(--line);
  border-radius: 999px;
  box-shadow: var(--shadow);
}

.brand {
  font-weight: 600;
  letter-spacing: 0.04em;
  flex: none;
}

/* 搜索框吃掉中间所有可用宽度，右侧放大镜就是回车 */
.search {
  display: flex;
  align-items: center;
  gap: 6px;
  flex: 1;
  min-width: 0;
  height: 30px;
  padding: 0 4px 0 14px;
  border: 1px solid var(--line);
  border-radius: 999px;
  color: var(--text-dim);
}

.search input {
  flex: 1;
  min-width: 0;
  background: none;
  border: 0;
  outline: none;
  color: var(--text);
  font: inherit;
}

.search-go {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 26px;
  flex: none;
  border-radius: 50%;
  color: var(--text-dim);
}
.search-go:hover {
  color: var(--text);
  background: rgba(127, 127, 127, 0.14);
}

.top-actions {
  display: flex;
  flex: none;
  gap: 8px;
}

/* 浅色主题显示月亮时歪一点，正着放的月牙太死板 */
[data-theme='light'] .theme-btn :deep(svg) {
  transform: rotate(-18deg);
}

.ghost {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 30px;
  height: 30px;
  border-radius: var(--radius-sm);
  color: var(--text-dim);
}
.ghost:hover {
  color: var(--text);
  background: rgba(127, 127, 127, 0.12);
}
.ghost.small {
  width: auto;
  padding: 0 8px;
  font-size: 12px;
}
.ghost.pill {
  width: auto;
  height: 26px;
  padding: 0 10px;
  font-size: 12px;
  gap: 4px;
  border: 1px solid var(--line);
  border-radius: 999px;
  color: var(--text-dim);
}
.ghost.pill.on {
  color: var(--text);
  border-color: rgba(127, 127, 127, 0.55);
  background: rgba(127, 127, 127, 0.12);
}
.pill-num {
  min-width: 14px;
  padding: 0 4px;
  border-radius: 6px;
  font-size: 11px;
  color: var(--panel-solid);
  background: var(--accent);
}

.sidebar {
  grid-area: sidebar;
  padding: 12px 8px;
  background: var(--panel);
  border: 1px solid var(--line);
  border-radius: var(--radius);
  box-shadow: var(--shadow);
  /* 收藏多了就滚，装得下就不留滚动条；grid 子项必须给 min-height 才真的会滚 */
  overflow-y: auto;
  overflow-x: hidden;
  min-height: 0;
}

/* 三个会滚的地方（左栏、中栏、歌词栏）统一一套滚动条：
   宽 10px、上下箭头、滑块平时透明、鼠标放上去才现形。
   用 ::-webkit-scrollbar 画，就不能同时写 scrollbar-width，否则浏览器会忽略自绘、退回原生条 */
.sidebar::-webkit-scrollbar,
.content::-webkit-scrollbar,
.lyrics::-webkit-scrollbar {
  width: 10px;
  height: 10px;
}
.sidebar::-webkit-scrollbar-track,
.content::-webkit-scrollbar-track,
.lyrics::-webkit-scrollbar-track {
  background: transparent;
}
.sidebar::-webkit-scrollbar-thumb,
.content::-webkit-scrollbar-thumb,
.lyrics::-webkit-scrollbar-thumb {
  background: transparent;
  border-radius: 5px;
}
.sidebar:hover::-webkit-scrollbar-thumb,
.content:hover::-webkit-scrollbar-thumb,
.lyrics:hover::-webkit-scrollbar-thumb {
  background: var(--line);
}
.sidebar::-webkit-scrollbar-button,
.content::-webkit-scrollbar-button,
.lyrics::-webkit-scrollbar-button {
  height: 16px;
  background-color: transparent;
  background-repeat: no-repeat;
  background-position: center;
  background-size: 8px 5px;
}
/* 面板本身有 12px 圆角，滚动条两端的按钮正好压在弧上，所以把三角往内收一点，不被圆角削掉 */
.sidebar::-webkit-scrollbar-button:vertical:decrement,
.content::-webkit-scrollbar-button:vertical:decrement,
.lyrics::-webkit-scrollbar-button:vertical:decrement {
  background-position: center 9px;
  background-image: url("data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 7 4'><path d='M0 4 L3.5 0 L7 4 Z' fill='%238f8b83'/></svg>");
}
.sidebar::-webkit-scrollbar-button:vertical:increment,
.content::-webkit-scrollbar-button:vertical:increment,
.lyrics::-webkit-scrollbar-button:vertical:increment {
  background-position: center 3px;
  background-image: url("data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 7 4'><path d='M0 0 L7 0 L3.5 4 Z' fill='%238f8b83'/></svg>");
}
/* 横向滚动条用不着，直接不给按钮，避免角落里冒出两块方块 */
.sidebar::-webkit-scrollbar-button:horizontal,
.content::-webkit-scrollbar-button:horizontal,
.lyrics::-webkit-scrollbar-button:horizontal {
  display: none;
}
.sidebar::-webkit-scrollbar-corner,
.content::-webkit-scrollbar-corner,
.lyrics::-webkit-scrollbar-corner {
  background: transparent;
}

/* 左栏"新建收藏"这一条：比二级项淡一点，像个动作而不是位置 */
.add-collect .label {
  color: var(--text-dim);
}
.add-collect:hover .label {
  color: var(--text);
}
.set-input {
  width: 100%;
  box-sizing: border-box;
  margin-top: 4px;
  padding: 8px 10px;
  font: inherit;
  font-size: 13px;
  color: var(--text);
  background: var(--panel);
  border: 1px solid var(--line);
  border-radius: var(--radius-sm);
}
.collect-chips {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin-top: 10px;
  max-height: 140px;
  overflow-y: auto;
}

/* 面板之间的缝隙：透出虚化壁纸，中间是拖动把手 */
.gap {
  position: relative;
  display: grid;
  place-items: center;
  cursor: col-resize;
  touch-action: none;
}
.gap:hover .grip {
  background: var(--text-dim);
  opacity: 0.55;
}
.grip {
  width: 3px;
  height: 44px;
  border-radius: 2px;
  background: rgba(127, 127, 127, 0.28);
  box-shadow: 0 0 0 1px var(--panel);
  transition: background 140ms var(--ease), opacity 140ms var(--ease);
}

.group {
  margin-bottom: 6px;
}

.nav-item {
  display: flex;
  align-items: center;
  gap: 10px;
  width: 100%;
  border-radius: var(--radius-sm);
  color: var(--text-dim);
  text-align: left;
}
.nav-item:hover {
  color: var(--text);
  background: rgba(127, 127, 127, 0.1);
}

.level1 {
  position: relative;
  height: 34px;
  padding: 0 10px;
  color: var(--text);
}
.level1.active::before {
  content: '';
  position: absolute;
  left: 0;
  top: 7px;
  bottom: 7px;
  width: 2px;
  border-radius: 2px;
  background: var(--accent);
}

.label {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.chev {
  margin-left: auto;
  transition: transform 160ms var(--ease);
  font-size: 15px;
}
.chev.open {
  transform: rotate(90deg);
}

.children {
  padding: 2px 0 6px;
}

/* 展开后的二级项文字要和一级项文字落在同一条竖线上：10 + 18 + 10 = 38 */
.level2 {
  height: 32px;
  padding: 0 10px 0 38px;
  position: relative;
}
.level2.active {
  color: var(--accent);
}
.level2.active::before {
  content: '';
  position: absolute;
  left: 26px;
  width: 4px;
  height: 4px;
  border-radius: 50%;
  background: currentColor;
}

.badge {
  margin-left: auto;
  min-width: 16px;
  padding: 0 4px;
  border-radius: 6px;
  font-size: 11px;
  text-align: center;
  color: var(--text-dim);
  background: rgba(127, 127, 127, 0.16);
}

.content {
  grid-area: content;
  padding: 14px 10px 0 18px;
  overflow-y: auto;
  background: var(--panel);
  border: 1px solid var(--line);
  border-radius: var(--radius);
  box-shadow: var(--shadow);
}

.sidebar,
.content {
  transition: box-shadow 140ms var(--ease), border-color 140ms var(--ease);
}
.drop-library .sidebar,
.drop-player .content {
  border-color: rgba(127, 127, 127, 0.5);
  box-shadow: var(--shadow), inset 0 0 0 2px rgba(127, 127, 127, 0.28);
}

/* 头部这一行永远不折行：装不下就横向滑（隐藏滚动条），折成两行最难看 */
.content-head {
  display: flex;
  align-items: center;
  flex-wrap: nowrap;
  gap: 8px;
  margin-bottom: 12px;
  overflow-x: auto;
  overflow-y: hidden;
  scrollbar-width: none;
}
.content-head::-webkit-scrollbar {
  display: none;
}
.content-head > * {
  flex: none;
  white-space: nowrap;
}
.content-head h1 {
  margin: 0;
  font-size: 18px;
  font-weight: 600;
}
/* 「正在播放」页右上角的频谱快捷开关：靠 auto 左边距顶到行尾，按钮自身不折行不留白 */
.spec-pick {
  margin-left: auto;
  position: relative;
  flex: none;
}
.spec-pick-btn {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding-left: 11px;
  padding-right: 10px;
  color: var(--text-dim);
}
.spec-pick-btn:hover {
  color: var(--text);
}
.spec-pick-icon {
  width: 13px;
  height: 13px;
  fill: currentColor;
  opacity: 0.8;
}
.spec-pick-caret {
  font-size: 9px;
  line-height: 1;
  opacity: 0.55;
  transition: transform 160ms var(--ease);
}
.spec-pick-caret.open {
  transform: rotate(180deg);
}
/* 浮层走 fixed + Teleport 到 body：中栏 now 视图 overflow:hidden，绝对定位会被裁 */
.spec-pick-pop {
  position: fixed;
  z-index: 40;
  width: 268px;
  padding: 12px 14px 14px;
  border: 1px solid var(--line);
  border-radius: 14px;
  background: var(--panel-solid, var(--panel));
  box-shadow: var(--shadow);
  backdrop-filter: blur(18px);
}
.spec-pick-label {
  margin: 2px 0 8px;
  color: var(--text-dim);
  font-size: 11px;
  letter-spacing: 0.08em;
}
.spec-pick-label + .spec-pick-list {
  margin-bottom: 12px;
}
.spec-pick-list {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.dim {
  color: var(--text-dim);
}

.fmt-bar {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px;
  margin-bottom: 12px;
  font-size: 12px;
}
.chip {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  height: 24px;
  padding: 0 10px;
  border: 1px solid var(--line);
  border-radius: 999px;
  font-size: 12px;
  color: var(--text-dim);
}
.chip:hover {
  color: var(--text);
}
.chip.on {
  color: var(--text);
  border-color: rgba(127, 127, 127, 0.6);
  background: rgba(127, 127, 127, 0.14);
}
.chip-num {
  font-size: 11px;
  opacity: 0.7;
}

.crumb {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-bottom: 10px;
  font-size: 12px;
}
.link {
  color: var(--text-dim);
  font-size: 12px;
}
.link:hover {
  color: var(--accent);
  text-decoration: underline;
}

.track-header,
.track-row {
  display: grid;
  grid-template-columns: 40px var(--c-title) var(--c-artist) var(--c-album) var(--c-format) var(--c-duration);
  align-items: center;
  gap: 8px;
  height: 34px;
  padding: 0 8px;
}

/* 表头：点一下排序、右边缘拖着改列宽 */
.track-header .s-th {
  position: relative;
  display: flex;
  align-items: center;
  gap: 4px;
  height: 100%;
  cursor: pointer;
  user-select: none;
}
.track-header .col-format.s-th,
.track-header .col-time.s-th {
  justify-content: flex-end;
}
.track-header .s-th:hover {
  color: var(--text);
}
.sort-mark {
  font-size: 9px;
  font-style: normal;
  color: var(--accent);
}
.col-grip {
  position: absolute;
  top: 0;
  right: 0;
  width: 8px;
  height: 100%;
  cursor: col-resize;
  z-index: 2;
}
.col-grip:hover {
  background: linear-gradient(to right, transparent 3px, var(--text-dim) 3px, var(--text-dim) 6px, transparent 6px);
  opacity: 0.6;
}

.track-header {
  color: var(--text-dim);
  font-size: 12px;
  border-bottom: 1px solid var(--line);
}

.track-row {
  border-radius: var(--radius-sm);
}
.track-row:hover {
  background: rgba(127, 127, 127, 0.1);
}
.track-row.current {
  color: var(--accent);
  background: rgba(127, 127, 127, 0.14);
}
.track-row.selected,
.group-row.selected {
  background: rgba(127, 127, 127, 0.16);
  box-shadow: inset 0 0 0 1px rgba(127, 127, 127, 0.22);
}

.col-title,
.col-artist,
.col-album {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.col-time,
.col-format {
  text-align: right;
  font-variant-numeric: tabular-nums;
}

/* 歌名后面紧跟红心：文字截断也不把心挤掉 */
.col-title {
  display: flex;
  align-items: center;
  gap: 5px;
  min-width: 0;
}
.title-text {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.heart {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex: none;
  width: 18px;
  height: 18px;
  border-radius: 50%;
  color: var(--text-dim);
  opacity: 0.55;
}
.track-row:hover .heart,
.heart.on {
  opacity: 1;
}
.heart.on {
  color: #d8493f;
}
.heart:hover {
  background: rgba(127, 127, 127, 0.16);
  opacity: 1;
}

.group-header,
.group-row {
  display: grid;
  grid-template-columns: minmax(0, 2fr) minmax(0, 1.2fr) 70px 80px;
  align-items: center;
  gap: 8px;
  height: 34px;
  padding: 0 8px;
}
.group-header.artist,
.group-row.artist {
  grid-template-columns: minmax(0, 2fr) 70px 80px;
}
.group-header.root,
.group-row.root {
  grid-template-columns: minmax(0, 2fr) 70px 80px;
}
.group-header {
  font-size: 12px;
  color: var(--text-dim);
  border-bottom: 1px solid var(--line);
}
.group-row {
  border-radius: var(--radius-sm);
  cursor: default;
}
.group-row:hover {
  background: rgba(127, 127, 127, 0.1);
  cursor: pointer;
}
.g-name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 正在播放页要撑满中栏：只在它这里把 .content 变纵向 flex，
   不然 height:100% 会把标题行的高度也算进去，多出一截滚动条 */
.content.now-mode {
  display: flex;
  flex-direction: column;
  overflow: hidden;
}
.content.now-mode > .now-view {
  flex: 1;
  height: auto;
  min-height: 0;
}
.now-view {
  display: flex;
  flex-direction: column;
  gap: 18px;
  height: 100%;
  padding: 8px 8px 8px;
}
.now-top {
  display: flex;
  align-items: center;
  gap: 20px;
}
.now-spec {
  position: relative;
  flex: 1;
  min-height: 180px;
  border-radius: var(--radius);
  background: rgba(127, 127, 127, 0.05);
  overflow: hidden;
}
.spec-canvas {
  display: block;
  width: 100%;
  height: 100%;
}
.spec-hint {
  position: absolute;
  inset: 0;
  margin: 0;
  display: grid;
  place-items: center;
  font-size: 12px;
}
.now-cover {
  width: 180px;
  height: 180px;
  flex: none;
  display: grid;
  place-items: center;
  border-radius: var(--radius);
  overflow: hidden;
  background: linear-gradient(135deg, rgba(127, 127, 127, 0.25), rgba(127, 127, 127, 0.08));
  box-shadow: var(--shadow);
}
.now-cover img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}
.now-meta h2 {
  margin: 0 0 6px;
  font-size: 20px;
}
.now-meta p {
  margin: 4px 0 0;
  font-size: 12px;
}

.soon {
  padding: 40px 8px;
  text-align: center;
}
.soon-title {
  margin: 0 0 8px;
  font-size: 15px;
  font-weight: 600;
}
.soon p:last-child {
  margin: 0;
  font-size: 12px;
}

/* 设置 → 缓存：标签列定宽，右边控件落在同一条竖线上 */
.settings-view {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

/* 工具三视图和设置页共用卡片样式，只多几行排布 */
.tool-view {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.tool-row {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 6px 0;
  font-size: 13px;
  flex-wrap: wrap;
}
.tool-row .dim {
  font-size: 12px;
}
.tool-row button[disabled] {
  opacity: 0.45;
  cursor: default;
}
.tool-path {
  min-width: 0;
  max-width: 420px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.tool-note {
  margin: 8px 0 0;
  font-size: 12px;
  line-height: 1.6;
}

/* 规格自检：结论一条通栏，规格走等宽网格，频谱图铺满卡片宽度 */
.inspect-verdict {
  display: flex;
  flex-direction: column;
  gap: 4px;
  margin: 8px 0 12px;
  padding: 10px 12px;
  border-radius: 10px;
  border-left: 3px solid var(--line);
  background: var(--panel-2);
  font-size: 13px;
  line-height: 1.65;
}
.inspect-verdict strong {
  font-size: 14px;
}
.inspect-verdict.t-good {
  border-left-color: #4f8f63;
}
.inspect-verdict.t-warn {
  border-left-color: #b08a35;
}
.inspect-verdict.t-bad {
  border-left-color: #b45b4a;
}
.inspect-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(118px, 1fr));
  gap: 10px 14px;
  font-size: 13px;
}
.inspect-grid > div {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.inspect-grid span {
  font-size: 12px;
}
.inspect-probes {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin-top: 12px;
  font-size: 13px;
}
.inspect-probes > div {
  display: flex;
  align-items: center;
  gap: 10px;
}
.inspect-probes span {
  font-size: 12px;
}
.inspect-probe-list {
  flex-wrap: wrap;
  gap: 6px;
}
.inspect-probe {
  padding: 2px 8px;
  border-radius: 999px;
  border: 1px solid var(--line);
  font-variant-numeric: tabular-nums;
  opacity: 0.55;
}
.inspect-probe.on {
  opacity: 1;
  border-color: currentColor;
}
.inspect-spec {
  margin-top: 12px;
  border-radius: 10px;
  overflow: hidden;
  border: 1px solid var(--line);
}
/* 图顶上那条换尺子的横条：两档按钮 + 一句说明，单行不折 */
.inspect-spec-bar {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 10px;
  font-size: 12px;
  border-bottom: 1px solid var(--line);
}
.inspect-spec-bar .dim:last-child {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
/* 分堆结果：两列并排，各滚各的，不把整页拖长 */
.sweep-box {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 12px;
  margin-top: 10px;
}
.sweep-col {
  min-width: 0;
  max-height: 260px;
  overflow: auto;
  padding: 8px 10px;
  border: 1px solid var(--line);
  border-radius: var(--radius-sm);
}
.sweep-col h3 {
  margin: 0 0 6px;
  font-size: 13px;
  font-weight: 600;
}
.sweep-row {
  display: flex;
  flex-direction: column;
  gap: 2px;
  width: 100%;
  padding: 5px 6px;
  text-align: left;
  border-radius: 8px;
}
.sweep-row b {
  font-size: 13px;
  font-weight: 500;
}
.sweep-row .dim {
  font-size: 11px;
}
.sweep-row:hover {
  background: rgba(127, 127, 127, 0.12);
}
.sweep-empty {
  margin: 0;
  font-size: 12px;
}
.inspect-spec img {
  display: block;
  width: 100%;
  height: auto;
}
.inspect-spec-note {
  margin: 0;
  padding: 8px 10px;
  font-size: 12px;
  line-height: 1.6;
  border-top: 1px dashed var(--line);
}
.ghost.pill.tiny {
  padding: 1px 7px;
  font-size: 12px;
}
.file-list {
  margin-top: 6px;
  max-height: 210px;
  overflow: auto;
  border-top: 1px dashed var(--line);
}
.file-row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 4px 0;
  font-size: 12px;
  border-bottom: 1px dashed var(--line);
}
.file-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.cd-drive {
  margin-top: 10px;
  border-top: 1px dashed var(--line);
  padding-top: 10px;
}
.cd-head {
  display: flex;
  align-items: center;
  gap: 10px;
  font-size: 13px;
}
.cd-tracks {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin-top: 8px;
}
.cd-track {
  padding: 3px 9px;
  border-radius: var(--radius-pill, 999px);
  border: 1px solid var(--line);
  background: transparent;
  color: var(--text-dim);
  font-size: 12px;
  cursor: pointer;
}
.cd-track:hover {
  color: var(--text);
  border-color: var(--accent);
}
.cd-track.on {
  color: var(--accent);
  border-color: var(--accent);
  background: var(--accent-soft, transparent);
}
.job-row {
  display: grid;
  grid-template-columns: 44px minmax(0, 1fr) 120px 62px auto;
  align-items: center;
  gap: 10px;
  padding: 6px 0;
  font-size: 12px;
  border-bottom: 1px dashed var(--line);
}
.job-kind {
  color: var(--text-dim);
}
.job-name {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.job-bar {
  height: 5px;
  border-radius: 3px;
  background: var(--line);
  overflow: hidden;
}
.job-bar i {
  display: block;
  height: 100%;
  background: var(--accent);
  transition: width 0.3s ease;
}
.job-state {
  text-align: right;
  color: var(--text-dim);
}
.job-state.done {
  color: var(--accent);
}
.job-state.failed {
  color: var(--danger, #c0392b);
}
.job-note {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  justify-self: end;
  max-width: 220px;
}
/* 收藏夹里能拖拽排序，给个抓手提示 */
.track-row.grabable {
  cursor: grab;
}
.track-row.grabable:active {
  cursor: grabbing;
}
.set-card {
  background: var(--panel-solid);
  border: 1px solid var(--line);
  border-radius: var(--radius-sm);
  padding: 16px 18px;
}
.set-head {
  display: flex;
  align-items: baseline;
  gap: 10px;
  margin-bottom: 14px;
}
.set-head h2 {
  flex: none;
  white-space: nowrap;
  margin: 0;
  font-size: 14px;
  font-weight: 600;
}
.set-head .dim {
  font-size: 12px;
}
.set-row {
  display: grid;
  grid-template-columns: 76px 1fr;
  align-items: center;
  gap: 10px;
  padding: 6px 0;
  font-size: 13px;
}
.set-label {
  color: var(--text-dim);
  font-size: 12px;
}
.set-val {
  min-width: 0;
  color: var(--text);
}
.set-path {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 12px;
  color: var(--text-dim);
}
.set-actions {
  display: flex;
  gap: 8px;
}
.set-row.has-desc {
  align-items: start;
}
.set-row.has-desc > .set-label {
  padding-top: 5px;
}
.set-line {
  display: flex;
  flex-direction: column;
  gap: 5px;
  min-width: 0;
}
.set-desc {
  font-size: 12px;
  line-height: 1.6;
  color: var(--text-dim);
}
/* 主题：两排配色，每粒胶囊里带三块小色点（底 / 面板 / 强调），点之前就能看出是什么调子 */
.skin-row {
  display: grid;
  grid-template-columns: 76px 1fr;
  align-items: start;
  gap: 10px;
  padding: 6px 0;
}
.skin-row > .set-label {
  padding-top: 5px;
}
.skin-chips {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.skin-chip {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  padding: 4px 12px 4px 6px;
  border: 1px solid var(--line);
  border-radius: 999px;
  background: transparent;
  color: var(--text-dim);
  font-size: 12px;
  font-family: inherit;
  cursor: pointer;
  transition: background 140ms var(--ease), color 140ms var(--ease), border-color 140ms var(--ease);
}
.skin-chip:hover {
  color: var(--text);
  border-color: var(--text-dim);
}
.skin-chip.on {
  border-color: var(--text);
  color: var(--text);
  background: var(--panel-solid);
}
.skin-dots {
  display: inline-flex;
  gap: 2px;
}
.skin-dots i {
  width: 9px;
  height: 9px;
  border-radius: 3px;
  border: 1px solid rgba(0, 0, 0, 0.14);
}
/* 壁纸：一排小缩略图，选中的那张套一圈提亮描边，一眼看出现在用的是哪张 */
.wall-modes {
  display: flex;
  gap: 8px;
  margin-bottom: 8px;
}
.wall-thumbs {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.wall-thumb {
  width: 72px;
  height: 40px;
  padding: 0;
  border: 1px solid var(--line);
  border-radius: var(--radius-sm);
  background: var(--panel-solid);
  overflow: hidden;
  cursor: pointer;
  opacity: 0.72;
  transition: opacity 140ms var(--ease), box-shadow 140ms var(--ease), transform 140ms var(--ease);
}
.wall-thumb img {
  display: block;
  width: 100%;
  height: 100%;
  object-fit: cover;
}
.wall-thumb:hover {
  opacity: 1;
  transform: translateY(-1px);
}
.wall-thumb.on {
  opacity: 1;
  border-color: var(--accent);
  box-shadow: 0 0 0 2px var(--accent);
}
/* 均衡器预设：选中就是一粒反色胶囊，深浅主题都靠 accent / bg 两个变量互相翻 */
.eq-chips {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.eq-chip {
  padding: 5px 14px;
  border: 1px solid var(--line);
  border-radius: 999px;
  background: transparent;
  color: var(--text-dim);
  font-size: 12px;
  font-family: inherit;
  cursor: pointer;
  transition: background 140ms var(--ease), color 140ms var(--ease), border-color 140ms var(--ease);
}
.eq-chip:hover {
  color: var(--text);
  border-color: var(--text-dim);
}
.eq-chip.on {
  background: var(--accent);
  color: var(--bg);
  border-color: var(--accent);
}
/* 频谱的「更多样式」：默认收起，只留一粒胶囊，展开后才铺出旧样式 */
.spec-more {
  margin-top: 12px;
}
.spec-more-chips {
  margin-top: 10px;
}
/* 自定义十段推子：竖排，每段一列「读数—推子—频点」，不动也是亮的，动起来才真正生效 */
.eq-sliders {
  display: grid;
  grid-template-columns: repeat(10, 1fr);
  gap: 4px;
  margin: 14px 0 6px;
  padding: 12px 8px 8px;
  border: 1px solid transparent;
  border-radius: var(--radius-sm);
  transition: border-color 160ms var(--ease), background 160ms var(--ease);
}
.eq-sliders.live {
  border-color: var(--line);
  background: rgba(127, 127, 127, 0.05);
}
.eq-fader {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 4px;
  min-width: 0;
}
.eq-db {
  font-size: 10px;
  line-height: 1;
  color: var(--text-dim);
  font-variant-numeric: tabular-nums;
}
.eq-hz {
  font-size: 10px;
  line-height: 1;
}
/* 竖推子：轨道 + 中线 + 从中间往外长的填充 + 滑块，全部自绘，不依赖原生 range 的竖排支持 */
.eq-rail {
  position: relative;
  width: 20px;
  height: 96px;
  cursor: ns-resize;
  touch-action: none;
  border-radius: 6px;
}
.eq-rail:focus-visible {
  outline: 1px solid var(--accent);
  outline-offset: 2px;
}
.eq-rail-line {
  position: absolute;
  left: 50%;
  top: 0;
  bottom: 0;
  width: 3px;
  margin-left: -1.5px;
  border-radius: 2px;
  background: var(--line);
}
.eq-rail-zero {
  position: absolute;
  left: 2px;
  right: 2px;
  top: 50%;
  height: 1px;
  background: var(--line);
  opacity: 0.9;
}
.eq-rail-fill {
  position: absolute;
  left: 50%;
  bottom: 50%;
  width: 3px;
  margin-left: -1.5px;
  border-radius: 2px;
  background: var(--accent);
  transition: height 60ms linear;
}
.eq-rail-fill.neg {
  bottom: auto;
  top: 50%;
  opacity: 0.7;
}
.eq-knob {
  position: absolute;
  left: 50%;
  width: 18px;
  height: 9px;
  margin-left: -9px;
  margin-bottom: -4.5px;
  border-radius: 3px;
  background: var(--panel-solid);
  border: 1px solid var(--accent);
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.18);
}
.eq-sliders:not(.live) .eq-knob {
  border-color: var(--text-dim);
  opacity: 0.75;
}
.eq-custom-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  font-size: 12px;
}
.spec-lib {
  width: 100%;
  height: 100%;
}
/* 上淡下实的层次交给遮罩：库那边只能吃到不透明色，否则色相会串。
   LED 段灯要保持颗粒清晰、环形是整圈，这两种不压淡 */
.spec-fade {
  -webkit-mask-image: linear-gradient(to top, #000 0%, rgba(0, 0, 0, 0.86) 55%, rgba(0, 0, 0, 0.34) 100%);
  mask-image: linear-gradient(to top, #000 0%, rgba(0, 0, 0, 0.86) 55%, rgba(0, 0, 0, 0.34) 100%);
}
.set-select {
  background: var(--panel);
  color: var(--text);
  border: 1px solid var(--line);
  border-radius: var(--radius-sm);
  padding: 4px 8px;
  font-size: 12px;
  font-family: inherit;
}
.set-num {
  background: var(--panel);
  color: var(--text);
  border: 1px solid var(--line);
  border-radius: var(--radius-sm);
  padding: 4px 8px;
  font-size: 12px;
  font-family: inherit;
  width: 68px;
  text-align: center;
}
.set-note {
  margin: 12px 0 0;
  font-size: 12px;

  line-height: 1.7;
  border-top: 1px solid var(--line);
  padding-top: 10px;
}

/* 感谢：一条一行堆着排。中栏最窄时三列并排会把用途挤成一字一行 */
.thanks {
  margin: 0;
  padding: 0;
  list-style: none;
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.thanks li {
  display: flex;
  flex-direction: column;
  gap: 2px;
  font-size: 13px;
}
.th-name {
  font-weight: 600;
}
.th-use {
  font-size: 12px;
  line-height: 1.6;
}
.th-link {
  font-size: 11px;
  font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
  word-break: break-all;
}

.drawer {
  grid-area: drawer;
  padding: 14px;
  background: var(--panel);
  border: 1px solid var(--line);
  border-radius: var(--radius);
  box-shadow: var(--shadow);
  overflow: hidden;
  display: flex;
  flex-direction: column;
  min-height: 0;
}
.drawer.collapsed {
  padding: 10px 0;
  align-items: center;
}
.drawer.collapsed > *:not(.drawer-head) {
  display: none;
}
.drawer.collapsed .drawer-head {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 12px;
  height: auto;
  margin-bottom: 0;
}
.drawer.collapsed .drawer-head .head-title,
.drawer.collapsed .drawer-head .online {
  display: none;
}
.drawer.collapsed .drawer-head .toggle {
  display: flex;
  margin-left: 0;
  width: 28px;
  height: 28px;
  justify-content: center;
}
.chevron {
  font-size: 16px;
  line-height: 1;
}

/* 顶部这一行按四格排：图标、标题、两个等宽按钮，标题占满剩下的宽度 */
.drawer-head {
  display: grid;
  grid-template-columns: 16px repeat(3, minmax(0, 1fr));
  align-items: center;
  gap: 8px;
  height: 26px;
  margin-bottom: 14px;
  color: var(--text-dim);
}
.drawer-head .head-title {
  font-size: 12px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.drawer-head .online,
.drawer-head .toggle {
  width: 100%;
  min-width: 0;
  height: 24px;
  padding: 0 2px;
  justify-content: center;
  text-align: center;
  white-space: nowrap;
}

.cover {
  aspect-ratio: 1;
  width: 100%;
  border-radius: var(--radius);
  background: linear-gradient(135deg, rgba(127, 127, 127, 0.25), rgba(127, 127, 127, 0.08));
  box-shadow: var(--shadow);
  overflow: hidden;
  display: flex;
  align-items: center;
  justify-content: center;
}
.cover img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}
.cover-empty {
  font-size: 12px;
}

.drawer-title {
  margin-top: 12px;
  font-size: 15px;
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.drawer-sub {
  margin-top: 4px;
  font-size: 12px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.lyrics {
  margin-top: 18px;
  line-height: 1.9;
  flex: 1;
  min-height: 0;
  overflow-y: auto;
}
.lyrics p {
  margin: 0;
  padding: 2px 0;
  font-size: 13px;
  color: var(--text-dim);
  transition: color 0.2s ease;
  cursor: pointer;
}
/* 提示占一行小字：这词来自别的版本，别指望它自己对齐 */
.lyrics .lyrics-note {
  margin-bottom: 10px;
  padding: 6px 8px;
  font-size: 11.5px;
  line-height: 1.6;
  border-radius: 6px;
  background: color-mix(in srgb, var(--text) 6%, transparent);
  cursor: default;
}
.lyrics p.active {
  color: var(--text);
  font-weight: 600;
  font-size: 13.5px;
}
/* 没有歌词：摆一句「纯音乐」，别用一行小字解释半天 */
.lyrics-empty {
  margin-top: 28%;
  text-align: center;
}
.pure-music {
  margin: 0;
  font-size: 15px;
  letter-spacing: 0.14em;
  color: var(--text);
}
.pure-note {
  margin: 8px 0 0;
  font-size: 11px;
  letter-spacing: 0.02em;
}

/* 底栏和上面三块一样：四边圆角，四周都留出同宽的缝 */
.playerbar {
  grid-area: player;
  display: grid;
  grid-template-columns: 240px 1fr 200px;
  align-items: center;
  gap: 16px;
  padding: 0 20px;
  background: var(--panel);
  border: 1px solid var(--line);
  border-radius: var(--radius);
  box-shadow: var(--shadow);
}

.np {
  display: flex;
  align-items: center;
  gap: 12px;
  min-width: 0;
}
.np-cover {
  width: 48px;
  height: 48px;
  border-radius: var(--radius-sm);
  background: linear-gradient(135deg, rgba(127, 127, 127, 0.3), rgba(127, 127, 127, 0.1));
  flex: none;
  overflow: hidden;
}
.np-cover img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}
.np-text {
  min-width: 0;
}
.np-title {
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.np-artist {
  font-size: 12px;
  margin-top: 2px;
}

.controls {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
}

.buttons {
  display: flex;
  align-items: center;
  gap: 10px;
}

.play {
  width: 36px;
  height: 36px;
  border-radius: 50%;
  background: var(--accent);
  color: var(--bg);
  display: inline-flex;
  align-items: center;
  justify-content: center;
}

.progress-line {
  display: flex;
  align-items: center;
  gap: 10px;
  width: 100%;
  max-width: 640px;
}

.time {
  font-size: 11px;
  color: var(--text-dim);
  font-variant-numeric: tabular-nums;
  width: 38px;
  text-align: center;
}

/* 按住就能拖：命中区比 4px 的条高，pointer 事件自己抓，拖一路不松手 */
.progress {
  position: relative;
  flex: 1;
  height: 18px;
  display: flex;
  align-items: center;
  cursor: pointer;
  touch-action: none;
}
.progress::before {
  content: '';
  position: absolute;
  inset: 7px 0;
  border-radius: 999px;
  background: rgba(127, 127, 127, 0.25);
}
.progress-fill {
  position: relative;
  height: 4px;
  border-radius: 999px;
  background: var(--accent);
}
.progress:hover .progress-fill .thumb,
.progress-fill .thumb {
  position: absolute;
  right: -5px;
  top: 50%;
  width: 10px;
  height: 10px;
  margin-top: -5px;
  border-radius: 50%;
  background: var(--accent);
  box-shadow: 0 0 0 3px var(--panel);
}

.extras {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 6px;
}

.mode {
  width: 34px;
}

.mute {
  width: 30px;
}

.volume {
  position: relative;
  width: 96px;
  height: 18px;
  display: flex;
  align-items: center;
  cursor: pointer;
  touch-action: none;
  border-radius: 999px;
}
.volume::before {
  content: '';
  position: absolute;
  inset: 7px 0;
  border-radius: 999px;
  background: rgba(127, 127, 127, 0.25);
}
.volume-fill {
  position: relative;
  height: 4px;
  border-radius: 999px;
  background: var(--accent);
}
.volume:hover::before {
  background: rgba(127, 127, 127, 0.35);
}

.toast {
  position: fixed;
  right: 24px;
  bottom: calc(var(--player-h) + var(--gap) * 2);
  max-width: 460px;
  padding: 10px 14px;
  border-radius: 10px;
  background: var(--panel);
  border: 1px solid var(--line);
  box-shadow: 0 8px 28px rgba(0, 0, 0, 0.18);
  font-size: 12px;
  color: var(--text);
  cursor: pointer;
  z-index: 20;
}
.np-buffering {
  margin-left: 8px;
  padding: 1px 6px;
  border-radius: 6px;
  font-size: 11px;
  color: var(--text-dim);
  background: rgba(127, 127, 127, 0.16);
}
.search-clear {
  border: none;
  background: transparent;
  color: var(--text-dim);
  font-size: 16px;
  line-height: 1;
  padding: 0 4px;
  flex: none;
  cursor: pointer;
}
.search-clear:hover {
  color: var(--text);
}
/* 选中的条数：和标题同一行，比标题淡一档 */
.sel-count {
  font-size: 12px;
  color: var(--accent);
}

/* 行尾的加入/移出按钮：平时不占视觉，鼠标停在这行才浮出来 */
.row-act {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex: none;
  width: 18px;
  height: 18px;
  margin-left: auto;
  border-radius: 50%;
  font-size: 13px;
  line-height: 1;
  color: var(--text-dim);
  opacity: 0;
  transition: opacity 120ms var(--ease);
}
.track-row:hover .row-act,
.track-row.selected .row-act {
  opacity: 1;
}
.row-act:hover {
  color: var(--text);
  background: rgba(127, 127, 127, 0.18);
}

.ctx {
  position: fixed;
  z-index: 40;
  min-width: 184px;
  padding: 4px;
  border-radius: 10px;
  background: var(--panel);
  border: 1px solid var(--line);
  box-shadow: 0 10px 28px rgba(0, 0, 0, 0.22);
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.ctx button {
  height: 28px;
  padding: 0 10px;
  border-radius: 6px;
  font-size: 12px;
  text-align: left;
  color: var(--text);
}
.ctx button:hover {
  background: rgba(127, 127, 127, 0.14);
}
.mask {
  position: fixed;
  inset: 0;
  z-index: 50;
  display: grid;
  place-items: center;
  background: rgba(0, 0, 0, 0.28);
}
.dialog {
  width: min(420px, calc(100vw - 64px));
  padding: 18px 18px 14px;
  border-radius: 14px;
  background: var(--panel-solid);
  border: 1px solid var(--line);
  box-shadow: 0 18px 48px rgba(0, 0, 0, 0.28);
}
.dialog-title {
  margin: 0 0 8px;
  font-size: 15px;
  font-weight: 600;
}
.dialog-body {
  margin: 0;
  font-size: 12px;
  line-height: 1.7;
  color: var(--text-dim);
}
.dialog-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
  margin-top: 16px;
}
.toast.notice {
  display: flex;
  align-items: center;
  gap: 10px;
  cursor: default;
  bottom: calc(var(--player-h) + var(--gap) * 2 + 56px);
}
.notice-text {
  min-width: 0;
}
.toast-undo {
  flex: none;
  padding: 2px 8px;
  border-radius: 6px;
  font-size: 12px;
  color: var(--accent);
  border: 1px solid rgba(127, 127, 127, 0.4);
}
.toast-undo:hover {
  background: rgba(127, 127, 127, 0.14);
}
.toast-x {
  flex: none;
  font-size: 14px;
  line-height: 1;
  color: var(--text-dim);
}
.toast-x:hover {
  color: var(--text);
}

.empty-tip {
  padding: 28px 16px;
  text-align: center;
  font-size: 12px;
  color: var(--text-dim);
}
</style>
