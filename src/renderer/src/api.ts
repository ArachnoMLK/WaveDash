// Bridge to the core (Rust): `window.api`, the functions the interface needs. Every request goes through one command, with a
// channel name and its arguments (see src-tauri/src/ipc.rs). Imported first by main.tsx.
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { WaveApi } from '@shared/types'

/** An `undefined` argument becomes `null`: JSON has no undefined inside a list. */
const call = <T>(channel: string, ...args: unknown[]): Promise<T> => invoke<T>('api', { channel, args: args.map((a) => a ?? null) })

/** Request carrying files: sent as one block of bytes, much faster than JSON; the header says how to cut it. */
function callFiles<T>(channel: string, files: Uint8Array[], ...args: unknown[]): Promise<T> {
  const body = new Uint8Array(files.reduce((n, f) => n + f.length, 0))
  let at = 0
  for (const f of files) { body.set(f, at); at += f.length }
  const head = JSON.stringify({ channel, args: args.map((a) => a ?? null), sizes: files.map((f) => f.length) })
  return invoke<T>('api_files', body, { headers: { 'x-wavedash': encodeURIComponent(head) } })
}

/** Event of the core; returns the function that stops listening. */
function on<T>(channel: string, cb: (payload: T) => void): () => void {
  const off = listen<T>(channel, (e) => cb(e.payload))
  return () => { void off.then((f) => f()) }
}

/** Real paths of files dropped on the page. The browser hides them: WebView2 hands the files to the core, which answers. */
let drops = 0
function pathsForFiles(files: File[]): Promise<string[]> {
  const id = String(++drops), webview = (window as unknown as { chrome?: { webview?: { postMessageWithAdditionalObjects?: (m: string, o: unknown) => void } } }).chrome?.webview
  if (!files.length || !webview?.postMessageWithAdditionalObjects) return Promise.resolve([])
  return new Promise((resolve) => {
    const finish = (paths: string[]): void => { clearTimeout(timer); void off.then((f) => f()); resolve(paths) }
    const timer = setTimeout(() => finish([]), 5000)
    const off = listen<{ id: string; paths: string[] }>('files:paths', (e) => { if (e.payload.id === id) finish(e.payload.paths) })
    void off.then(() => webview.postMessageWithAdditionalObjects!(`wavedash:files:${id}`, files))
  })
}

const api: WaveApi = {
  appInfo: () => call('app:info'),
  getSettings: () => call('settings:get'),
  setSettings: (p) => call('settings:set', p),
  listAccounts: () => call('accounts:list'),
  addAccount: (a) => call('accounts:add', a),
  removeAccount: (id) => call('accounts:remove', id),
  getSeries: (id, m, since) => call('data:series', id, m, since),
  getLatest: (id) => call('data:latest', id),
  getItems: (id) => call('data:items', id),
  refreshNow: () => call('data:refresh'),
  hasSecret: (k) => call('secret:has', k),
  setSecret: (k, v) => call('secret:set', k, v),
  deleteSecret: (k) => call('secret:delete', k),
  setZoom: (f) => void call('window:zoom', f),
  pluginsList: () => call('plugins:list'),
  pluginsBundled: () => call('plugins:bundled'),
  pluginAccountSearch: (id, query, filters) => call('plugins:accountSearch', id, query, filters),
  pluginAccountCross: (id, req, filters) => call('plugins:accountCross', id, req, filters),
  pluginAccountView: (id, filters) => call('plugins:accountView', id, filters),
  bankSearch: (query) => call('bank:search', query),
  bankSheet: (source, key) => call('bank:sheet', source, key),
  bankStats: () => call('bank:stats'),
  bankForget: (origin) => call('bank:forget', origin),
  bankExport: () => call('bank:export'),
  bankImport: () => call('bank:import'),
  pluginsCatalog: (force) => call('plugins:catalog', force),
  pluginsCatalogFetch: (id) => call('plugins:catalogFetch', id),
  pluginAccountsList: () => call('plugins:accounts'),
  pluginsPickPackage: () => call('plugins:pickPackage'),
  pluginsInspect: (path) => call('plugins:inspect', path),
  pluginsInstall: (token) => call('plugins:install', token),
  pluginsSetEnabled: (id, enabled) => call('plugins:setEnabled', id, enabled),
  pluginsUninstall: (id) => call('plugins:uninstall', id),
  pluginAccountAdd: (id, inputs) => call('plugins:accountAdd', id, inputs),
  pluginAccountRemove: (id) => call('plugins:accountRemove', id),
  pluginAccountRefresh: (id) => call('plugins:accountRefresh', id),
  pluginAccountData: (id) => call('plugins:accountData', id),
  pluginAccountItems: (id, offset, limit, month, sortKey, desc, query, scope, filters) => call('plugins:accountItems', id, offset, limit, month, sortKey, desc, query, scope, filters),
  pluginSecretSet: (id, key, value) => call('plugins:secretSet', id, key, value),
  pluginSecretDelete: (id, key) => call('plugins:secretDelete', id, key),
  pickFolder: () => call('plugins:pickFolder'),
  pluginImportFiles: (id, exts) => call('plugins:importFiles', id, exts),
  pluginImportPaths: (id, paths) => call('plugins:importPaths', id, paths),
  pluginImage: (id, file) => call('plugins:image', id, file),
  pluginAccountUpdate: (id, inputs) => call('plugins:accountUpdate', id, inputs),
  pluginOpenImportDir: (id) => call('plugins:openImportDir', id),
  pathsForFiles,
  takePendingPluginFile: () => call('plugins:takePendingFile'),
  onPluginFile: (cb) => on('plugin:file', cb),
  reloadSettings: () => call('settings:get'),
  getMilestoneEvents: (limit) => call('milestones:events', limit),
  testNotification: () => call('notify:test'),
  onMilestone: (cb) => on('milestone:fired', cb),
  exportData: (format) => call('export:data', format),
  exportBackup: () => call('backup:export'),
  importBackup: () => call('backup:import'),
  pickBackground: () => call('bg:pick'),
  getBackground: () => call('bg:get'),
  clearBackground: () => call('bg:clear'),
  exportTheme: (name, theme) => call('theme:export', name, theme),
  importTheme: () => call('theme:import'),
  checkUpdate: () => call('update:check'),
  installUpdate: () => call('update:install'),
  getUpdateStatus: () => call('update:status'),
  onUpdateStatus: (cb) => on('update:status', cb),
  studio: {
    status: () => call('studio:status'),
    setGamePath: () => call('studio:setGamePath'),
    catalog: () => call('studio:catalog'),
    legendAnims: (hero) => call('studio:legendAnims', hero),
    weaponSkins: (hero) => call('studio:weaponSkins', hero),
    items: (kind, query, file) => call('studio:items', kind, query, file),
    effectFiles: () => call('studio:effectFiles'),
    thumb: (req) => call('studio:thumb', req),
    preview: (req) => call('studio:preview', req),
    saveComposite: (frames, label, w, h) => callFiles('studio:saveComposite', frames, label, w, h),
    render: (req) => call('studio:render', req),
    job: (id) => call('studio:job', id),
    library: () => call('studio:library'),
    remove: (id) => call('studio:remove', id),
    exportRender: (id, format, opts) => call('studio:export', id, format, opts),
    exportFrame: (id, index) => call('studio:exportFrame', id, index),
    assets: (kind, query, offset, limit) => call('studio:assets', kind, query, offset, limit),
    saveAsset: (path) => call('studio:saveAsset', path),
    tracks: () => call('studio:tracks'),
    saveTrack: (id) => call('studio:saveTrack', id),
    importImage: () => call('studio:importImage'),
    storeImage: (bytes, ext) => callFiles('studio:storeImage', [bytes], ext),
    saveImage: (bytes, name, ext) => callFiles('studio:saveImage', [bytes], name, ext),
    saveProject: (json, path) => call('studio:saveProject', json, path),
    openProject: () => call('studio:openProject')
  },
  replay: {
    status: () => call('replay:status'),
    warm: () => call('replay:warm'),
    open: (accountId, file, sound) => call('replay:open', accountId, file, sound),
    tune: (accountId, file) => call('replay:tune', accountId, file),
    close: () => call('replay:close'),
    keep: () => call('replay:keep'),
    add: () => call('replay:add'),
    onStatus: (cb) => on('replay:status', cb)
  },
  replayPlayer: {
    status: () => call('replayPlayer:status'),
    start: () => call('replayPlayer:start'),
    open: (accountId, file) => call('replayPlayer:open', accountId, file),
    place: (rect) => call('replayPlayer:place', rect),
    close: () => call('replayPlayer:close'),
    command: (cmd, args) => call('replayPlayer:command', cmd, args),
    install: (version) => call('replayPlayer:install', version),
    uninstall: () => call('replayPlayer:uninstall'),
    onStatus: (cb) => on('replayPlayer:status', cb)
  },
  window: {
    minimize: () => call('window:minimize'),
    toggleMaximize: () => call('window:toggleMaximize'),
    close: () => call('window:close'),
    isMaximized: () => call('window:isMaximized'),
    onMaximized: (cb) => on('window:maximized', cb)
  },
  onDataUpdated: (cb) => on('data:updated', () => cb())
}
window.api = api

/** Preferences kept by the interface before 2.0 (Electron): taken over once, without replacing newer ones. */
export async function takeOverPreferences(): Promise<void> {
  if (localStorage.getItem('wd.migrated')) return
  try {
    for (const [k, v] of Object.entries(await call<Record<string, string>>('legacy:storage'))) if (localStorage.getItem(k) === null) localStorage.setItem(k, v)
    localStorage.setItem('wd.migrated', '2.0')
  } catch { /* tried again at the next start */ }
}
/** The first page is drawn: the window can appear. */
export const started = (): void => void call('app:started')
