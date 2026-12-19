export function registerMeshPluginUi() {
  return { pages: { dashboard: mountDashboard } }
}

function mountDashboard({ element, host }) {
  const { tokens } = host.appearance
  const heading = document.createElement('h2')
  heading.textContent = 'Mesh overview'
  const refresh = document.createElement('button')
  refresh.type = 'button'
  refresh.textContent = 'Refresh'
  Object.assign(refresh.style, {
    background: tokens.panelStrong,
    border: `1px solid ${tokens.border}`,
    borderRadius: tokens.radius,
    color: tokens.foreground,
    cursor: 'pointer',
    padding: '0.5rem 0.75rem',
  })
  const header = document.createElement('div')
  Object.assign(header.style, {
    display: 'flex',
    alignItems: 'center',
    justifyContent: 'space-between',
    gap: '1rem',
  })
  header.append(heading, refresh)
  const statusMessage = document.createElement('p')
  statusMessage.setAttribute('role', 'status')
  const content = document.createElement('div')
  const request = new AbortController()

  async function load() {
    refresh.disabled = true
    if (!content.hasChildNodes()) statusMessage.textContent = 'Loading mesh status…'
    try {
      const [status, models] = await Promise.all([
        fetchJson('/api/status', request.signal),
        fetchJson('/api/models', request.signal),
      ])
      if (request.signal.aborted) return
      renderOverview(content, status, models.mesh_models, tokens)
      statusMessage.textContent = ''
    } catch (error) {
      if (!request.signal.aborted) {
        statusMessage.textContent = `Could not load mesh status. ${error.message}`
      }
    } finally {
      if (!request.signal.aborted) refresh.disabled = false
    }
  }

  element.replaceChildren(header, statusMessage, content)
  refresh.addEventListener('click', load)
  void load()
  return {
    unmount() {
      request.abort()
      refresh.removeEventListener('click', load)
      element.replaceChildren()
    },
  }
}

async function fetchJson(path, signal) {
  const response = await fetch(path, { signal })
  if (!response.ok) throw new Error(`HTTP ${response.status} from ${path}.`)
  return response.json()
}

function renderOverview(content, status, models, tokens) {
  const summary = document.createElement('dl')
  Object.assign(summary.style, {
    display: 'grid',
    gridTemplateColumns: 'repeat(auto-fit, minmax(9rem, 1fr))',
    gap: '0.75rem',
  })
  for (const [label, value] of [
    ['Local node', status.node_state],
    ['Connected peers', status.peers.filter(peer => peer.connected).length],
    ['Mesh models', models.length],
  ]) {
    const card = document.createElement('div')
    Object.assign(card.style, {
      background: tokens.panelStrong,
      border: `1px solid ${tokens.border}`,
      borderRadius: tokens.radius,
      padding: '0.75rem 1rem',
    })
    const title = document.createElement('dt')
    title.textContent = label
    const metric = document.createElement('dd')
    metric.textContent = String(value)
    Object.assign(metric.style, { margin: '0.25rem 0 0', fontWeight: '600' })
    card.append(title, metric)
    summary.append(card)
  }

  const modelHeading = document.createElement('h3')
  modelHeading.textContent = 'Models'
  const modelList = document.createElement(models.length ? 'ul' : 'p')
  if (models.length === 0) modelList.textContent = 'No models are available on this mesh.'
  for (const model of models) {
    const item = document.createElement('li')
    item.textContent = `${model.display_name || model.name} · ${model.status}`
    modelList.append(item)
  }
  const peerHeading = document.createElement('h3')
  peerHeading.textContent = 'Peers'
  const peerList = document.createElement(status.peers.length ? 'ul' : 'p')
  if (status.peers.length === 0) peerList.textContent = 'No peers are visible from this node.'
  for (const peer of status.peers) {
    const item = document.createElement('li')
    const connection = peer.connected ? 'Connected' : 'Discovered'
    item.textContent = [peer.hostname || peer.id, peer.role, connection, peer.state].join(' · ')
    peerList.append(item)
  }
  content.replaceChildren(summary, peerHeading, peerList, modelHeading, modelList)
}
