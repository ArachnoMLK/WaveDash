/** The film of a match: see matchPlayer.js. Times are in milliseconds of the match, players are indexes in `players`. */
export interface Film {
  t0: number; colors: string[]; players: string[]; names: string[]; teams: number[] | null
  /** KOs (or goals) of the file: [time, player]. */
  file: [number, number][]
  goals: [number, number][] | null
  images: string[]
  sound?: { files: string[]; cues: [number, number, number, number][] }
  [rest: string]: unknown
}
export interface MatchPlayer {
  readonly ready: Promise<unknown>; readonly length: number; readonly tick: number; readonly playing: boolean; readonly hasSound: boolean
  speed: number; sound: boolean; volume: number; music: number
  draw(): void; play(): void; pause(): void; seek(tick: number): void; destroy(): void
  timeAt(tick: number): number; tickAt(ms: number): number
  setTune(t: { file: string; start: number; length: number }): void
}
export function matchPlayer(canvas: HTMLCanvasElement, film: Film, o: {
  hud?: boolean; sound?: boolean; volume?: number; music?: number; words?: { damage: string; goal: string; goals: string }
  onDraw?: (tick: number) => void; onState?: (playing: boolean) => void
}): MatchPlayer
