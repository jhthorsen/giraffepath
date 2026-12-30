const assert = require('node:assert/strict')
const {readFileSync} = require('node:fs')
const {join} = require('node:path')
const {beforeEach, test} = require('node:test')

const source = readFileSync(join(__dirname, '../templates/layouts/batsignal-plugin-keep-scroll.js'), 'utf8')
const plugin = new Function('return (' + source + ')')()

/** Initializes an element and returns it with its listeners. */
function open(keepScroll) {
  const el = {dataset: {keepScroll}, scrollTop: 0}
  const listeners = {}
  plugin.init(el, {listen: (_target, name, cb) => { listeners[name] = cb }})
  return {el, listeners}
}

beforeEach(() => {
  const items = new Map()
  globalThis.window = {}
  globalThis.sessionStorage = {
    getItem: (key) => items.get(key) ?? null,
    setItem: (key, value) => items.set(key, value),
  }
})

test('a new element with the same key gets the saved position', () => {
  const {el, listeners} = open('/a')
  el.scrollTop = 120
  listeners.scroll()
  assert.equal(open('/a').el.scrollTop, 120)
  assert.equal(open('/b').el.scrollTop, 0)
})

test('elements without a key are left alone', () => {
  assert.deepEqual(open(undefined).listeners, {})
})

test('the position is only changed on pageshow when one is saved', () => {
  const {el, listeners} = open('/a')
  el.scrollTop = 50
  listeners.pageshow()
  assert.equal(el.scrollTop, 50)
  listeners.scroll()
  el.scrollTop = 0
  listeners.pageshow()
  assert.equal(el.scrollTop, 50)
})
