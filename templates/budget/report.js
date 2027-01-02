/**
 * @typedef {object} BudgetTransaction
 * @property {string} account
 * @property {number} amount Negative for spending.
 * @property {string|null} billed
 * @property {string} category
 * @property {string} date
 * @property {string} description
 * @property {string} file Path relative to the budget file.
 */
/**
 * What is kept in the URL. Empty text is the default.
 * @typedef {Record<'account'|'category'|'date_type'|'description'|'from'|'group'|'offset'|'to', string>} BudgetFilters
 */
/**
 * @typedef {object} BudgetSeries
 * @property {string} name
 * @property {number} color From 1, or 0 for the remaining series.
 * @property {number[]} values One for each period.
 */
/**
 * @typedef {object} BudgetChart
 * @property {string[]} periods
 * @property {BudgetSeries[]} series
 */
/**
 * @typedef {object} BudgetMonth
 * @property {string} month
 * @property {number[]} amounts
 */
/**
 * Income minus spending, with one amount for each account.
 * @typedef {object} BudgetMonths
 * @property {string[]} names
 * @property {BudgetMonth[]} rows Newest first.
 * @property {number[]} total
 */
/**
 * @typedef {object} BudgetReport
 * @property {string[]} allMonths
 * @property {string[]} months The included ones.
 * @property {BudgetTransaction[]} matching Newest first.
 * @property {BudgetChart} chart
 * @property {BudgetMonths} table
 */

/**
 * Spending per month, or per day for up to two months.
 * @param {BudgetTransaction[]} all
 * @param {BudgetTransaction[]} matching
 * @param {string[]} months
 * @param {BudgetFilters} filters
 * @returns {BudgetChart}
 */
function budgetChart(all, matching, months, filters) {
  const group = filters.group === 'account' ? 'account' : 'category'
  const periods = months.length > 2 ? months : months.flatMap(budgetDays)
  /** @type {Map<string, number[]>} */
  const sums = new Map()
  for (const transaction of matching) {
    if (transaction.amount >= 0) continue
    const name = transaction[group]
    const values = sums.get(name) || periods.map(() => 0)
    const period = budgetDate(transaction, filters).slice(0, periods[0].length)
    values[periods.indexOf(period)] -= transaction.amount
    sums.set(name, values)
  }

  // Filters must not change the color of a series, so the largest ones of all transactions have
  // fixed colors. Colors that are not in use go to the largest of the others.
  const fixed = budgetLargest(all, group).slice(0, 8)
  const others = budgetLargest(matching, group).filter((name) => !fixed.includes(name))
  const names = Array.from({length: 8}, (_, index) => sums.has(fixed[index]) ? fixed[index] : others.shift())
  const series = names.flatMap((name, index) => (
    name === undefined ? [] : [{name, color: index + 1, values: sums.get(name) || []}]
  ))
  if (others.length) {
    const values = periods.map((_, index) => others.reduce((sum, name) => sum + (sums.get(name)?.[index] || 0), 0))
    series.push({name: 'Other', color: 0, values})
  }
  return {periods, series}
}

/**
 * @param {BudgetTransaction} transaction
 * @param {BudgetFilters} filters
 * @returns {string} Empty without a billing date.
 */
function budgetDate(transaction, filters) {
  return (filters.date_type === 'billed' ? transaction.billed : transaction.date) || ''
}

/**
 * @param {string} month
 * @returns {string[]}
 */
function budgetDays(month) {
  const [year, number] = month.split('-').map(Number)
  const count = new Date(Date.UTC(year, number, 0)).getUTCDate()
  return Array.from({length: count}, (_, index) => `${month}-${String(index + 1).padStart(2, '0')}`)
}

/**
 * The accounts or categories with spending, largest first.
 * @param {BudgetTransaction[]} transactions
 * @param {'account'|'category'} group
 * @returns {string[]}
 */
function budgetLargest(transactions, group) {
  /** @type {Map<string, number>} */
  const totals = new Map()
  for (const {[group]: name, amount} of transactions) {
    if (amount < 0) totals.set(name, (totals.get(name) || 0) + amount)
  }
  return [...totals].sort((a, b) => a[1] - b[1] || (a[0] < b[0] ? -1 : 1)).map(([name]) => name)
}

/**
 * All months between the first and last transaction, including those without any.
 * @param {BudgetTransaction[]} transactions
 * @param {BudgetFilters} filters
 * @returns {string[]}
 */
function budgetMonths(transactions, filters) {
  const used = transactions.map((transaction) => budgetDate(transaction, filters).slice(0, 7)).filter(Boolean).sort()
  if (!used.length) return []
  const months = []
  const last = new Date(used[used.length - 1])
  for (const date = new Date(used[0]); date <= last; date.setUTCMonth(date.getUTCMonth() + 1)) {
    months.push(date.toISOString().slice(0, 7))
  }
  return months
}

/**
 * Everything shown on the page. Without picked months, the latest year is included.
 * @param {BudgetTransaction[]} all
 * @param {BudgetFilters} filters
 * @returns {BudgetReport}
 */
function budgetReport(all, filters) {
  const allMonths = budgetMonths(all, filters)
  const [from, to] = filters.from && filters.to ? [filters.from, filters.to].sort() : [filters.from, filters.to]
  const months = allMonths.filter((month) => month >= from && (!to || month <= to)).slice(from ? 0 : -12)
  const description = filters.description.trim().toLowerCase()
  const matching = all
    .filter((transaction) => {
      return months.includes(budgetDate(transaction, filters).slice(0, 7))
        && (!filters.account || transaction.account === filters.account)
        && (!filters.category || transaction.category === filters.category)
        && transaction.description.toLowerCase().includes(description)
    })
    .sort((a, b) => budgetDate(b, filters).localeCompare(budgetDate(a, filters)))

  return {
    allMonths,
    months,
    matching,
    chart: budgetChart(all, matching, months, filters),
    table: budgetTable(matching, months, filters),
  }
}

/**
 * @param {BudgetTransaction[]} matching
 * @param {string[]} months
 * @param {BudgetFilters} filters
 * @returns {BudgetMonths}
 */
function budgetTable(matching, months, filters) {
  const names = [...new Set(matching.map(({account}) => account))].sort((a, b) => a.localeCompare(b))
  const rows = new Map(months.map((month) => [month, names.map(() => 0)]))
  const total = names.map(() => 0)
  for (const transaction of matching) {
    const position = names.indexOf(transaction.account)
    const amounts = rows.get(budgetDate(transaction, filters).slice(0, 7)) || []
    amounts[position] += transaction.amount
    total[position] += transaction.amount
  }
  return {names, rows: [...rows].reverse().map(([month, amounts]) => ({month, amounts})), total}
}
