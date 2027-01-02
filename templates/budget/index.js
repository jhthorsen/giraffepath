/** @typedef {import('../../static/batsignal.types.js').BatsignalContext} BudgetContext */

/**
 * Shows the transactions that came with the page. This is called from the chart, which must be
 * ready to draw them.
 * @param {HTMLElement} chart
 * @param {BudgetContext} ctx
 * @returns {void}
 */
function onBudgetLoad(chart, ctx) {
  const page = /** @type {HTMLElement} */ (chart.closest('.browser-shell'))
  const form = /** @type {HTMLFormElement} */ (page.querySelector('#budget_filters'))
  const all = readBudgetTransactions(page, form)
  const dateType = budgetControl(form, 'date_type')
  dateType.hidden = !readBudgetFilters().date_type && !all.some(({billed}) => billed)

  // What to go back to after an amount in the months was opened, which only filters the transactions.
  let monthsUrl = ''
  const render = () => renderBudget(page, form, chart, all, readBudgetFilters())
  const open = (/** @type {string} */ url) => {
    history.replaceState(history.state, '', url)
    render()
  }
  ctx.listen(page, 'input', (/** @type {Event} */ evt) => {
    const {form: owner, name, value} = /** @type {HTMLInputElement} */ (evt.target)
    if (owner !== form) return
    const isMonth = name === 'from' || name === 'to'
    const months = {from: budgetControl(form, 'from').value, to: budgetControl(form, 'to').value}
    open(budgetUrl(form, {...readBudgetFilters(), offset: '', ...(isMonth ? months : {[name]: value})}))
  })
  ctx.listen(page, 'click', (/** @type {MouseEvent} */ evt) => {
    const target = /** @type {HTMLElement|null} */ (/** @type {Element} */ (evt.target).closest('a, button'))
    // Lets the browser open links in new tabs.
    if (!target || evt.ctrlKey || evt.metaKey || evt.shiftKey) return
    if (target instanceof HTMLAnchorElement && target.href.startsWith(`${form.action}?`)) {
      evt.preventDefault()
      if (target.dataset.view) monthsUrl = location.href
      open(target.href)
    } else if (monthsUrl && target.dataset.view === 'months') {
      open(monthsUrl)
      monthsUrl = ''
    }
    if (target.dataset.view) showBudgetView(page, target.dataset.view)
    if (target.closest('#budget_pages')) page.querySelector('#budget_transactions')?.scrollIntoView()
  })
  render()
}

/**
 * @param {HTMLFormElement} form
 * @param {string} name
 * @returns {HTMLInputElement|HTMLSelectElement}
 */
function budgetControl(form, name) {
  return /** @type {HTMLInputElement|HTMLSelectElement} */ (form.elements.namedItem(name))
}

/**
 * @param {HTMLFormElement} form
 * @param {BudgetFilters} filters
 * @returns {string}
 */
function budgetUrl(form, filters) {
  return `${form.action}?${new URLSearchParams(Object.entries(filters).filter(([, value]) => value))}`
}

/**
 * @param {string} text
 * @param {string} href
 * @returns {HTMLAnchorElement}
 */
function createBudgetLink(text, href) {
  const link = document.createElement('a')
  link.href = href
  link.textContent = text
  return link
}

/**
 * @param {(string|Node)[]} cells
 * @param {'row'|'col'} [scope] Makes the first cell, or all of them, a heading.
 * @returns {HTMLTableRowElement}
 */
function createBudgetRow(cells, scope) {
  const row = document.createElement('tr')
  cells.forEach((content, index) => {
    const isHeading = scope === 'col' || (scope === 'row' && !index)
    const cell = document.createElement(isHeading ? 'th' : 'td')
    if (isHeading) cell.setAttribute('scope', scope || '')
    cell.append(content)
    row.append(cell)
  })
  return row
}

/**
 * @param {HTMLInputElement|HTMLSelectElement} select
 * @param {string[]} values
 * @returns {void}
 */
function fillBudgetSelect(select, values) {
  select.replaceChildren(...values.map((value) => new Option(value, value)))
}

/**
 * @param {number} amount
 * @param {number} [decimals] Shown when there are any.
 * @returns {string}
 */
function formatBudgetAmount(amount, decimals = 0) {
  return amount.toLocaleString('en', {
    minimumFractionDigits: decimals,
    maximumFractionDigits: decimals,
    signDisplay: 'negative',
    trailingZeroDisplay: 'stripIfInteger',
  })
}

/** @returns {BudgetFilters} */
function readBudgetFilters() {
  const url = new URLSearchParams(location.search)
  const names = ['account', 'category', 'date_type', 'description', 'from', 'group', 'offset', 'to']
  return /** @type {BudgetFilters} */ (Object.fromEntries(names.map((name) => [name, url.get(name) || ''])))
}

/**
 * @param {HTMLElement} page
 * @param {HTMLFormElement} form Has the names of the accounts, categories and files as options.
 * @returns {BudgetTransaction[]}
 */
function readBudgetTransactions(page, form) {
  /** @param {string} name */
  const names = (name) => {
    const select = /** @type {HTMLSelectElement} */ (budgetControl(form, name))
    // The first option is for all of them.
    return [...select.options].slice(1).map(({value}) => value)
  }
  const [accounts, categories, files] = [names('account'), names('category'), names('file')]
  const template = /** @type {HTMLTemplateElement} */ (page.querySelector('#budget_data'))
  const transactions = JSON.parse(template.content.textContent || '')
  return transactions.map((/** @type {[string, string|null, string, number, number, number, number]} */ row) => {
    const [date, billed, description, account, category, amount, file] = row
    return {
      date, billed, description, amount, account: accounts[account], category: categories[category], file: files[file],
    }
  })
}

/**
 * @param {HTMLElement} page
 * @param {HTMLFormElement} form
 * @param {HTMLElement} chart
 * @param {BudgetTransaction[]} all
 * @param {BudgetFilters} filters
 * @returns {void}
 */
function renderBudget(page, form, chart, all, filters) {
  const report = budgetReport(all, filters)
  /** @param {Partial<BudgetFilters>} changes */
  const urlWith = (changes) => budgetUrl(form, {...filters, offset: '', ...changes})
  const newest = [...report.allMonths].reverse()
  for (const name of ['from', 'to']) fillBudgetSelect(budgetControl(form, name), newest)
  const shown = {...filters, from: report.months[0] || '', to: report.months.at(-1) || ''}
  // Only months that give a period can be picked.
  for (const option of /** @type {NodeListOf<HTMLOptionElement>} */ (form.querySelectorAll('[name=from] option'))) {
    option.disabled = Boolean(shown.to) && option.value > shown.to
  }
  for (const option of /** @type {NodeListOf<HTMLOptionElement>} */ (form.querySelectorAll('[name=to] option'))) {
    option.disabled = option.value < shown.from
  }
  for (const [name, value] of Object.entries(shown)) {
    const control = budgetControl(form, name)
    // Setting the same value would move the cursor in some browsers.
    if (control && control.value !== value) control.value = value
  }

  const status = /** @type {HTMLElement} */ (page.querySelector('[data-status=transactions]'))
  status.textContent = `${formatBudgetAmount(report.matching.length)} of ${formatBudgetAmount(all.length)} transactions`
  chart.dispatchEvent(new CustomEvent('plot', {detail: report.chart}))
  renderBudgetMonths(/** @type {HTMLTableElement} */ (page.querySelector('#budget_months table')), report.table, urlWith)
  renderBudgetTransactions(page, report.matching, filters, urlWith)
}

/**
 * @param {HTMLTableElement} table
 * @param {BudgetMonths} months
 * @param {(changes: Partial<BudgetFilters>) => string} urlWith
 * @returns {void}
 */
function renderBudgetMonths(table, {names, rows, total}, urlWith) {
  /** @param {number[]} amounts */
  const cells = (amounts) => [...amounts, amounts.reduce((sum, amount) => sum + amount, 0)]
    .map((amount) => formatBudgetAmount(amount))
  table.tHead?.replaceChildren(createBudgetRow(['Month', ...names, 'Total'], 'col'))
  table.tBodies[0].replaceChildren(...rows.map(({month, amounts}) => {
    const links = cells(amounts).map((text, index) => {
      if (text === '0') return text
      // The total is for all accounts that are included.
      const account = index < names.length ? {account: names[index]} : {}
      const link = createBudgetLink(text, urlWith({...account, from: month, to: month}))
      link.dataset.view = 'transactions'
      return link
    })
    return createBudgetRow([month, ...links], 'row')
  }))
  const average = total.map((amount) => amount / (rows.length || 1))
  table.tFoot?.replaceChildren(
    createBudgetRow(['Total', ...cells(total)], 'row'),
    createBudgetRow(['Average', ...cells(average)], 'row'),
  )
  for (const cell of table.querySelectorAll('tr>:not(:first-child)')) cell.className = 'amount'
}

/**
 * Lists one page of transactions, since drawing all of them is slow.
 * @param {HTMLElement} page
 * @param {BudgetTransaction[]} matching
 * @param {BudgetFilters} filters
 * @param {(changes: Partial<BudgetFilters>) => string} urlWith
 * @returns {void}
 */
function renderBudgetTransactions(page, matching, filters, urlWith) {
  const size = 200
  const offset = Number(filters.offset) || 0
  const section = /** @type {HTMLElement} */ (page.querySelector('#budget_transactions'))
  const body = /** @type {HTMLElement} */ (section.querySelector('tbody'))
  body.replaceChildren(...matching.slice(offset, offset + size).map((transaction) => {
    const {account, amount, billed, category, date, description, file} = transaction
    const link = createBudgetLink(description, section.dataset.filesPath + encodeURIComponent(file))
    const row = createBudgetRow([
      budgetDate(transaction, filters), link, account, category, formatBudgetAmount(amount, 2),
    ])
    row.cells[0].className = 'time'
    row.cells[4].className = 'amount'
    // The date that is not shown.
    if (billed) row.cells[0].title = filters.date_type ? `Transaction date ${date}` : `Billing date ${billed}`
    return row
  }))
  if (!matching.length) body.append(createBudgetRow(['', 'No transactions match the filters.', '', '', '']))

  const status = /** @type {HTMLElement} */ (page.querySelector('[data-status=page]'))
  const count = Math.ceil(matching.length / size) || 1
  status.textContent = `Page ${Math.floor(offset / size) + 1} of ${count}${count > 1 ? ' ·' : ''}`
  const [, newer, separator, older] = /** @type {NodeListOf<HTMLAnchorElement>} */ (page.querySelectorAll('#budget_pages>*'))
  newer.hidden = offset <= 0
  newer.href = urlWith({offset: String(Math.max(0, offset - size) || '')})
  older.hidden = offset + size >= matching.length
  older.href = urlWith({offset: String(offset + size)})
  separator.hidden = newer.hidden || older.hidden
}

/**
 * @param {HTMLElement} page
 * @param {string} view
 * @returns {void}
 */
function showBudgetView(page, view) {
  for (const name of ['months', 'transactions']) {
    page.querySelector(`#budget_${name}`)?.toggleAttribute('hidden', name !== view)
    const button = page.querySelector(`.budget-views [data-view=${name}]`)
    button?.setAttribute('aria-pressed', String(name === view))
    button?.classList.toggle('outline', name !== view)
  }
  page.querySelector('#budget_pages')?.toggleAttribute('hidden', view !== 'transactions')
}
