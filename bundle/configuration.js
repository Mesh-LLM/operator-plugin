export function registerMeshPluginUi() {
  return { pages: { configuration: mountConfiguration } }
}

function node(tag, text) {
  const item = document.createElement(tag)
  if (text !== undefined) item.textContent = text
  return item
}

function row(...items) {
  const box = node('div')
  Object.assign(box.style, {
    display: 'flex',
    flexWrap: 'wrap',
    gap: '0.6rem',
    alignItems: 'center',
    marginBlock: '0.75rem',
  })
  box.append(...items)
  return box
}

function mountConfiguration({ element, host }) {
  const heading = node('h2', 'Node configuration')
  const help = node(
    'p',
    'Choose owner-control-token-v2 from the directory containing your Mesh owner keystore. ' +
      'The editor locks when you leave this page.',
  )
  const picker = node('input')
  picker.type = 'file'
  picker.setAttribute('aria-label', 'Owner token file')
  const message = node('p')
  message.setAttribute('role', 'status')
  const lockButton = button('Lock configuration', host.appearance.tokens)
  const editor = node('div')
  let session

  function close() {
    session?.abort()
    session = undefined
    picker.value = ''
    picker.disabled = false
    editor.replaceChildren()
  }
  function lock(reason = '') {
    close()
    message.textContent = reason
    element.replaceChildren(heading, help, picker, message)
  }

  picker.onchange = async () => {
    if (session) return
    const file = picker.files[0]
    picker.value = ''
    if (!file) return
    if (file.name !== 'owner-control-token-v2' || file.size > 128) {
      lock('Choose owner-control-token-v2. Keep your owner keystore private.')
      return
    }
    const attempt = new AbortController()
    session = attempt
    picker.disabled = true
    message.textContent = 'Checking owner access…'
    try {
      let token = (await file.text()).trim()
      if (attempt.signal.aborted) return
      if (!/^[a-f0-9]{64}$/i.test(token)) {
        lock('The file does not contain a Mesh owner token.')
        return
      }
      attempt.signal.addEventListener('abort', () => {
        token = ''
      }, { once: true })

      async function call(path, method, body) {
        attempt.signal.throwIfAborted()
        const response = await host.network.fetchPlugin('http/' + path, {
          method,
          headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + token },
          body: body === undefined ? undefined : JSON.stringify(body),
          signal: attempt.signal,
          cache: 'no-store',
          credentials: 'omit',
          mode: 'same-origin',
          redirect: 'error',
        })
        if (response.status === 401 || response.status === 403) {
          if (!attempt.signal.aborted) lock('Access denied. Choose the token for this Mesh node.')
          throw new Error('Owner access required.')
        }
        if (!response.ok) throw new Error('Operator request failed (HTTP ' + response.status + ').')
        return response.json()
      }

      const current = await call('config', 'GET')
      if (attempt.signal.aborted) return
      element.replaceChildren(heading, lockButton, editor)
      mountEditor(editor, host, call, attempt.signal, current)
    } catch {
      if (!attempt.signal.aborted) lock('Could not unlock configuration. Check the file and Mesh connection.')
    }
  }
  lockButton.onclick = () => {
    lock()
    picker.focus()
  }
  const onPageHide = () => lock()
  window.addEventListener('pagehide', onPageHide)
  lock()
  return {
    unmount() {
      window.removeEventListener('pagehide', onPageHide)
      close()
      element.replaceChildren()
    },
  }
}

function mountEditor(element, host, call, signal, initial) {
  const { tokens } = host.appearance
  const status = node('p')
  status.setAttribute('role', 'status')
  const panel = node('fieldset')
  Object.assign(panel.style, { minWidth: '0', border: 'none', padding: '0' })
  const fields = node('div')
  const section = node('select')
  section.setAttribute('aria-label', 'Settings section')
  const search = node('input')
  search.type = 'search'
  search.placeholder = 'Filter settings in section'
  search.setAttribute('aria-label', search.placeholder)
  for (const item of [section, search]) Object.assign(item.style, fieldStyle(tokens))
  const preview = node('pre')
  Object.assign(preview.style, fieldStyle(tokens), { overflow: 'auto', maxHeight: '26rem' })
  preview.hidden = true
  let snapshot, schema, draft, controls
  const past = [],
    future = []

  function action(label, task) {
    const control = button(label, tokens)
    control.onclick = task
    return control
  }
  async function run(task) {
    if (panel.disabled) return
    panel.disabled = true
    try {
      await task()
    } catch (error) {
      if (!signal.aborted) status.textContent = error.message
    } finally {
      panel.disabled = false
      update()
    }
  }
  function update() {
    undo.disabled = !past.length
    redo.disabled = !future.length
    const invalid = fields.querySelector(':invalid')
    save.disabled =
      !snapshot ||
      !Number.isInteger(snapshot.revision) ||
      !!invalid ||
      JSON.stringify(snapshot.config) === JSON.stringify(draft)
    review.disabled = !snapshot || !!invalid
    section.disabled = search.disabled = !snapshot
  }
  function change(edit, redraw = true) {
    const next = typeof edit === 'function' ? structuredClone(draft) : edit
    if (typeof edit === 'function') edit(next)
    past.push(draft)
    if (past.length > 100) past.shift()
    draft = next
    future.length = 0
    preview.hidden = true
    if (redraw) render()
    update()
  }
  function move(from, to) {
    if (!from.length) return
    to.push(draft)
    draft = from.pop()
    preview.hidden = true
    render()
    update()
  }
  const undo = action('Undo', () => move(past, future))
  const redo = action('Redo', () => move(future, past))
  const review = action('Review TOML', () =>
    run(async () => {
      const result = await call('preview', 'POST', draft)
      preview.textContent = result.toml
      preview.hidden = false
      const response = await fetch('/api/runtime/config/validate', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ toml: result.toml, path: 'operator.toml' }),
        signal,
      })
      const report = await response.json()
      status.textContent = report.ok
        ? 'Mesh validated the draft.'
        : (report.diagnostics || []).map((item) => item.message).join(' ') ||
          report.error ||
          'Validation failed.'
    }),
  )
  const reload = action('Reload', () => {
    if (!past.length || window.confirm('Discard edits and read the current configuration?')) load()
  })
  const save = action('Save configuration', () =>
    run(async () => {
      const approvals = approveCommandChanges(snapshot.config, draft)
      if (approvals === null) return
      const result = await call('config', 'PUT', {
        expected_revision: snapshot.revision,
        config: draft,
        plugin_command_approvals: approvals,
      })
      const payload = result.body
      if (result.status === 409) {
        snapshot.revision = undefined
        throw new Error('Configuration changed. Copy your draft from JSON and reload before saving.')
      }
      if (result.status < 200 || result.status >= 300) {
        throw new Error(
          [payload.error || 'Save failed', ...(payload.diagnostics || []).map((item) => item.message)].join(
            ' ',
          ),
        )
      }
      snapshot = { revision: payload.current_revision, config: draft }
      past.length = future.length = 0
      status.textContent =
        'Saved revision ' +
        snapshot.revision +
        (payload.apply_mode === 'staged' ? '. Restart required.' : '.')
    }),
  )

  function load(firstSnapshot) {
    return run(async () => {
      status.textContent = 'Reading node configuration…'
      const [current, metadata, availability] = await Promise.all([
        firstSnapshot ?? call('config', 'GET'),
        fetch('/api/runtime/config-schema', { signal }).then((response) => {
          if (!response.ok) throw new Error('Cannot load settings schema. Check the Mesh version.')
          return response.json()
        }),
        fetch('/api/runtime/config-control-state', { signal }).then((response) => {
          if (!response.ok) throw new Error('Cannot check available runtime controls.')
          return response.json()
        }),
      ])
      controls = availability.settings
      if (signal.aborted) return
      snapshot = current
      draft = current.config
      schema = metadata.settings.filter(
        (setting) =>
          setting.support === 'supported' &&
          ['user', 'advanced'].includes(setting.visibility) &&
          setting.canonical_path
            .split('.')
            .every((key) => !['__proto__', 'prototype', 'constructor'].includes(key)),
      )
      const previous = section.value || 'logging'
      section.replaceChildren()
      for (const key of [...Object.keys(draft).filter((key) => key !== 'version'), 'JSON']) {
        const label =
          key === 'models' ? 'Model deployments' : key[0].toUpperCase() + key.slice(1).replaceAll('_', ' ')
        section.add(new Option(label, key))
      }
      section.value = previous
      past.length = future.length = 0
      preview.hidden = true
      status.textContent = 'Loaded revision ' + snapshot.revision + '.'
      render()
    })
  }

  function settingField(setting, path) {
    const value = path.reduce((obj, key) => obj?.[key], draft)
    const { kind, values } = setting.value_schema
    const options = kind === 'boolean' ? ['true', 'false'] : values
    const complex = ['object', 'array', 'one_of'].includes(kind)
    const input = node(options ? 'select' : complex ? 'textarea' : 'input')
    if (options) {
      input.add(new Option('Default', ''))
      for (const option of options) input.add(new Option(option, option))
    } else if (['integer', 'float'].includes(kind)) {
      input.type = 'number'
      input.step = kind === 'integer' ? '1' : 'any'
    }
    input.value = value == null ? '' : complex ? JSON.stringify(value) : String(value)
    const state = controls[setting.canonical_path]
    input.disabled = state?.enabled === false
    const name = path.join('.')
    const meta = setting.presentation || {}
    input.setAttribute('aria-label', name)
    Object.assign(input.style, fieldStyle(tokens), {
      width: '100%',
      minWidth: '0',
      boxSizing: 'border-box',
    })
    input.oninput = () => {
      input.setCustomValidity('')
      preview.hidden = true
      update()
      if (Number.isInteger(snapshot.revision) && !fields.querySelector(':invalid')) save.disabled = false
    }
    input.onchange = () => {
      try {
        if (!input.checkValidity()) throw new Error('Check ' + name)
        const text = input.value
        const value =
          text === ''
            ? null
            : complex || ['boolean', 'integer', 'float'].includes(kind)
              ? JSON.parse(text)
              : text
        if (kind === 'integer' && value !== null && !Number.isSafeInteger(value))
          throw new Error('Enter a safe integer')
        change((next) => {
          const parent = path.slice(0, -1).reduce((obj, key) => (obj[key] ??= {}), next)
          parent[path.at(-1)] = value
        }, false)
      } catch (error) {
        input.setCustomValidity(error.message)
        input.reportValidity()
        update()
      }
    }
    const label = node('label')
    Object.assign(label.style, {
      display: 'grid',
      gap: '0.4rem',
      alignContent: 'start',
      minWidth: '0',
      overflowWrap: 'anywhere',
    })
    label.append(
      node('strong', meta.label || name),
      input,
      node(
        'small',
        [
          state?.reason,
          meta.help || setting.description,
          meta.unit,
          setting.restart_scope === 'process_restart' && 'Restart required',
        ]
          .filter(Boolean)
          .join(' · '),
      ),
    )
    return label
  }

  function render() {
    fields.replaceChildren()
    const key = section.value
    search.hidden = key === 'JSON'
    if (key === 'JSON') {
      const editor = node('textarea')
      editor.setAttribute('aria-label', 'Mesh configuration JSON')
      editor.rows = 22
      editor.spellcheck = false
      Object.assign(editor.style, fieldStyle(tokens), { width: '100%', fontFamily: 'monospace' })
      editor.value = JSON.stringify(draft, null, 2)
      editor.oninput = () => {
        try {
          const next = JSON.parse(editor.value)
          if (
            !next ||
            next.version !== draft.version ||
            !Array.isArray(next.models) ||
            !Array.isArray(next.plugin)
          )
            throw new Error('Keep the config version, models and plugin arrays.')
          editor.setCustomValidity('')
        } catch (error) {
          editor.setCustomValidity(error.message)
        }
        preview.hidden = true
        update()
        if (Number.isInteger(snapshot.revision) && editor.validity.valid) save.disabled = false
      }
      editor.onchange = () => {
        if (!editor.reportValidity()) return
        const next = JSON.parse(editor.value)
        change(next, false)
      }
      fields.append(editor)
      return
    }
    const term = search.value.trim().toLowerCase()
    const settings = schema.filter(
      (s) =>
        s.canonical_path.startsWith(key + '.') &&
        [s.canonical_path, s.presentation?.label, s.description].join(' ').toLowerCase().includes(term),
    )
    const repeated = Array.isArray(draft[key])
    if (key === 'models') {
      const model = node('input')
      Object.assign(model.style, fieldStyle(tokens))
      model.placeholder = 'Model reference'
      model.setAttribute('aria-label', model.placeholder)
      fields.append(
        row(
          model,
          action('Add deployment', () => {
            const ref = model.value.trim()
            if (!ref || draft.models.some((entry) => entry.model === ref)) {
              status.textContent = 'Enter a unique model reference.'
              return
            }
            change((config) => config.models.push({ model: ref }))
          }),
        ),
      )
    }
    for (const [index, entry] of (repeated ? draft[key] : [draft[key]]).entries()) {
      if (repeated) fields.append(node('h3', entry?.model || entry?.name || key + ' ' + (index + 1)))
      if (key === 'models') {
        const actions = ['load', 'ensure', 'drain', 'unload'].map((operation) =>
          action(operation[0].toUpperCase() + operation.slice(1), () =>
            run(async () => {
              const model = draft.models[index].model
              if (
                !model ||
                !window.confirm(
                  'Run ' + operation + ' now for ' + model + '? This uses the saved configuration.',
                )
              )
                return
              const result = await call('model', 'POST', { action: operation, model })
              status.textContent =
                result.status >= 200 && result.status < 300
                  ? 'Accepted ' + operation + ' for ' + model + '.'
                  : result.body.error || 'Model request failed.'
            }),
          ),
        )
        fields.append(
          row(
            ...actions,
            action('Remove deployment', () => change((config) => config.models.splice(index, 1))),
          ),
        )
      }
      const grid = node('div')
      Object.assign(grid.style, {
        display: 'grid',
        gridTemplateColumns: 'repeat(auto-fit, minmax(min(100%, 19rem), 1fr))',
        gap: '1.25rem',
        marginBlock: '1rem',
      })
      for (const setting of settings) {
        const path = setting.canonical_path.split('.')
        if (repeated && path[1]?.startsWith('<')) path[1] = index
        if (path.some((part) => String(part).includes('<'))) continue
        grid.append(settingField(setting, path))
      }
      fields.append(grid)
      if (!grid.childElementCount)
        fields.append(node('p', term ? 'No matching settings.' : 'Use JSON to edit this section.'))
    }
  }
  section.onchange = () => {
    search.value = ''
    render()
    update()
  }
  search.oninput = () => {
    render()
    update()
  }
  panel.append(row(section, search, undo, redo, review, save, reload), status, preview, fields)
  element.replaceChildren(panel)
  load(initial)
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
    const original = previous.plugin?.find((entry) => entry.name === plugin.name)
    const args = plugin.args ?? []
    if (
      original?.command === plugin.command &&
      JSON.stringify(original.args ?? []) === JSON.stringify(args)
    )
      continue
    const approved = window.confirm(
      `Allow ${plugin.name} to run ${JSON.stringify([plugin.command, ...args])} as the Mesh service user?`,
    )
    if (!approved) return null
    approvals.push({ plugin: plugin.name, command: plugin.command, invocation: { args } })
  }
  return approvals
}
