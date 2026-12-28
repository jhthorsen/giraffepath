const assert = require('node:assert/strict')
const {readFileSync} = require('node:fs')
const {join} = require('node:path')
const {test} = require('node:test')

const source = readFileSync(join(__dirname, '../templates/layouts/batsignal-plugin-confirm-form.js'), 'utf8')

/** Submits a form after the given input events, and returns whether the user was asked. */
function asks(dataset, ...events) {
  const listeners = {}
  let asked = false
  const window = {confirm: () => asked = true}
  const plugin = new Function('window', 'document', `return (${source})`)(window, {})
  const form = {tagName: 'FORM', dataset: {confirm: 'Sure?', ...dataset}, hasAttribute: () => true}
  plugin.init(form, {listen: (_el, name, cb) => listeners[name] = cb})
  for (const [name, shiftKey, isTrusted = true] of events) listeners[name]?.({shiftKey, isTrusted})
  listeners.submit({preventDefault() {}})
  return asked
}

test('shift skips the question only where it is allowed', () => {
  assert.equal(asks({confirmSkip: 'shift'}, ['click', true]), false)
  assert.equal(asks({confirmSkip: 'shift'}, ['click', false]), true)
  assert.equal(asks({}, ['click', true]), true)
})

test('shift is remembered for shortcuts, but not for the next click', () => {
  assert.equal(asks({confirmSkip: 'shift'}, ['keydown', true], ['click', false, false]), false)
  assert.equal(asks({confirmSkip: 'shift'}, ['keydown', true], ['click', false]), true)
})
