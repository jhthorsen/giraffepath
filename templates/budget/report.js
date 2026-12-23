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
 * @typedef {Record<'account'|'category'|'date_type'|'description'|'from'|'offset'|'to', string>} BudgetFilters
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
 * @property {BudgetMonths} table
 */

/**
 * @param {BudgetTransaction} transaction
 * @param {BudgetFilters} filters
 * @returns {string} Empty without a billing date.
 */
function budgetDate(transaction, filters) {
  return (filters.date_type === 'billed' ? transaction.billed : transaction.date) || ''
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
