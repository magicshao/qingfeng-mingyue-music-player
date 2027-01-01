import { defineStore } from 'pinia'
import { AUTO_WALL, findWallpaper, wallpaperUrl } from '../lib/wallpapers'

export type PlayMode = 'order' | 'single' | 'shuffle'
export type Theme = 'light' | 'dark'
/** 背景明暗：只影响面板不透明度与壁纸亮度，跟主题、配色都不绑定 */
export type BgTone = 'light' | 'mid' | 'dark'
/** 每种明暗模式各 5 款配色，编号 1..5，对应 tokens.css 里的 data-palette */
export const PALETTE_COUNT = 5

export interface Track {
  id: number
  title: string
  artist: string
  album: string
  durationMs: number
  format: string
  path: string
  /** cue 分轨时该首在文件内的起始毫秒，普通文件为 0 */
  cueStartMs?: number
  /** 用户点的红心，列表里点一下就地切换 */
  favorite?: boolean
}

const MODES: PlayMode[] = ['order', 'single', 'shuffle']

// 上次用的明暗模式和两款配色存在 localStorage，重启接着用
function savedPalette(mode: Theme): number {
  const n = Number(localStorage.getItem(`palette-${mode}`))
  return n >= 1 && n <= PALETTE_COUNT ? n : 1
}

export const usePlayerStore = defineStore('player', {
  state: () => ({
    theme: (localStorage.getItem('theme') === 'dark' ? 'dark' : 'light') as Theme,
    /** 浅色、深色各自记住上次选的那款配色，切模式不会互相覆盖 */
    palette: {
      light: savedPalette('light'),
      dark: savedPalette('dark'),
    } as Record<Theme, number>,
    /** 壁纸：'auto' 跟配色自动配一张，或写死某张图的 id（两种模式都能用任意一张） */
    wallpaper: (localStorage.getItem('wallpaper') || 'auto') as string,
    /** 背景明暗三档：不改主题，只调面板实心程度和壁纸亮度，两种模式都不绑 */
    bgTone: (['light', 'mid', 'dark'] as const).includes(
      (localStorage.getItem('bgTone') || 'mid') as BgTone,
    )
      ? ((localStorage.getItem('bgTone') || 'mid') as BgTone)
      : 'mid',
    playMode: 'order' as PlayMode,
    queue: [] as Track[],
    /** 当前播放顺序（queue 的下标序列）：从哪个列表起播，顺序/随机就在那个列表里走；空 = 按 queue 原顺序 */
    order: [] as number[],
    currentIndex: -1,
    playing: false,
    positionMs: 0,
    volume: 0.8,
    drawerOpen: true,
    shuffleOrder: [] as number[],
    shuffleCursor: -1,
    history: [] as number[],
  }),

  getters: {
    current(state): Track | null {
      return state.currentIndex >= 0 ? (state.queue[state.currentIndex] ?? null) : null
    },
    duration(state): number {
      return this.current?.durationMs ?? 0
    },
    /** 下标序列：自定义顺序失效（重扫后队列变了）时退回 queue 原顺序 */
    playOrder(state): number[] {
      const ok =
        state.order.length > 0 &&
        state.order.every((i) => i >= 0 && i < state.queue.length)
      return ok ? state.order : state.queue.map((_, i) => i)
    },
  },

  actions: {
    applyTheme() {
      const root = document.documentElement
      root.dataset.theme = this.theme
      root.dataset.palette = String(this.palette[this.theme])
      localStorage.setItem('theme', this.theme)
      localStorage.setItem(`palette-${this.theme}`, String(this.palette[this.theme]))
      localStorage.setItem('wallpaper', this.wallpaper)
      root.dataset.bg = this.bgTone
      localStorage.setItem('bgTone', this.bgTone)

      // 壁纸：auto = 按当前配色第几款取对应那张；blob = 回到原来那套渐变+色团
      const preset = this.palette[this.theme]
      const id =
        this.wallpaper === 'auto'
          ? (AUTO_WALL[this.theme][preset - 1] ?? AUTO_WALL[this.theme][0])
          : this.wallpaper
      if (this.wallpaper !== 'blob' && findWallpaper(id)) {
        root.dataset.wall = 'image'
        root.style.setProperty('--wall-img', `url(${wallpaperUrl(id)})`)
      } else {
        // 图没了（比如被删）就退回原来那套色团壁纸
        root.dataset.wall = 'auto'
        root.style.removeProperty('--wall-img')
      }
    },
    setWallpaper(id: string) {
      this.wallpaper = id
      this.applyTheme()
    },
    setBgTone(tone: BgTone) {
      this.bgTone = tone
      this.applyTheme()
    },
    setPalette(n: number) {
      this.palette[this.theme] = n
      this.applyTheme()
    },
    /** 直接选某款配色（带模式），点深色那排就顺手切到深色 */
    useSkin(theme: Theme, n: number) {
      this.theme = theme
      this.palette[theme] = n
      this.applyTheme()
    },
    toggleTheme() {
      this.theme = this.theme === 'light' ? 'dark' : 'light'
      this.applyTheme()
    },
    setPlayMode(mode: PlayMode) {
      if (mode === this.playMode) return
      if (mode === 'shuffle') {
        this.buildShuffleOrder()
      } else if (this.playMode === 'shuffle' && this.currentIndex >= 0) {
        this.shuffleCursor = -1
      }
      this.playMode = mode
    },
    cyclePlayMode() {
      const next = MODES[(MODES.indexOf(this.playMode) + 1) % MODES.length]
      this.setPlayMode(next)
    },
    buildShuffleOrder() {
      const order = [...this.playOrder]
      for (let i = order.length - 1; i > 0; i--) {
        const j = Math.floor(Math.random() * (i + 1))
        ;[order[i], order[j]] = [order[j], order[i]]
      }
      this.shuffleOrder = order
      this.shuffleCursor = this.currentIndex >= 0 ? order.indexOf(this.currentIndex) : -1
    },
    /** 起播前定顺序：把当前视图里的曲目下标传进来，顺序/循环/随机就在这份名单里走 */
    setOrder(indices: number[]) {
      const seen = new Set<number>()
      const list: number[] = []
      for (const i of indices) {
        if (i < 0 || i >= this.queue.length || seen.has(i)) continue
        seen.add(i)
        list.push(i)
      }
      this.order = list
      if (this.playMode === 'shuffle') this.buildShuffleOrder()
      else this.shuffleCursor = -1
    },
    playAt(index: number) {
      if (index < 0 || index >= this.queue.length) return
      if (this.currentIndex >= 0) this.history.push(this.currentIndex)
      this.currentIndex = index
      this.positionMs = 0
      this.playing = true
      if (this.playMode === 'shuffle' && this.shuffleCursor !== index) {
        const pos = this.shuffleOrder.indexOf(index)
        if (pos >= 0) this.shuffleCursor = pos
      }
    },
    next() {
      if (this.playMode === 'shuffle') {
        if (!this.shuffleOrder.length) this.buildShuffleOrder()
        const pos = this.shuffleCursor + 1
        if (pos >= this.shuffleOrder.length) {
          this.buildShuffleOrder()
          this.playAt(this.shuffleOrder[0])
        } else {
          this.shuffleCursor = pos
          this.playAt(this.shuffleOrder[pos])
        }
        return
      }
      const list = this.playOrder
      const pos = list.indexOf(this.currentIndex)
      const nextIndex = pos >= 0 ? list[pos + 1] : this.currentIndex + 1
      if (nextIndex != null && nextIndex >= 0 && nextIndex < this.queue.length) {
        this.playAt(nextIndex)
      } else {
        // 队列放到底：停在最后一首的结尾，别把进度条打回 0，看起来像是又从开头放了一遍
        this.playing = false
        this.positionMs = this.duration
      }
    },
    onEnded() {
      if (this.playMode === 'single') {
        this.positionMs = 0
        this.playing = true
        return
      }
      this.next()
    },
    prev() {
      if (this.history.length) {
        const index = this.history.pop() as number
        this.currentIndex = index
        this.positionMs = 0
        this.playing = true
        if (this.playMode === 'shuffle') this.shuffleCursor = this.shuffleOrder.indexOf(index)
        return
      }
      const list = this.playOrder
      const pos = list.indexOf(this.currentIndex)
      const prevIndex = pos > 0 ? list[pos - 1] : pos < 0 && this.currentIndex > 0 ? this.currentIndex - 1 : null
      if (prevIndex != null) this.playAt(prevIndex)
    },
    togglePlay() {
      if (!this.queue.length) return
      if (this.currentIndex < 0) {
        this.playAt(this.playMode === 'shuffle' ? this.shuffleOrder[0] ?? 0 : 0)
        return
      }
      this.playing = !this.playing
    },
  },
})
