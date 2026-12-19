export function registerMeshPluginUi() {
  return { pages: { configuration: mountConfiguration } }
}

function mountConfiguration({ element, host }) {
  const { tokens } = host.appearance
  const title = document.createElement('h2')
  title.textContent = 'Node configuration'
  const note = document.createElement('p')
  note.textContent =
    'Reads and writes this node through the Operator plugin. Remote owners use the Operator CLI instead.'
  const read = button('Load configuration', tokens)
  const save = button('Save configuration', tokens)
  save.disabled = true
  const editor = document.createElement('textarea')
  editor.setAttribute('aria-label', 'Mesh configuration JSON')
  editor.rows = 20
  editor.spellcheck = false
  editor.readOnly = true
  Object.assign(editor.style, fieldStyle(tokens), { width: '100%', fontFamily: 'monospace' })
  const status = document.createElement('p')
  status.setAttribute('role', 'status')
  const request = new AbortController()
  let revision
  let previousConfig

  // The page is served from the local console, so it reaches the node through
  // this plugin's own routes instead of a Mesh administration route. The
  // plugin answers a write with the node's HTTP-equivalent status in its body,
  // which keeps 409 (the revision moved) and 422 (validation failed) distinct.
  async function call(method, body) {
    return host.network.json('http/config', {
      method,
      headers: { 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal: request.signal,
    })
  }

  async function load() {
    read.disabled = true
    save.disabled = true
    status.textContent = ''
    try {
      const snapshot = await call('GET')
      if (request.signal.aborted) return
      display(snapshot)
    } catch (error) {
      if (!request.signal.aborted) status.textContent = error.message
    } finally {
      read.disabled = false
      save.disabled = revision === undefined
    }
  }

  async function apply() {
    read.disabled = true
    save.disabled = true
    status.textContent = ''
    try {
      const config = JSON.parse(editor.value)
      const approvals = approveCommandChanges(previousConfig, config)
      if (approvals === null) return
      const result = await call('PUT', {
        expected_revision: revision,
        config,
        plugin_command_approvals: approvals,
      })
      if (request.signal.aborted) return
      const payload = result.body ?? {}
      if (result.status === 409) {
        revision = undefined
        editor.readOnly = true
        throw new Error('Configuration changed. Load the latest revision before saving.')
      }
      if (result.status < 200 || result.status >= 300) {
        const diagnostics = payload.diagnostics?.map(item => item.message).join(' ')
        throw new Error(
          [payload.error ?? `HTTP ${result.status}`, diagnostics].filter(Boolean).join(' ')
        )
      }
      revision = payload.current_revision
      previousConfig = config
      status.textContent =
        payload.apply_mode === 'staged'
          ? `Saved revision ${revision}. Some changes require a restart.`
          : `Saved revision ${revision}.`
    } catch (error) {
      if (!request.signal.aborted) status.textContent = error.message
    } finally {
      read.disabled = false
      save.disabled = revision === undefined
    }
  }

  function display(snapshot) {
    revision = snapshot.revision
    previousConfig = snapshot.config
    editor.value = JSON.stringify(snapshot.config, null, 2)
    editor.readOnly = false
    status.textContent = `Loaded revision ${revision}.`
  }

  const actions = document.createElement('div')
  actions.append(read, save)
  Object.assign(actions.style, { display: 'flex', gap: '0.75rem', margin: '0.75rem 0' })
  read.addEventListener('click', load)
  save.addEventListener('click', apply)
  element.replaceChildren(title, note, actions, status, editor)
  return {
    unmount() {
      request.abort()
      read.removeEventListener('click', load)
      save.removeEventListener('click', apply)
      element.replaceChildren()
    },
  }
}

function fieldStyle(tokens) {
  return {
    background: tokens.panelStrong,
    border: `1px solid ${tokens.border}`,
    borderRadius: tokens.radius,
    color: tokens.foreground,
    padding: '0.5rem 0.75rem',
  }
}

function button(text, tokens) {
  const control = document.createElement('button')
  control.type = 'button'
  control.textContent = text
  Object.assign(control.style, fieldStyle(tokens), { cursor: 'pointer' })
  return control
}

function approveCommandChanges(previous, next) {
  const approvals = []
  for (const plugin of next.plugin ?? []) {
    if (!plugin.command) continue
    const original = previous.plugin?.find(entry => entry.name === plugin.name)
    const args = plugin.args ?? []
    if (original?.command === plugin.command && JSON.stringify(original.args ?? []) === JSON.stringify(args)) continue
    const approved = window.confirm(
      `Allow ${plugin.name} to run ${JSON.stringify([plugin.command, ...args])} as the Mesh service user?`
    )
    if (!approved) return null
    approvals.push({ plugin: plugin.name, command: plugin.command, invocation: { args } })
  }
  return approvals
}
