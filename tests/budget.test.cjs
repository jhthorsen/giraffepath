const assert = require('node:assert/strict')
const {readFileSync} = require('node:fs')
const {join} = require('node:path')
const {test} = require('node:test')

const source = readFileSync(join(__dirname, '../templates/budget/report.js'), 'utf8')
const budgetReport = new Function(source + '; return budgetReport')()
const defaults = Object.fromEntries(
  ['account', 'category', 'date_type', 'description', 'from', 'group', 'to'].map((name) => [name, '']))
const report = (transactions, filters = {}) => budgetReport(transactions, {...defaults, ...filters})
const spent = (date, account, category, amount, billed = null) => (
  {date, billed, account, category, amount: -amount, description: category.toLowerCase()})

test('chart colors do not change with filters', () => {
  const transactions = [...'ABCDEFGHIJ'].map((name, index) => (
    spent('2026-01-01', index > 1 ? 'Card' : 'Bank', name, 99 - index)))
  const colors = (account) => Object.fromEntries(
    report(transactions, {account}).chart.series.map(({name, color}) => [name, color]))
  assert.deepEqual(colors(''), {A: 1, B: 2, C: 3, D: 4, E: 5, F: 6, G: 7, H: 8, Other: 0})
  assert.deepEqual(colors('Card'), {I: 1, J: 2, C: 3, D: 4, E: 5, F: 6, G: 7, H: 8})
})

test('the chart has all days of short periods and months of long ones', () => {
  const transactions = [
    spent('2026-01-05', 'Card', 'Food', 10), spent('2026-01-05', 'Card', 'Food', 5),
    spent('2026-04-05', 'Card', 'Food', 1), spent('2026-02-05', 'Card', 'Salary', -100),
  ]
  const year = report(transactions).chart
  assert.deepEqual(year.periods, ['2026-01', '2026-02', '2026-03', '2026-04'])
  assert.deepEqual(year.series, [{name: 'Food', color: 1, values: [15, 0, 0, 1]}])
  const month = report(transactions, {from: '2026-01', to: '2026-01'}).chart
  assert.equal(month.periods.length, 31)
  assert.equal(month.series[0].values[4], 15)
})

test('the latest year is included unless months are picked', () => {
  const transactions = [
    spent('2024-01-05', 'Card', 'Food', 1), spent('2025-03-31', 'Card', 'Food', 2),
    spent('2025-04-01', 'Card', 'Food', 4), spent('2026-03-05', 'Card', 'Food', 8),
  ]
  for (const [from, to, expected] of [
    ['', '', [12, 12]], ['2024-01', '2026-03', [15, 27]], ['2026-03', '2025-03', [14, 13]],
    ['2025-04', '', [12, 12]], ['', '2025-03', [2, 12]], ['2020-01', '2020-02', [0, 0]],
  ]) {
    const {matching, months} = report(transactions, {from, to})
    const sum = matching.reduce((sum, {amount}) => sum - amount, 0)
    assert.deepEqual([sum, months.length], expected, `${from}..${to}`)
  }
  assert.equal(report(transactions).allMonths.length, 27)
  assert.deepEqual(report([]).months, [])
  assert.deepEqual(report([]).chart, {periods: [], series: []})
})

test('filters apply to the sums and the transactions, newest first', () => {
  const transactions = [
    spent('2026-01-05', 'Card', 'Food', 10), spent('2026-01-25', 'Bank', 'Salary', -1000, '2026-02-01'),
    spent('2026-02-05', 'Card', 'Other', 20),
  ]
  for (const [filters, total, categories] of [
    [{}, 970, ['Other', 'Salary', 'Food']],
    [{account: 'Card'}, -30, ['Other', 'Food']],
    [{category: 'Other'}, -20, ['Other']],
    [{description: ' FOOD '}, -10, ['Food']],
    [{date_type: 'billed'}, 1000, ['Salary']],
  ]) {
    const result = report(transactions, filters)
    assert.equal(result.table.total.reduce((sum, amount) => sum + amount), total, JSON.stringify(filters))
    assert.deepEqual(result.matching.map(({category}) => category), categories)
  }
})

test('the monthly table has a column per account', () => {
  const transactions = [
    spent('2025-12-05', 'Card', 'Food', 10), spent('2026-02-05', 'Card', 'Food', 20),
    spent('2026-02-06', 'bank', 'Salary', -300), spent('2026-02-07', 'Card', 'Books', 5),
  ]
  assert.deepEqual(report(transactions).table, {
    names: ['bank', 'Card'],
    rows: [
      {month: '2026-02', amounts: [300, -25]},
      {month: '2026-01', amounts: [0, 0]},
      {month: '2025-12', amounts: [0, -10]},
    ],
    total: [300, -35],
  })
  const {names, total} = report(transactions, {account: 'Card'}).table
  assert.deepEqual([names, total], [['Card'], [-35]])
})
