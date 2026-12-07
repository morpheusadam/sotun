import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import './theme/tokens.css'
import './components/kit.css'
import App, { type AppProps } from './App'
import { MockBanner } from './dev/MockBanner'

async function boot() {
  const props: AppProps = {}
  // `?mock` runs the UI against an in-memory demo server (no backend needed).
  if (new URLSearchParams(location.search).has('mock')) {
    const { createMockFetch } = await import('./dev/mockServer')
    props.fetchImpl = createMockFetch()
    props.banner = <MockBanner />
  }
  createRoot(document.getElementById('root')!).render(
    <StrictMode>
      <App {...props} />
    </StrictMode>,
  )
}

void boot()
