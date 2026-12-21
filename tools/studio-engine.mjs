// Prepares the Studio binaries in resources/studio:
//   engine/     BrawlRender.exe (built from the "engine" folder of the BrawlStudio repository)
//   vgmstream/  Wwise music decoder (latest official release)
// Usage: npm run studio:engine   (BRAWLSTUDIO_DIR = BrawlStudio repository folder, default ../BrawlStudio)
import { execFileSync } from 'child_process'
import { copyFileSync, existsSync, mkdirSync, rmSync, writeFileSync } from 'fs'
import { join, resolve } from 'path'

const root = resolve(import.meta.dirname, '..')
const out = join(root, 'resources', 'studio')
const source = join(resolve(process.env.BRAWLSTUDIO_DIR ?? join(root, '..', 'BrawlStudio')), 'engine')

if (!existsSync(join(source, 'Cargo.toml'))) {
  console.error(`Engine not found: ${source}\nClone BrawlStudio next to WaveDash or set BRAWLSTUDIO_DIR.`)
  process.exit(1)
}

console.log('1/2 Building the render engine…')
execFileSync('cargo', ['build', '--release', '--locked'], { cwd: source, stdio: 'inherit' })
rmSync(join(out, 'engine'), { recursive: true, force: true })
mkdirSync(join(out, 'engine'), { recursive: true })
copyFileSync(join(source, 'target', 'release', 'BrawlRender.exe'), join(out, 'engine', 'BrawlRender.exe'))

console.log('2/2 Downloading vgmstream…')
const rel = await (await fetch('https://api.github.com/repos/vgmstream/vgmstream/releases/latest')).json()
const asset = rel.assets.find((a) => a.name === 'vgmstream-win64.zip')
if (!asset) throw new Error('vgmstream-win64.zip archive missing from the latest release')
const zip = join(out, 'vgmstream.zip')
writeFileSync(zip, Buffer.from(await (await fetch(asset.browser_download_url)).arrayBuffer()))
rmSync(join(out, 'vgmstream'), { recursive: true, force: true })
execFileSync('powershell', ['-NoProfile', '-Command', `Expand-Archive -LiteralPath '${zip}' -DestinationPath '${join(out, 'vgmstream')}' -Force`], { stdio: 'inherit' })
rmSync(zip, { force: true })
console.log(`Ready: ${out} (vgmstream ${rel.tag_name})`)
