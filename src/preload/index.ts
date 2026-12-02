// Secure bridge: exposes only the functions the interface needs.
import { contextBridge, ipcRenderer, webFrame, webUtils } from 'electron'
import type { MilestoneEvent, ReplayPlayerStatus, UpdateStatus } from '@shared/types'
import type { WaveApi } from '@shared/types'

const api: WaveApi = {
  appInfo: () => ipcRenderer.invoke('app:info'),
  getSettings: () => ipcRenderer.invoke('settings:get'),
  setSettings: (p) => ipcRenderer.invoke('settings:set', p),
  listAccounts: () => ipcRenderer.invoke('accounts:list'),
  addAccount: (a) => ipcRenderer.invoke('accounts:add', a),
  removeAccount: (id) => ipcRenderer.invoke('accounts:remove', id),
  getSeries: (id, m, since) => ipcRenderer.invoke('data:series', id, m, since),
  getLatest: (id) => ipcRenderer.invoke('data:latest', id),
  getItems: (id) => ipcRenderer.invoke('data:items', id),
  refreshNow: () => ipcRenderer.invoke('data:refresh'),
  hasSecret: (k) => ipcRenderer.invoke('secret:has', k),
  setSecret: (k, v) => ipcRenderer.invoke('secret:set', k, v),
  deleteSecret: (k) => ipcRenderer.invoke('secret:delete', k),
  setZoom: (f) => webFrame.setZoomFactor(f),
  pluginsList: () => ipcRenderer.invoke('plugins:list'),
  pluginsBundled: () => ipcRenderer.invoke('plugins:bundled'),
  pluginAccountSearch: (id, query, filters) => ipcRenderer.invoke('plugins:accountSearch', id, query, filters),
  pluginAccountCross: (id, req, filters) => ipcRenderer.invoke('plugins:accountCross', id, req, filters),
  pluginAccountView: (id, filters) => ipcRenderer.invoke('plugins:accountView', id, filters),
  bankSearch: (query) => ipcRenderer.invoke('bank:search', query),
  bankSheet: (source, key) => ipcRenderer.invoke('bank:sheet', source, key),
  bankStats: () => ipcRenderer.invoke('bank:stats'),
  bankForget: (origin) => ipcRenderer.invoke('bank:forget', origin),
  bankExport: () => ipcRenderer.invoke('bank:export'),
  bankImport: () => ipcRenderer.invoke('bank:import'),
  pluginsCatalog: (force) => ipcRenderer.invoke('plugins:catalog', force),
  pluginsCatalogFetch: (id) => ipcRenderer.invoke('plugins:catalogFetch', id),
  pluginAccountsList: () => ipcRenderer.invoke('plugins:accounts'),
  pluginsPickPackage: () => ipcRenderer.invoke('plugins:pickPackage'),
  pluginsInspect: (path) => ipcRenderer.invoke('plugins:inspect', path),
  pluginsInstall: (token) => ipcRenderer.invoke('plugins:install', token),
  pluginsSetEnabled: (id, enabled) => ipcRenderer.invoke('plugins:setEnabled', id, enabled),
  pluginsUninstall: (id) => ipcRenderer.invoke('plugins:uninstall', id),
  pluginAccountAdd: (id, inputs) => ipcRenderer.invoke('plugins:accountAdd', id, inputs),
  pluginAccountRemove: (id) => ipcRenderer.invoke('plugins:accountRemove', id),
  pluginAccountRefresh: (id) => ipcRenderer.invoke('plugins:accountRefresh', id),
  pluginAccountData: (id) => ipcRenderer.invoke('plugins:accountData', id),
  pluginAccountItems: (id, offset, limit, month, sortKey, desc, query, scope, filters) => ipcRenderer.invoke('plugins:accountItems', id, offset, limit, month, sortKey, desc, query, scope, filters),
  pluginSecretSet: (id, key, value) => ipcRenderer.invoke('plugins:secretSet', id, key, value),
  pluginSecretDelete: (id, key) => ipcRenderer.invoke('plugins:secretDelete', id, key),
  pickFolder: () => ipcRenderer.invoke('plugins:pickFolder'),
  pluginImportFiles: (id, exts) => ipcRenderer.invoke('plugins:importFiles', id, exts),
  pluginImportPaths: (id, paths) => ipcRenderer.invoke('plugins:importPaths', id, paths),
  pluginImage: (id, file) => ipcRenderer.invoke('plugins:image', id, file),
  pluginAccountUpdate: (id, inputs) => ipcRenderer.invoke('plugins:accountUpdate', id, inputs),
  pluginOpenImportDir: (id) => ipcRenderer.invoke('plugins:openImportDir', id),
  pathForFile: (file) => webUtils.getPathForFile(file),
  takePendingPluginFile: () => ipcRenderer.invoke('plugins:takePendingFile'),
  onPluginFile: (cb) => {
    const h = (_e: unknown, p: string): void => cb(p)
    ipcRenderer.on('plugin:file', h)
    return () => ipcRenderer.removeListener('plugin:file', h)
  },
  reloadSettings: () => ipcRenderer.invoke('settings:get'),
  getMilestoneEvents: (limit) => ipcRenderer.invoke('milestones:events', limit),
  testNotification: () => ipcRenderer.invoke('notify:test'),
  onMilestone: (cb) => {
    const h = (_e: unknown, ev: MilestoneEvent): void => cb(ev)
    ipcRenderer.on('milestone:fired', h)
    return () => ipcRenderer.removeListener('milestone:fired', h)
  },
  exportData: (format) => ipcRenderer.invoke('export:data', format),
  exportBackup: () => ipcRenderer.invoke('backup:export'),
  importBackup: () => ipcRenderer.invoke('backup:import'),
  pickBackground: () => ipcRenderer.invoke('bg:pick'),
  getBackground: () => ipcRenderer.invoke('bg:get'),
  clearBackground: () => ipcRenderer.invoke('bg:clear'),
  exportTheme: (name, theme) => ipcRenderer.invoke('theme:export', name, theme),
  importTheme: () => ipcRenderer.invoke('theme:import'),
  checkUpdate: () => ipcRenderer.invoke('update:check'),
  installUpdate: () => ipcRenderer.invoke('update:install'),
  getUpdateStatus: () => ipcRenderer.invoke('update:status'),
  onUpdateStatus: (cb) => {
    const h = (_e: unknown, s: UpdateStatus): void => cb(s)
    ipcRenderer.on('update:status', h)
    return () => ipcRenderer.removeListener('update:status', h)
  },
  studio: {
    status: () => ipcRenderer.invoke('studio:status'),
    setGamePath: () => ipcRenderer.invoke('studio:setGamePath'),
    catalog: () => ipcRenderer.invoke('studio:catalog'),
    legendAnims: (hero) => ipcRenderer.invoke('studio:legendAnims', hero),
    weaponSkins: (hero) => ipcRenderer.invoke('studio:weaponSkins', hero),
    items: (kind, query, file) => ipcRenderer.invoke('studio:items', kind, query, file),
    effectFiles: () => ipcRenderer.invoke('studio:effectFiles'),
    thumb: (req) => ipcRenderer.invoke('studio:thumb', req),
    preview: (req) => ipcRenderer.invoke('studio:preview', req),
    saveComposite: (frames, label, w, h) => ipcRenderer.invoke('studio:saveComposite', frames, label, w, h),
    render: (req) => ipcRenderer.invoke('studio:render', req),
    job: (id) => ipcRenderer.invoke('studio:job', id),
    library: () => ipcRenderer.invoke('studio:library'),
    remove: (id) => ipcRenderer.invoke('studio:remove', id),
    exportRender: (id, format, opts) => ipcRenderer.invoke('studio:export', id, format, opts),
    exportFrame: (id, index) => ipcRenderer.invoke('studio:exportFrame', id, index),
    assets: (kind, query, offset, limit) => ipcRenderer.invoke('studio:assets', kind, query, offset, limit),
    saveAsset: (path) => ipcRenderer.invoke('studio:saveAsset', path),
    tracks: () => ipcRenderer.invoke('studio:tracks'),
    saveTrack: (id) => ipcRenderer.invoke('studio:saveTrack', id),
    importImage: () => ipcRenderer.invoke('studio:importImage'),
    storeImage: (bytes, ext) => ipcRenderer.invoke('studio:storeImage', bytes, ext),
    saveImage: (bytes, name, ext) => ipcRenderer.invoke('studio:saveImage', bytes, name, ext),
    saveProject: (json, path) => ipcRenderer.invoke('studio:saveProject', json, path),
    openProject: () => ipcRenderer.invoke('studio:openProject')
  },
  replayPlayer: {
    status: () => ipcRenderer.invoke('replayPlayer:status'),
    open: (accountId, file) => ipcRenderer.invoke('replayPlayer:open', accountId, file),
    place: (rect) => ipcRenderer.invoke('replayPlayer:place', rect),
    close: () => ipcRenderer.invoke('replayPlayer:close'),
    command: (cmd, args) => ipcRenderer.invoke('replayPlayer:command', cmd, args),
    install: () => ipcRenderer.invoke('replayPlayer:install'),
    uninstall: () => ipcRenderer.invoke('replayPlayer:uninstall'),
    onStatus: (cb) => {
      const h = (_e: unknown, s: ReplayPlayerStatus): void => cb(s)
      ipcRenderer.on('replayPlayer:status', h)
      return () => ipcRenderer.removeListener('replayPlayer:status', h)
    }
  },
  onDataUpdated: (cb) => {
    const h = (): void => cb()
    ipcRenderer.on('data:updated', h)
    return () => ipcRenderer.removeListener('data:updated', h)
  }
}
contextBridge.exposeInMainWorld('api', api)
