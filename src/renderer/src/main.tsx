import { started, takeOverPreferences } from './api'
import '@fontsource-variable/inter'
import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { App } from './App'
import { AppProvider } from './lib/AppContext'
import './styles.css'

await takeOverPreferences()
createRoot(document.getElementById('root')!).render(
  <StrictMode><AppProvider><App /></AppProvider></StrictMode>
)
requestAnimationFrame(() => setTimeout(started, 60))
