// Exercise the locked page before a real editor or any runtime data is mounted.
import assert from 'node:assert/strict'
import test from 'node:test'
import { registerMeshPluginUi } from '../bundle/configuration.js'

function lockedPage(t) {
  function createElement(tag) {
    return {
      tag,
      style: {},
      setAttribute() {},
      replaceChildren(...children) {
        this.children = children
      },
    }
  }
  globalThis.document = { createElement }
  globalThis.window = new EventTarget()
  t.after(() => {
    delete globalThis.document
    delete globalThis.window
  })
  const element = createElement('div')
  const requests = []
  const host = {
    appearance: { tokens: {} },
    network: {
      async fetchPlugin(path, init) {
        requests.push({ path, init })
        return new Response(null, { status: 401 })
      },
    },
  }
  const page = registerMeshPluginUi().pages.configuration({ element, host })
  const picker = element.children.find((child) => child.type === 'file')
  async function select(file) {
    picker.files = [file]
    await picker.onchange()
    assert.equal(picker.value, '')
  }
  return { element, requests, page, select, picker }
}

const filename = 'owner-control-token-v2'
const token = 'a'.repeat(64)

test('only a token file can start a request, and rejection leaves the editor locked', async (t) => {
  const { element, requests, page, select, picker } = lockedPage(t)
  await select(new File([token], 'owner.json'))
  await select(new File(['invalid'], filename))
  assert.equal(requests.length, 0)
  await select(new File([token + '\n'], filename))
  assert.equal(requests.length, 1)
  const [{ path, init }] = requests
  assert.equal(path, 'http/config')
  assert.equal(init.method, 'GET')
  assert.equal(init.headers.Authorization, 'Bearer ' + token)
  assert.equal(init.body, undefined)
  assert.equal(init.cache, 'no-store')
  assert.equal(init.redirect, 'error')
  assert.equal(init.mode, 'same-origin')
  assert.ok(init.signal.aborted)
  assert.ok(element.children.includes(picker))
  assert.equal(picker.disabled, false)
  assert.ok(element.children.some((child) => child.textContent?.includes('Access denied')))
  page.unmount()
})

test('leaving while the file is being read prevents a late request', async (t) => {
  const { element, requests, page, select } = lockedPage(t)
  const read = Promise.withResolvers()
  const pending = select({ name: filename, size: token.length, text: () => read.promise })
  page.unmount()
  read.resolve(token)
  await pending
  assert.equal(requests.length, 0)
  assert.deepEqual(element.children, [])
})
