/** 壁纸清单：图片放在 public/wallpapers 下，随前端一起打进包里。
 *  mode 只表示"这张配浅色还是深色更好看"，不限制用户选：两种模式都能用任意一张。
 *  主题里的 data-palette 1..5 按 AUTO 表各配一张，选主题就自动换背景，省得自己挑。 */
export interface Wallpaper {
  id: string
  name: string
  mode: 'light' | 'dark'
}

export const WALLPAPERS: Wallpaper[] = [
  { id: 'light-ink', name: '水墨', mode: 'light' },
  { id: 'light-glow', name: '柔光', mode: 'light' },
  { id: 'light-window', name: '窗棂', mode: 'light' },
  { id: 'light-starry', name: '星野', mode: 'light' },
  { id: 'light-bamboo', name: '竹林', mode: 'light' },
  { id: 'light-lake', name: '静水', mode: 'light' },
  { id: 'dark-ink', name: '水墨', mode: 'dark' },
  { id: 'dark-glow', name: '柔光', mode: 'dark' },
  { id: 'dark-window', name: '窗棂', mode: 'dark' },
  { id: 'dark-starry', name: '星野', mode: 'dark' },
  { id: 'dark-bamboo', name: '竹林', mode: 'dark' },
  { id: 'dark-lake', name: '静水', mode: 'dark' },
]

/** 懒人映射：配色 1..5 各配一张与色调最接近的图 */
export const AUTO_WALL: Record<'light' | 'dark', string[]> = {
  light: ['light-ink', 'light-bamboo', 'light-glow', 'light-window', 'light-lake'],
  dark: ['dark-ink', 'dark-glow', 'dark-window', 'dark-bamboo', 'dark-starry'],
}

export function wallpaperUrl(id: string): string {
  return `/wallpapers/${id}.jpg`
}

export function findWallpaper(id: string): Wallpaper | undefined {
  return WALLPAPERS.find((w) => w.id === id)
}
