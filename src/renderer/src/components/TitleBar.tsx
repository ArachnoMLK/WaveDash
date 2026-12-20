// Title bar: the window has no Windows frame, so its three buttons are drawn here. The rest of the bar moves the window.
import { useEffect, useState } from 'react'
import { useApp } from '../lib/AppContext'

const w = window.api.window
const Icon = ({ d }: { d: string }): JSX.Element => <svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" aria-hidden><path d={d} /></svg>

export function TitleBar(): JSX.Element {
  const { t } = useApp()
  const [max, setMax] = useState(false)
  useEffect(() => { void w.isMaximized().then(setMax); return w.onMaximized(setMax) }, [])
  return (
    <>
      <div className="titlebar" />
      <div className="winbtns" dir="ltr">
        <button tabIndex={-1} aria-label={t('window.minimize')} onClick={() => void w.minimize()}><Icon d="M0 5.5h10" /></button>
        <button tabIndex={-1} aria-label={t(max ? 'window.restore' : 'window.maximize')} onClick={() => void w.toggleMaximize()}><Icon d={max ? 'M.5 2.5h7v7h-7zM2.5 2.5v-2h7v7h-2' : 'M.5.5h9v9h-9z'} /></button>
        <button tabIndex={-1} className="close" aria-label={t('window.close')} onClick={() => void w.close()}><Icon d="M0 0l10 10M10 0L0 10" /></button>
      </div>
    </>
  )
}
