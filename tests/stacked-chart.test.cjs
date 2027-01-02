const assert = require('node:assert/strict')
const {readFileSync} = require('node:fs')
const {join} = require('node:path')
const {test} = require('node:test')

const source = readFileSync(join(__dirname, '../templates/layouts/batsignal-plugin-stacked-chart.js'), 'utf8')
const plugin = new Function('return (' + source + ')')()

test('columns stack the series with something to show', () => {
  const series = [[10, 0], [5, 2], [1, 3]].map((values) => ({values}))
  const stack = (index) => plugin.stack({series}, index).map(({from, to}) => [from, to])
  assert.deepEqual(stack(0), [[0, 10], [10, 15], [15, 16]])
  assert.deepEqual(stack(1), [[0, 2], [2, 5]])
})

test('grid lines are at round numbers and cover the largest column', () => {
  for (const [largest, step] of [[0, 1], [4, 1], [7, 2], [100, 25], [101, 50], [390000, 100000]]) {
    assert.equal(plugin.step(largest), step, String(largest))
  }
  for (let largest = 0.3; largest < 1e9; largest *= 1.7) {
    assert.ok(plugin.step(largest) * 4 >= largest, String(largest))
  }
})
