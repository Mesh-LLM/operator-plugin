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
  Object.assign(refresh.style, refreshStyle(tokens))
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

  function canAutoRefresh() {
    return (
      !document.hidden &&
      !content.contains(document.activeElement) &&
      !content.querySelector('details[open]')
    )
  }

  async function load(automatic = false) {
    refresh.disabled = true
    if (!content.hasChildNodes()) statusMessage.textContent = 'Loading mesh status…'
    try {
      const [status, models] = await Promise.all([
        fetchJson('/api/status', request.signal),
        fetchJson('/api/models', request.signal),
      ])
      if (request.signal.aborted || (automatic && !canAutoRefresh())) return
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
  const refreshNow = () => void load()
  refresh.addEventListener('click', refreshNow)
  const timer = setInterval(() => {
    if (!refresh.disabled && canAutoRefresh()) void load(true)
  }, 10000)
  void load()
  return {
    unmount() {
      clearInterval(timer)
      request.abort()
      refresh.removeEventListener('click', refreshNow)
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
    ['Connected peers', status.peers.filter((peer) => peer.connected).length],
    ['Mesh models', models.length],
    ['Requests in flight', status.inflight_requests ?? 0],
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
    item.append(
      details(
        [model.display_name || model.name, model.status, model.quantization].filter(Boolean).join(' · '),
        {
          'Model reference': model.name,
          'Serving nodes': model.node_count,
          Context: model.context_length,
          'Size (GB)': model.size_gb,
          Family: model.family,
          Tokenizer: model.tokenizer,
        },
      ),
    )
    modelList.append(item)
  }

  const topology = document.createElement('section')
  topology.setAttribute('aria-label', 'Mesh topology')
  Object.assign(topology.style, {
    background: tokens.panelStrong,
    borderRadius: tokens.radius,
    padding: '1rem',
  })
  const local = {
    ...status,
    hostname: status.my_hostname,
    role: status.is_client ? 'client' : 'host',
  }
  const root = nodeInfo(local, 'This node')
  const branches = document.createElement('div')
  Object.assign(branches.style, {
    marginLeft: '1rem',
    paddingLeft: '1.25rem',
    borderLeft: '2px solid ' + tokens.border,
  })
  for (const peer of status.peers) {
    const item = nodeInfo(peer, peer.connected ? 'Connected' : 'Discovered')
    Object.assign(item.style, {
      borderLeft: '3px ' + (peer.connected ? 'solid' : 'dotted') + ' currentColor',
      paddingLeft: '1rem',
      marginTop: '0.75rem',
    })
    branches.append(item)
  }
  if (!status.peers.length) branches.textContent = 'No peers are visible from this node.'
  topology.append(root, branches)
  const api = document.createElement('code')
  api.textContent = 'http://127.0.0.1:' + status.api_port + '/v1'
  const copy = document.createElement('button')
  copy.type = 'button'
  copy.textContent = 'Copy local API URL'
  Object.assign(copy.style, refreshStyle(tokens), { marginLeft: '0.75rem' })
  copy.onclick = async () => {
    try {
      await navigator.clipboard.writeText(api.textContent)
      copy.textContent = 'Copied'
    } catch {
      copy.textContent = 'Select the URL to copy it'
    }
  }
  const network = document.createElement('h3')
  network.textContent = 'Mesh topology'
  const connect = document.createElement('p')
  if (status.api_port) connect.append(api, copy)
  content.replaceChildren(summary, network, topology, connect, modelHeading, modelList)
}

function nodeInfo(peer, connection) {
  const name = peer.hostname || peer.node_id || peer.id
  return details([name, connection, peer.role, peer.node_state || peer.state].filter(Boolean).join(' · '), {
    'Node ID': peer.node_id || peer.id,
    Version: peer.version,
    Region: peer.region,
    'Latency (ms)': peer.latency_ms ?? peer.rtt_ms,
    Hardware: peer.hardware_label,
    'VRAM (GB)': peer.my_vram_gb ?? peer.vram_gb,
    'Load (%)': peer.load_pct,
    Serving: peer.serving_models,
    Hosted: peer.hosted_models,
    Available: peer.available_models,
    'Owner verified': peer.owner?.verified,
  })
}

function details(title, attributes) {
  const box = document.createElement('details')
  const summary = document.createElement('summary')
  summary.textContent = title
  summary.style.cursor = 'pointer'
  box.style.overflowWrap = 'anywhere'
  box.append(summary)
  const data = document.createElement('dl')
  Object.assign(data.style, {
    display: 'grid',
    gridTemplateColumns: 'minmax(5rem, 30%) 1fr',
    gap: '0.5rem',
  })
  for (const [key, value] of Object.entries(attributes)) {
    if (value == null || (Array.isArray(value) && !value.length)) continue
    const label = document.createElement('dt')
    label.textContent = key
    const field = document.createElement('dd')
    field.textContent = Array.isArray(value)
      ? value.map((entry) => entry.name || entry.model || entry).join(', ')
      : String(value)
    data.append(label, field)
  }
  box.append(data)
  return box
}

function refreshStyle(tokens) {
  return {
    background: tokens.panelStrong,
    border: `1px solid ${tokens.border}`,
    borderRadius: tokens.radius,
    color: tokens.foreground,
    cursor: 'pointer',
    padding: '0.5rem 0.75rem',
  }
}
