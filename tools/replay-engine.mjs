// Prepares resources/replay-engine/ReplayEngine.exe, the simulator of the replay player (built from the ReplayLab folder).
// Usage: npm run replay:engine   (REPLAYLAB_DIR = that folder, default ../ReplayLab)
import { execFileSync } from 'child_process'
import { copyFileSync, existsSync, mkdirSync, statSync } from 'fs'
import { join, resolve } from 'path'

const root = resolve(import.meta.dirname, '..')
const source = resolve(process.env.REPLAYLAB_DIR ?? join(root, '..', 'ReplayLab'))
const out = join(root, 'resources', 'replay-engine')
if (!existsSync(join(source, 'crates', 'host', 'Cargo.toml'))) { console.error(`Engine not found: ${source}\nSet REPLAYLAB_DIR.`); process.exit(1) }

execFileSync('cargo', ['build', '-j', '4', '--release', '--locked', '-p', 'replay-engine', '--target-dir', join(source, 'target')], { cwd: source, stdio: 'inherit' })
mkdirSync(out, { recursive: true })
copyFileSync(join(source, 'target', 'release', 'ReplayEngine.exe'), join(out, 'ReplayEngine.exe'))
console.log(`Ready: ${join(out, 'ReplayEngine.exe')} (${(statSync(join(out, 'ReplayEngine.exe')).size / 1e6).toFixed(1)} MB)`)
