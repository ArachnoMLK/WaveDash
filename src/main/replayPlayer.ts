// Brawlhalla replay player: the real game's code, run on our harness (Harness.swf), started hidden when WaveDash
// starts, so a replay opens in about a second. It idles at a few frames per second while hidden.
// Install: WaveDash never ships or downloads game files. "Install the player" copies the user's own Steam
// Brawlhalla (read only) to %LOCALAPPDATA%\WaveDash\ReplayPlayer\<version>, adds Harness.swf (bundled with
// WaveDash) and its own AIR descriptor, and runs the game's captive AIR runtime renamed WaveDashPlayer.exe.
// The copy keeps playing replays of its version after a Brawlhalla patch; the Steam folder is never written.
// Control: JSON lines over TCP 127.0.0.1 (the harness CommandServer). Placement: a small PowerShell helper
// (Win32) makes the player window an owned window of WaveDash (always just above it, minimized with it)
// and moves it, in physical pixels, over the rectangle the Replays tab reserves for it.
import { app, BrowserWindow, dialog, ipcMain, screen } from 'electron'
import { ChildProcess, ChildProcessWithoutNullStreams, execFile, spawn } from 'child_process'
import { createHash } from 'crypto'
import { createReadStream, existsSync, readdirSync, readFileSync, writeFileSync } from 'fs'
import { copyFile, mkdir, readdir, rename, rm, stat, writeFile } from 'fs/promises'
import { connect, Socket } from 'net'
import { homedir } from 'os'
import { dirname, join, relative, resolve } from 'path'
import { createInterface } from 'readline'
import { replayFileOf } from './plugins/manager'
import { ReplayPlayerRect, ReplayPlayerStatus } from '@shared/types'

// Development tests can run next to an installed WaveDash (another port, no bh-harness fallback).
const PORT = Number(process.env['WAVEDASH_PLAYER_PORT']) || 47831
const TITLE = 'WaveDash replay player'
const EXE = 'WaveDashPlayer.exe'

/** Game versions the bundled harness supports, by SHA-1 of BrawlhallaAir.swf (names inside the game change every patch). */
const SUPPORTED: Record<string, string> = { '52490cdf9e3c65c23ade5996a2bbfd553ddef340': '11.01' }

/** Development setup (bh-harness folder run by the AIR SDK's adl64); the installed player does not use it. */
type Config = { dir: string; adl: string }
let config: Config = { dir: '', adl: '' }
let proc: ChildProcess | null = null
let sock: Socket | null = null
let state: ReplayPlayerStatus['state'] = 'off'
let lastError = ''
let progress = 0
let current: string | null = null
let analysed = false
let hwnd = ''
let shown = false
let lastBounds = ''
let rect: ReplayPlayerRect | null = null
let getWin: () => BrowserWindow | null = () => null

const configFile = (): string => join(app.getPath('userData'), 'replay-player.json')
const installRoot = (): string => join(process.env['LOCALAPPDATA'] || join(homedir(), 'AppData', 'Local'), 'WaveDash', 'ReplayPlayer')
const kitDir = (version: string): string => join(app.isPackaged ? process.resourcesPath : app.getAppPath(), 'resources', 'replay-player', version)

/** Installed player (newest version first): a folder with WaveDashPlayer.exe and Harness.swf. */
function installed(): { version: string; dir: string } | null {
  try {
    const vs = readdirSync(installRoot()).filter((v) => /^\d+\.\d+$/.test(v) && existsSync(join(installRoot(), v, EXE)) && existsSync(join(installRoot(), v, 'Harness.swf')))
    vs.sort((a, b) => b.localeCompare(a, undefined, { numeric: true }))
    return vs.length ? { version: vs[0], dir: join(installRoot(), vs[0]) } : null
  } catch { return null }
}

/** bh-harness folder: has harness/application-wavedash.xml and runtime-11.01/Harness.swf. */
const dirOk = (d: string): boolean => !!d && existsSync(join(d, 'harness', 'application-wavedash.xml')) && existsSync(join(d, 'runtime-11.01', 'Harness.swf'))

/** adl64.exe of an AIR SDK: in the bh-harness folder, or in %USERPROFILE%\AIRSDKs\<sdk>\bin. */
function findAdl(dir: string): string {
  const cands = [join(dir, 'airsdk', 'bin', 'adl64.exe')]
  const sdks = join(homedir(), 'AIRSDKs')
  try { for (const n of readdirSync(sdks).sort().reverse()) cands.push(join(sdks, n, 'bin', 'adl64.exe')) } catch { /* no SDK folder */ }
  return cands.find((c) => existsSync(c)) ?? ''
}

function loadConfig(): void {
  try { config = { ...config, ...JSON.parse(readFileSync(configFile(), 'utf8')) } } catch { /* first start */ }
  // Development setup: bh-harness next to the WaveDash folder.
  if (process.env['WAVEDASH_NO_DEV_PLAYER']) { config = { dir: '', adl: '' }; return }
  if (!dirOk(config.dir)) { const guess = resolve(process.cwd(), '..', 'bh-harness'); if (dirOk(guess)) config.dir = guess }
  if (!config.adl || !existsSync(config.adl)) config.adl = findAdl(config.dir)
}
const devOk = (): boolean => dirOk(config.dir) && !!config.adl

export function status(): ReplayPlayerStatus {
  const inst = installed()
  return { state, error: lastError || undefined, replay: current, analysed, progress, version: inst?.version ?? (devOk() ? '11.01' : undefined), installed: !!inst || devOk() }
}
const notify = (): void => { getWin()?.webContents.send('replayPlayer:status', status()) }
const setState = (s: ReplayPlayerStatus['state'], err = ''): void => { state = s; lastError = err; notify() }

/* ---------- Install from the user's Steam Brawlhalla ---------- */
const isGameDir = (d: string): boolean => existsSync(join(d, 'BrawlhallaAir.swf')) && existsSync(join(d, 'Brawlhalla.exe')) && existsSync(join(d, 'META-INF', 'AIR', 'extensions'))

/** Steam libraries (registry SteamPath + libraryfolders.vdf), then the usual places. */
async function findGameDir(): Promise<string> {
  const roots = new Set<string>(['C:\\Program Files (x86)\\Steam', 'C:\\Program Files\\Steam'])
  const reg = await new Promise<string>((res) => execFile('reg', ['query', 'HKCU\\Software\\Valve\\Steam', '/v', 'SteamPath'], { windowsHide: true }, (_e, out) => res(String(out ?? ''))))
  const m = /SteamPath\s+REG_SZ\s+(.+)/.exec(reg)
  if (m) roots.add(m[1].trim().replace(/\//g, '\\'))
  for (const r of [...roots]) {
    try {
      const vdf = readFileSync(join(r, 'steamapps', 'libraryfolders.vdf'), 'utf8')
      for (const x of vdf.matchAll(/"path"\s+"([^"]+)"/g)) roots.add(x[1].replace(/\\\\/g, '\\'))
    } catch { /* no library file there */ }
  }
  for (const r of roots) { const d = join(r, 'steamapps', 'common', 'Brawlhalla'); if (isGameDir(d)) return d }
  return ''
}

const sha1 = (f: string): Promise<string> => new Promise((res, rej) => {
  const h = createHash('sha1')
  createReadStream(f).on('data', (b) => h.update(b)).on('end', () => res(h.digest('hex'))).on('error', rej)
})

async function listFiles(dir: string): Promise<{ rel: string; size: number }[]> {
  const out: { rel: string; size: number }[] = []
  const walk = async (d: string): Promise<void> => {
    for (const e of await readdir(d, { withFileTypes: true })) {
      const p = join(d, e.name)
      if (e.isDirectory()) await walk(p)
      else if (e.isFile()) out.push({ rel: relative(dir, p), size: (await stat(p)).size })
    }
  }
  await walk(dir)
  return out
}

/** AIR descriptor of the player: our own id (so its own app storage, never the real game's), only the 3 native
 *  extensions it needs, hidden borderless window. The captive runtime wants <filename> = the exe name. */
const DESCRIPTOR = `<?xml version="1.0" encoding="utf-8" ?>
<application xmlns="http://ns.adobe.com/air/application/51.0">
  <id>WaveDashReplayPlayer</id>
  <versionNumber>1.0</versionNumber>
  <filename>WaveDashPlayer</filename>
  <architecture>64</architecture>
  <name>WaveDash replay player</name>
  <extensions>
    <extensionID>WindowsExtensionWrapper</extensionID>
    <extensionID>DesktopExtension</extensionID>
    <extensionID>SoundEngineExtension</extensionID>
  </extensions>
  <supportedProfiles>extendedDesktop</supportedProfiles>
  <initialWindow>
    <title>${TITLE}</title>
    <content>Harness.swf</content>
    <systemChrome>none</systemChrome>
    <transparent>false</transparent>
    <visible>false</visible>
    <renderMode>direct</renderMode>
  </initialWindow>
</application>
`

let installing = false
async function install(): Promise<ReplayPlayerStatus> {
  if (installing) return status()
  installing = true
  try {
    let src = await findGameDir()
    if (!src) {
      const w = getWin()
      const opts = { title: 'Brawlhalla', properties: ['openDirectory' as const] }
      const r = w ? await dialog.showOpenDialog(w, opts) : await dialog.showOpenDialog(opts)
      if (r.canceled || !r.filePaths[0]) return status()
      src = r.filePaths[0]
      if (!isGameDir(src)) { setState('missing', 'not-game'); return status() }
    }
    const version = SUPPORTED[await sha1(join(src, 'BrawlhallaAir.swf'))]
    if (!version || !existsSync(join(kitDir(version), 'Harness.swf'))) { setState('missing', 'unsupported'); return status() }
    stopPlayer()
    progress = 0
    setState('installing')
    const dest = join(installRoot(), version), tmp = dest + '.partial'
    await rm(tmp, { recursive: true, force: true })
    const files = await listFiles(src)
    const total = files.reduce((n, f) => n + f.size, 0) || 1
    let done = 0, last = 0
    for (const f of files) {
      await mkdir(dirname(join(tmp, f.rel)), { recursive: true })
      await copyFile(join(src, f.rel), join(tmp, f.rel))
      done += f.size
      if (Date.now() - last > 250) { last = Date.now(); progress = done / total; notify() }
    }
    await copyFile(join(kitDir(version), 'Harness.swf'), join(tmp, 'Harness.swf'))
    await rename(join(tmp, 'Brawlhalla.exe'), join(tmp, EXE))
    await writeFile(join(tmp, 'META-INF', 'AIR', 'application.xml'), DESCRIPTOR)
    await writeFile(join(tmp, 'wavedash-player.json'), JSON.stringify({ version, source: src, installed: new Date().toISOString() }))
    await rm(dest, { recursive: true, force: true })
    await rename(tmp, dest)
    progress = 1
    installing = false
    setState('off')
    startPlayer()
  } catch (e) {
    setState('missing', (e as Error).message)
  } finally { installing = false }
  return status()
}

async function uninstall(): Promise<ReplayPlayerStatus> {
  stopPlayer()
  await new Promise((r) => setTimeout(r, 2000))
  try { await rm(installRoot(), { recursive: true, force: true }) } catch (e) { lastError = (e as Error).message }
  setState('missing', lastError)
  return status()
}

/* ---------- Win32 helper (one PowerShell process, compiled once) ---------- */
/** Only makes the player window an owned window of WaveDash (placement goes through AIR itself, see place). */
const HELPER = `
Add-Type @"
using System; using System.Text; using System.Runtime.InteropServices;
public static class WdWin {
  public delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr p);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern IntPtr SetWindowLongPtr(IntPtr h, int i, IntPtr v);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int w, int hh, uint f);
  public static IntPtr Find(string title) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, p) => { var sb = new StringBuilder(256); GetWindowText(h, sb, 256); if (sb.ToString() == title) { found = h; return false; } return true; }, IntPtr.Zero);
    return found;
  }
}
"@
# Physical pixels: without this, Windows scales the coordinates of a DPI-unaware process a second time.
[void][WdWin]::SetProcessDPIAware()
[Console]::Out.WriteLine("ok")
while ($true) {
  $l = [Console]::In.ReadLine(); if ($l -eq $null) { break }
  $a = $l.Split(' ')
  try {
    switch ($a[0]) {
      'find' { [Console]::Out.WriteLine("hwnd " + [WdWin]::Find(($a[1..($a.Length-1)] -join ' ')).ToInt64()) }
      'own' { [void][WdWin]::SetWindowLongPtr([IntPtr][long]$a[1], -8, [IntPtr][long]$a[2]); [Console]::Out.WriteLine("owned") }
      'place' { [void][WdWin]::SetWindowPos([IntPtr][long]$a[1], [IntPtr]::Zero, [int]$a[2], [int]$a[3], [int]$a[4], [int]$a[5], 0x0014); [Console]::Out.WriteLine("placed") }
    }
  } catch { [Console]::Out.WriteLine("error " + $_) }
}
`
let helper: ChildProcessWithoutNullStreams | null = null
let helperWaiters: ((line: string) => void)[] = []

function helperCall(line: string): Promise<string> {
  if (!helper || helper.exitCode !== null) {
    // Script in a file, so stdin carries only the commands.
    const script = join(app.getPath('userData'), 'replay-player-helper.ps1')
    writeFileSync(script, HELPER)
    helper = spawn('powershell.exe', ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', script], { windowsHide: true })
    helperWaiters = [() => undefined]                               // first line: "ok" once compiled
    createInterface({ input: helper.stdout }).on('line', (l) => { const w = helperWaiters.shift(); if (w) w(l.trim()) })
    helper.on('exit', () => { helper = null; for (const w of helperWaiters) w('error exit'); helperWaiters = [] })
  }
  return new Promise((res) => { helperWaiters.push(res); helper!.stdin.write(line + '\r\n') })
}

async function findWindow(): Promise<string> {
  if (hwnd) return hwnd
  for (let i = 0; i < 20 && !hwnd; i++) {
    const r = await helperCall(`find ${TITLE}`)
    const h = /^hwnd (\d+)/.exec(r)?.[1]
    if (h && h !== '0') hwnd = h
    else await new Promise((r2) => setTimeout(r2, 500))
  }
  const w = getWin()
  if (hwnd && w) await helperCall(`own ${hwnd} ${w.getNativeWindowHandle().readBigUInt64LE(0)}`)
  return hwnd
}

/* ---------- Harness process and command channel ---------- */
const waiters = new Map<string, ((m: Record<string, unknown>) => void)[]>()
function send(msg: Record<string, unknown>): void { if (sock && !sock.destroyed) sock.write(JSON.stringify(msg) + '\n') }
function waitFor(event: string, ms: number): Promise<Record<string, unknown> | null> {
  return new Promise((res) => {
    const list = waiters.get(event) ?? []
    const done = (m: Record<string, unknown> | null): void => { clearTimeout(timer); const l = waiters.get(event); if (l) waiters.set(event, l.filter((x) => x !== fn)); res(m) }
    const fn = (m: Record<string, unknown>): void => done(m)
    const timer = setTimeout(() => done(null), ms)
    list.push(fn); waiters.set(event, list)
  })
}

function onMessage(m: Record<string, unknown>): void {
  const ev = String(m.event ?? '')
  if (ev === 'hello') { if (m.ready) { setState('ready'); void place(rect) } }
  else if (ev === 'ready') { setState('ready'); void place(rect) }
  else if (ev === 'opened') { current = String(m.path); analysed = false; notify() }
  else if (ev === 'analysed') { analysed = true; notify() }
  for (const fn of waiters.get(ev) ?? []) fn(m)
}

function connectLoop(tries = 0): void {
  if (!proc) return
  const s = connect(PORT, '127.0.0.1')
  s.setEncoding('utf8')
  let buf = ''
  s.on('connect', () => { sock = s })
  s.on('data', (d: string) => {
    buf += d
    let i: number
    while ((i = buf.indexOf('\n')) >= 0) { const line = buf.slice(0, i); buf = buf.slice(i + 1); try { onMessage(JSON.parse(line)) } catch { /* not JSON */ } }
  })
  s.on('error', () => { /* retried below */ })
  s.on('close', () => {
    if (sock === s) sock = null
    if (proc && tries < 240) setTimeout(() => connectLoop(tries + 1), 500)
  })
}

/** Starts the hidden player (WaveDash startup). Does nothing when it is not installed. */
export function startPlayer(): void {
  if (proc || installing) return
  loadConfig()
  if (!installed() && !devOk()) { setState('missing'); return }
  setState('loading')
  // A player left over by a WaveDash that did not quit cleanly still holds the port: ask it to quit first.
  const probe = connect(PORT, '127.0.0.1')
  let launched = false
  const go = (wait: number): void => { if (launched) return; launched = true; probe.destroy(); setTimeout(launch, wait) }
  probe.on('connect', () => { probe.write('{"cmd":"quit"}\n'); go(2000) })
  probe.on('error', () => go(0))
  setTimeout(() => go(0), 1500)
}

function launch(): void {
  if (proc) return
  const inst = installed()
  let p: ChildProcess
  if (inst) {
    p = spawn(join(inst.dir, EXE), ['host=1', `port=${PORT}`], { cwd: inst.dir, windowsHide: true, stdio: 'ignore' })
  } else {
    const ext = join(config.dir, 'exp1', 'ext')
    const args = ['-nodebug', '-profile', 'extendedDesktop', ...(existsSync(ext) ? ['-extdir', ext] : []),
      join(config.dir, 'harness', 'application-wavedash.xml'), join(config.dir, 'runtime-11.01'), '--', 'host=1', `port=${PORT}`]
    p = spawn(config.adl, args, { cwd: join(config.dir, 'harness'), windowsHide: true, stdio: 'ignore' })
  }
  proc = p
  hwnd = ''; current = null; shown = false
  p.on('error', (e) => { proc = null; setState('error', e.message) })
  p.on('exit', (code) => { if (proc === p) { proc = null; sock = null; hwnd = ''; current = null; setState('error', `player stopped (${code})`) } })
  setTimeout(() => connectLoop(), 1500)
}

export function stopPlayer(): void {
  send({ cmd: 'quit' })
  const p = proc
  proc = null
  setTimeout(() => { try { if (p && p.exitCode === null) p.kill() } catch { /* already gone */ } }, 1500)
  try { helper?.stdin.end() } catch { /* closed */ }
}

/** Puts the player window over `rect` (CSS pixels of the WaveDash page), or hides it. */
async function place(r: ReplayPlayerRect | null): Promise<void> {
  rect = r
  const w = getWin()
  if (!w || !proc || state !== 'ready') return
  if (!r || w.isMinimized() || !w.isVisible()) {
    if (shown) { shown = false; send({ cmd: 'window', visible: false }) }
    return
  }
  // Owned by WaveDash: always just above it, minimized and hidden with it.
  if (!(await findWindow())) return
  const zoom = w.webContents.getZoomFactor()
  const cb = w.getContentBounds()
  const dip = { x: Math.round(cb.x + r.x * zoom), y: Math.round(cb.y + r.y * zoom), width: Math.round(r.width * zoom), height: Math.round(r.height * zoom) }
  // AIR is DPI-unaware: Windows gives it coordinates scaled by the system DPI (primary display), and the game only
  // follows a size it set itself (an outside resize leaves its stage at the old size). So: physical pixels / system scale,
  // applied by AIR through the window command.
  const px = screen.dipToScreenRect(w, dip), k = screen.getPrimaryDisplay().scaleFactor || 1
  const ax = Math.round(px.x / k), ay = Math.round(px.y / k), aw = Math.round(px.width / k), ah = Math.round(px.height / k)
  const key = `${ax},${ay},${aw},${ah}`
  if (key !== lastBounds || !shown) { lastBounds = key; send({ cmd: 'window', x: ax, y: ay, width: aw, height: ah, ...(shown ? {} : { visible: true }) }) }
  shown = true
}

async function open(accountId: number, file: string): Promise<{ ok: boolean; error?: string }> {
  const path = replayFileOf(accountId, file)
  if (!path) return { ok: false, error: 'replay file not found' }
  if (state !== 'ready') return { ok: false, error: state === 'missing' || state === 'installing' ? 'player not installed' : 'player still loading' }
  const reply = waitFor('opened', 8000), fail = waitFor('error', 8000)
  send({ cmd: 'open', path })
  const r = await Promise.race([reply, fail])
  if (!r) return { ok: false, error: 'no answer from the player' }
  if (r.event === 'error') return { ok: false, error: String(r.message) }
  return { ok: true }
}

function close(): void {
  shown = false; rect = null; current = null; analysed = false
  send({ cmd: 'close' })
  notify()
}

export function registerReplayPlayer(win: () => BrowserWindow | null): void {
  getWin = win
  ipcMain.handle('replayPlayer:status', () => status())
  ipcMain.handle('replayPlayer:open', (_e, accountId: number, file: string) => open(Number(accountId), String(file)))
  ipcMain.handle('replayPlayer:place', (_e, r: ReplayPlayerRect | null) => place(r && Number.isFinite(r.x) ? { x: +r.x, y: +r.y, width: +r.width, height: +r.height } : null))
  ipcMain.handle('replayPlayer:close', () => close())
  ipcMain.handle('replayPlayer:command', (_e, cmd: string, args?: Record<string, unknown>) => {
    if (['pause', 'seek', 'speed'].includes(String(cmd))) send({ ...(args ?? {}), cmd: String(cmd) })
  })
  ipcMain.handle('replayPlayer:install', () => install())
  ipcMain.handle('replayPlayer:uninstall', () => uninstall())
  // The window moves or changes size: the player follows (it is owned by WaveDash, so it already stays above it).
  const w = win()
  if (w) {
    const follow = (): void => { void place(rect) }
    w.on('move', follow); w.on('resize', follow); w.on('restore', follow); w.on('show', follow)
    w.on('minimize', () => { if (shown) { shown = false; send({ cmd: 'window', visible: false }) } })
    w.on('hide', () => { if (shown) { shown = false; send({ cmd: 'window', visible: false }) } })
  }
  startPlayer()
}
