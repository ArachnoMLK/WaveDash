// Replay player: the match is simulated by ReplayEngine.exe (src-tauri/src/replay.rs) and drawn here by matchPlayer.js.
// Brawlhalla is not started. What the simulator refuses can still be watched with the game copy (GamePlayerView).
import { PointerEvent, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import { ReplayFilm, ReplayGames } from '@shared/types'
import { useApp } from '../lib/AppContext'
import { Film, MatchPlayer, matchPlayer } from '../lib/matchPlayer'
import { GamePlayerView } from './GamePlayerView'

export interface ReplayRef { id: string; title: string; sub?: string }
/** `index` may step outside `replays` when `canPrev` / `canNext` say another page has more (the page loads it). */
export interface ReplayViewProps {
  accountId: number; replays: ReplayRef[]; index: number; onIndex: (i: number) => void; onBack: () => void
  canPrev: boolean; canNext: boolean; position: string
}

const HOST = 'http://film.localhost/'
const SPEEDS = [0.25, 0.5, 1, 1.5, 2, 4]
/** Match types the simulator does not know yet; the game copy plays them. */
const TYPES = ['mode', 'settings', 'bots', 'legends']
const clock = (ms: number): string => { const s = Math.max(0, Math.floor(ms / 1000)); return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}` }
/** Preferences of the player, kept on this computer. */
const saved = { volume: 0.8, music: 0, speed: 1 }
try { Object.assign(saved, JSON.parse(localStorage.getItem('wd.replay') ?? '{}')) } catch { /* optional */ }
const save = (p: Partial<typeof saved>): void => { Object.assign(saved, p); try { localStorage.setItem('wd.replay', JSON.stringify(saved)) } catch { /* optional */ } }

export function ReplayPlayerView(props: ReplayViewProps): JSX.Element {
  const [game, setGame] = useState<string | null>(null)
  const id = props.replays[props.index]?.id
  // The game copy is only for the replay it was asked for.
  return id && game === id ? <GamePlayerView {...props} /> : <SimulatedView {...props} onGame={() => setGame(id ?? null)} />
}

function SimulatedView({ accountId, replays, index, onIndex, onBack, canPrev, canNext, position, onGame }: ReplayViewProps & { onGame: () => void }): JSX.Element {
  const { t, settings } = useApp()
  const root = useRef<HTMLDivElement>(null)
  const box = useRef<HTMLDivElement>(null)
  const line = useRef<HTMLDivElement>(null)
  const hand = useRef<HTMLSpanElement>(null)
  const time = useRef<HTMLSpanElement>(null)
  const player = useRef<MatchPlayer | null>(null)
  const [height, setHeight] = useState<number | null>(null)
  const [film, setFilm] = useState<Film | null>(null)
  const [length, setLength] = useState(1)
  const [exact, setExact] = useState(true)
  const [err, setErr] = useState<Extract<ReplayFilm, { ok: false }> | null>(null)
  const [playing, setPlaying] = useState(false)
  const [volume, setVolume] = useState(saved.volume)
  const [music, setMusic] = useState(saved.music)
  const [speed, setSpeed] = useState(saved.speed)
  const [silent, setSilent] = useState(false)
  const [again, setAgain] = useState(0)
  const [games, setGames] = useState<ReplayGames | null>(null)
  const cur = replays[index]

  // The player fills the page down to the bottom of the window (measured, the page head height varies).
  useLayoutEffect(() => {
    const fit = (): void => { const el = root.current; if (el) setHeight(Math.max(420, Math.floor(window.innerHeight - el.getBoundingClientRect().top - 20))) }
    fit()
    window.addEventListener('resize', fit)
    return () => window.removeEventListener('resize', fit)
  }, [games])

  const loadGames = useCallback(() => void window.api.replay.status().then(setGames), [])
  useEffect(() => { loadGames(); return window.api.replay.onStatus((s) => setGames((g) => g && { ...g, keeping: s.keeping })) }, [loadGames])
  useEffect(() => () => { void window.api.replay.close() }, [])

  useEffect(() => {
    if (!cur || !box.current) return
    let alive = true
    let p: MatchPlayer | null = null
    const canvas = document.createElement('canvas')
    const size = (): void => {
      const el = box.current
      if (!el) return
      const w = Math.min(el.clientWidth, el.clientHeight * 16 / 9), r = window.devicePixelRatio
      canvas.width = Math.max(16, Math.round(w * r)); canvas.height = Math.max(9, Math.round(w * 9 / 16 * r))
      canvas.style.width = `${w}px`; canvas.style.height = `${w * 9 / 16}px`
      p?.draw()
    }
    const watch = new ResizeObserver(size)
    setErr(null); setFilm(null); setPlaying(false); setSilent(false)
    void (async () => {
      try {
        const f = await window.api.replay.open(accountId, cur.id, true)
        if (!alive) return
        if (!f.ok) { if (f.error !== 'given up') setErr(f); return }
        const base = `${HOST}${f.film}`
        const d = await (await fetch(`${base}/json`)).json() as Film
        if (!alive) return
        d.images = Array.from({ length: f.images }, (_, i) => `${base}/image/${i}`)
        if (d.sound) d.sound.files = Array.from({ length: f.sounds }, (_, i) => `${base}/sound/${i}`)
        p = matchPlayer(canvas, d, {
          sound: true, volume: saved.volume, music: saved.music, words: { damage: t('rp.damage'), goal: t('rp.goal'), goals: t('rp.goals') },
          onDraw: (k) => {
            if (!p) return
            if (hand.current) hand.current.style.left = `${100 * k / p.length}%`
            if (time.current) time.current.textContent = `${clock(p.timeAt(k))} / ${clock(p.timeAt(p.length - 1))}`
          },
          onState: (on) => { if (alive) setPlaying(on) }
        })
        await p.ready
        if (!alive) return
        box.current?.prepend(canvas)
        size()
        watch.observe(box.current!)
        p.speed = saved.speed
        player.current = p
        setLength(p.length); setExact(f.same !== false); setFilm(d)
        p.seek(0)
        p.play()
        if (saved.music > 0) void tune(p, cur.id)
      } catch (e) { if (alive) setErr({ ok: false, error: 'engine', detail: String(e) }) }
    })()
    return () => { alive = false; watch.disconnect(); player.current = null; p?.destroy(); canvas.remove() }
  }, [accountId, cur?.id, again])

  // The music is read only when somebody wants it.
  const tuned = useRef<MatchPlayer | null>(null)
  const tune = async (p: MatchPlayer, id: string): Promise<void> => {
    if (tuned.current === p) return
    tuned.current = p
    const m = await window.api.replay.tune(accountId, id)
    if (player.current !== p) return
    if (m.ok && m.file) p.setTune({ file: HOST + m.file, start: m.start ?? 0, length: m.length ?? 0 }); else setSilent(true)
  }
  const pick = {
    volume: (v: number): void => { save({ volume: v }); setVolume(v); if (player.current) player.current.volume = v },
    music: (v: number): void => { save({ music: v }); setMusic(v); const p = player.current; if (p) { p.music = v; if (v > 0 && cur) void tune(p, cur.id) } },
    speed: (v: number): void => { save({ speed: v }); setSpeed(v); if (player.current) player.current.speed = v }
  }
  const toggle = (): void => { const p = player.current; if (p) { if (p.playing) p.pause(); else p.play() } }
  const move = (steps: number): void => { const p = player.current; p?.seek(Math.max(0, Math.min(p.length - 1, p.tick + steps))) }
  const slide = (e: PointerEvent): void => {
    if (e.type === 'pointerdown') line.current?.setPointerCapture(e.pointerId); else if (!(e.buttons & 1)) return
    const p = player.current, r = line.current?.getBoundingClientRect()
    if (p && r) p.seek(Math.floor(Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)) * (p.length - 1)))
  }

  useEffect(() => {
    const key = (e: KeyboardEvent): void => {
      const el = e.target as HTMLElement
      if (['INPUT', 'SELECT', 'TEXTAREA'].includes(el?.tagName) || e.ctrlKey || e.altKey) return
      if (e.key === ' ') { if (el?.tagName !== 'BUTTON') toggle(); else return }
      else if (e.key === 'ArrowLeft') move(e.shiftKey ? -1 : -300)
      else if (e.key === 'ArrowRight') move(e.shiftKey ? 1 : 300)
      else if (e.key === 'PageUp' && canPrev) onIndex(index - 1)
      else if (e.key === 'PageDown' && canNext) onIndex(index + 1)
      else if (e.key === 'Escape') onBack()
      else return
      e.preventDefault()
    }
    window.addEventListener('keydown', key)
    return () => window.removeEventListener('keydown', key)
  }, [index, canPrev, canNext, onIndex, onBack])

  const version = err?.version ?? '?'
  const message = !err ? (film ? null : t('rp.preparing'))
    : err.error === 'game' ? t('rp.needGame', { version })
    : err.error === 'patch' ? t('rp.oldVersion', { version })
    : err.error === 'build' ? t('rp.firstBuild')
    : TYPES.includes(err.error) ? t('rp.newType')
    : ['file', 'empty', 'length'].includes(err.error) ? t('rp.damaged')
    : t('rp.error', { error: err.detail || err.error })
  const addGame = async (): Promise<void> => { const r = await window.api.replay.add(); if (r.ok) { setAgain((n) => n + 1); loadGames() } else if (r.error) setErr((e) => e && { ...e, detail: r.error }) }
  const later = `wd.replay.later.${games?.steam}`
  const [hidden, hide] = useState(false)
  const offer = games?.steam && (games.keeping !== null || (games.size > 0 && !hidden && !localStorage.getItem(later)))
  const keep = async (): Promise<void> => { const r = await window.api.replay.keep(); loadGames(); if (!r.ok) hide(true) }

  return (
    <div ref={root} className="replay-player" style={height ? { height } : undefined}>
      <div className="replay-head">
        <button className="btn" onClick={onBack}>← {t('rp.back')}</button>
        <div className="grow replay-title">
          <b>{cur?.title ?? ''}</b>
          {cur?.sub && <span className="small muted">{cur.sub}</span>}
        </div>
        <span className="small muted">{position}</span>
      </div>
      {offer && <div className="replay-keep small">
        {games.keeping !== null
          ? <><span>{t('rp.keeping', { version: games.steam!, pct: Math.round(games.keeping * 100) })}</span><div className="replay-progress"><div style={{ width: `${games.keeping * 100}%` }} /></div></>
          : <><span className="grow">{t('rp.keep', { version: games.steam!, size: (games.size / 1e9).toLocaleString(settings.lang, { maximumFractionDigits: 1 }) })}</span>
            <button className="btn small primary" onClick={() => void keep()}>{t('rp.keepNow')}</button>
            <button className="btn small" onClick={() => { try { localStorage.setItem(later, '1') } catch { /* optional */ } hide(true) }}>{t('rp.keepLater')}</button></>}
      </div>}
      <div className="replay-stage">
        <button className="replay-arrow" disabled={!canPrev} aria-label={t('rp.prev')} title={t('rp.prev')} onClick={() => onIndex(index - 1)}>‹</button>
        <div ref={box} className="replay-box" onClick={(e) => { if ((e.target as HTMLElement).tagName === 'CANVAS') toggle() }}>
          {message && <div className="replay-msg" role="status">
            <p>{message}</p>
            {err?.error === 'game' && <>
              <p className="small muted">{err.detail === 'not-game' ? t('rp.notGame') : t('rp.needGameHelp')}</p>
              <button className="btn primary" onClick={() => void addGame()}>{t('rp.addGame')}</button>
            </>}
            {err && [...TYPES, 'build'].includes(err.error) && <button className="btn primary" onClick={onGame}>{t('rp.useGame')}</button>}
          </div>}
        </div>
        <button className="replay-arrow" disabled={!canNext} aria-label={t('rp.next')} title={t('rp.next')} onClick={() => onIndex(index + 1)}>›</button>
      </div>
      <div className={`replay-bar${film ? '' : ' off'}`}>
        <button className="btn replay-play" onClick={toggle}>{t(playing ? 'rp.pause' : 'rp.play')}</button>
        <div ref={line} className="replay-line" onPointerDown={slide} onPointerMove={slide}>
          {film?.file.map(([ms, who], i) => <i key={i} title={t(film.goals ? 'rp.goalOf' : 'rp.koOf', { name: film.players[who], time: clock(ms) })}
            style={{ left: `${100 * (ms - film.t0) / 16 / length}%`, background: film.colors[film.teams ? film.teams[who] - 1 : who % film.colors.length] }} />)}
          <span ref={hand} className="replay-hand" />
        </div>
        <span ref={time} className="replay-time small">0:00</span>
        <select value={speed} aria-label={t('rp.speed')} title={t('rp.speed')} onChange={(e) => pick.speed(+e.target.value)}>{SPEEDS.map((s) => <option key={s} value={s}>{s}×</option>)}</select>
        <label className="small muted">{t('rp.sound')}<input type="range" min={0} max={1} step={0.05} value={volume} onChange={(e) => pick.volume(+e.target.value)} /></label>
        <label className="small muted" title={silent ? t('rp.noMusic') : undefined}>{t('rp.music')}<input type="range" min={0} max={1} step={0.05} value={music} disabled={silent} onChange={(e) => pick.music(+e.target.value)} /></label>
      </div>
      {film && !exact && <p className="small muted" role="status">{t('rp.inexact')}</p>}
    </div>
  )
}
