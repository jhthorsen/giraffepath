const assert = require('node:assert/strict')
const {readFileSync} = require('node:fs')
const {join} = require('node:path')
const {test} = require('node:test')

const source = readFileSync(join(__dirname, '../templates/browse/upload.js'), 'utf8')

/** Runs an upload of `names`, answering conflict prompts with `answers`. */
async function upload({names, existing = [], undeletable = [], answers = [], naming = false, submitting = false, before = () => {}}) {
  const document = new EventTarget()
  const area = Object.assign(new EventTarget(), {
    dataset: {browseUrl: '/joe/browse/', pageUrl: 'http://localhost/joe', uploadUrl: '/joe/upload'},
    classList: {add() {}, toggle() {}},
    querySelector: () => naming ? {} : null,
  })
  document.querySelector = selector => selector === '#upload_area' ? area : submitting ? {} : null
  const seen = {prompts: [], refreshes: 0, sent: [], summary: null}
  area.addEventListener('refresh-listing', () => seen.refreshes++)
  document.addEventListener('notification:show', ({detail}) => {
    if (detail.id === 'browser_upload') seen.summary = detail
    if (detail.id !== 'browser_upload_conflict') return
    seen.prompts.push(detail.actions.map(action => action.id))
    const answer = answers.shift()
    assert.ok(answer, 'unexpected prompt')
    const [action, ...checked] = answer.split('+')
    queueMicrotask(() => document.dispatchEvent(new CustomEvent('notification:action', {detail: {id: detail.id, action, checked}})))
  })

  class XMLHttpRequest {
    upload = {}
    open(method, url) { Object.assign(this, {method, url: new URL(url)}) }
    setRequestHeader() {}
    send() {
      const name = this.url.searchParams.get('name')
      const conflict = this.url.searchParams.get('conflict')
      if (this.method === 'POST') seen.sent.push(`${name}:${conflict}`)
      const refused = undeletable.includes(name) || (existing.includes(name) && conflict !== 'replace')
      this.status = refused ? 409 : this.method === 'HEAD' ? 204 : 201
      queueMicrotask(() => this.onload())
    }
  }
  const ctx = {listen: (target, name, cb, opt) => target.addEventListener(name, cb, opt)}
  const location = {href: 'http://localhost/joe', pathname: '/joe'}
  const uploadFiles = new Function('document', 'location', 'XMLHttpRequest', `${source}; return uploadFiles`)(
    document, location, XMLHttpRequest)
  before({area, location})
  await uploadFiles(area, names.map(name => ({name, size: 1})), '', ctx)
  return {...seen, area}
}

test('a choice for all files is asked for once', async () => {
  const names = ['a', 'b', 'c']
  const overwrite = await upload({names, existing: names, answers: ['replace+all']})
  assert.deepEqual(overwrite.sent, ['a:replace', 'b:replace', 'c:replace'])
  const skip = await upload({names, existing: ['a', 'c'], answers: ['skip+all']})
  assert.deepEqual(skip.sent, ['b:ask'])
})

test('a choice for one file does not apply to the next', async () => {
  const {prompts, sent} = await upload({names: ['a', 'b'], existing: ['a', 'b'], answers: ['replace', 'skip']})
  assert.deepEqual(sent, ['a:replace'])
  assert.equal(prompts.length, 2)
  assert.ok(prompts[0].includes('all'))
  assert.ok(!prompts[1].includes('all'))
})

test('a file that cannot be overwritten is sent once and fails', async () => {
  const {sent, summary} = await upload({names: ['dir', 'b'], undeletable: ['dir'], answers: ['replace+all']})
  assert.deepEqual(sent, ['dir:replace', 'b:ask'])
  assert.match(summary.text, /1 failed/)
})

test('the listing refreshes once after the upload, if it changed', async () => {
  assert.equal((await upload({names: ['a', 'b']})).refreshes, 1)
  assert.equal((await upload({names: ['a'], existing: ['a'], answers: ['skip']})).refreshes, 0)
  assert.equal((await upload({names: ['a', 'b'], existing: ['b'], answers: ['dismiss']})).refreshes, 1)
})

test('the refresh waits for other uploads', async () => {
  const {area, refreshes} = await upload({names: ['a'], before: ({area}) => area.dataset.activeUploads = '1'})
  assert.equal(refreshes, 0)
  assert.equal(area.dataset.uploadChanged, 'true')
})

test('the refresh does not interrupt naming a file, submitting a form or opening another page', async () => {
  const naming = await upload({names: ['a'], naming: true})
  assert.equal(naming.refreshes, 0)
  assert.deepEqual(naming.summary.actions.map(action => action.id), ['refresh'])
  assert.equal((await upload({names: ['a'], submitting: true})).refreshes, 0)
  const leaving = await upload({names: ['a'], before: ({location}) => location.href = 'http://localhost/joe/trash'})
  assert.equal(leaving.refreshes, 0)
})
