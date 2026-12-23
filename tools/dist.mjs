// Windows installer: npm run dist   (options are passed on to electron-builder, e.g. -- --publish always)
// Builds the application, gathers its files in dist/app, then wraps them with electron-builder's NSIS installer. No
// Electron inside: only its installer is used, so that it replaces version 1 in place and existing copies update to it.
import { execFileSync } from 'child_process'
import { copyFileSync, cpSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync } from 'fs'
import { join, resolve } from 'path'

const root = resolve(import.meta.dirname, '..')
const app = join(root, 'dist', 'app')
const node = (file, ...args) => execFileSync(process.execPath, [join(root, 'node_modules', file), ...args], { cwd: root, stdio: 'inherit' })
const version = (file, pattern) => readFileSync(join(root, file), 'utf8').match(pattern)?.[1]

const versions = [version('package.json', /"version": "(.+?)"/), version('src-tauri/tauri.conf.json', /"version": "(.+?)"/), version('src-tauri/Cargo.toml', /^version = "(.+?)"/m)]
if (new Set(versions).size > 1) throw new Error(`Different versions in package.json, tauri.conf.json and Cargo.toml: ${versions.join(', ')}`)

node('@tauri-apps/cli/tauri.js', 'build', '--no-bundle')

rmSync(join(root, 'dist'), { recursive: true, force: true })
mkdirSync(join(app, 'resources', 'plugins'), { recursive: true })
const built = join(root, 'src-tauri', 'target', 'release')
copyFileSync(join(built, 'wavedash.exe'), join(app, 'WaveDash.exe'))
// Only the GNU toolchain needs this file: MSVC includes it in the program.
if (existsSync(join(built, 'WebView2Loader.dll'))) copyFileSync(join(built, 'WebView2Loader.dll'), join(app, 'WebView2Loader.dll'))
cpSync(join(root, 'resources'), join(app, 'resources', 'resources'), { recursive: true })
for (const f of readdirSync(join(root, 'examples')).filter((f) => f.endsWith('.wdsh'))) copyFileSync(join(root, 'examples', f), join(app, 'resources', 'plugins', f))
const ffmpeg = join(root, 'node_modules', 'ffmpeg-static')
mkdirSync(join(app, 'resources', 'resources', 'studio'), { recursive: true })
for (const f of ['ffmpeg.exe', 'ffmpeg.exe.LICENSE']) copyFileSync(join(ffmpeg, f), join(app, 'resources', 'resources', 'studio', f))
if (!existsSync(join(app, 'resources', 'resources', 'studio', 'engine', 'BrawlRender.exe'))) console.warn('Studio engine missing (npm run studio:engine): the installer is built without it.')

if (!existsSync(join(app, 'resources', 'resources', 'replay-engine', 'ReplayEngine.exe'))) throw new Error('Replay engine missing: npm run replay:engine')

const options = process.argv.slice(2)
node('electron-builder/cli.js', '--win', 'nsis', '--prepackaged', app, ...(options.length ? options : ['--publish', 'never']))
