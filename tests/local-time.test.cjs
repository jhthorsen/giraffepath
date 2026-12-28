process.env.TZ = 'Europe/Oslo'

const assert = require('node:assert/strict')
const {readFileSync} = require('node:fs')
const {join} = require('node:path')
const {test} = require('node:test')

const source = readFileSync(join(__dirname, '../templates/layouts/batsignal-plugin-local-time.js'), 'utf8')
const plugin = new Function('return (' + source + ')')()
const format = (date, now) => plugin.format(new Date(date), new Date(now))

test('elements without a valid time are left alone', () => {
  for (const el of [{tagName: 'TIME', dateTime: ''}, {tagName: 'TD'}]) {
    el.textContent = 'original'
    plugin.init(el, {listen: () => assert.fail('should not listen')})
    assert.equal(el.textContent, 'original')
  }
})

test('older and future dates are written out in local time', () => {
  assert.equal(format('2026-12-26T22:59:00Z', '2026-12-28T12:00:00Z'), '2026-12-26 23:59')
  assert.equal(format('2026-12-28T23:30:00Z', '2026-12-28T12:00:00Z'), '2026-12-29 00:30')
})

test('today and yesterday follow the local date', () => {
  const now = '2026-12-28T12:00:00Z'
  assert.equal(format('2026-12-27T23:05:00Z', now), 'Today 00:05')
  assert.equal(format('2026-12-27T22:59:00Z', now), 'Yesterday 23:59')
  assert.equal(format('2026-12-26T23:00:00Z', now), 'Yesterday 00:00')
})

test('yesterday is a calendar day across month and daylight saving changes', () => {
  assert.equal(format('2026-12-31T12:00:00Z', '2027-01-01T12:00:00Z'), 'Yesterday 13:00')
  // 2026-03-29 has 23 hours in Oslo and 2026-10-25 has 25.
  assert.equal(format('2026-03-28T23:30:00Z', '2026-03-30T21:30:00Z'), 'Yesterday 00:30')
  assert.equal(format('2026-10-24T22:30:00Z', '2026-10-26T22:30:00Z'), 'Yesterday 00:30')
})
