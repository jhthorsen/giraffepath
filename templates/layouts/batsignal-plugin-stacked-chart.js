// @ts-check
/** @typedef {import('../../static/batsignal.types.js').BatsignalContext} BatsignalContext */
/**
 * @typedef {object} StackedSeries
 * @property {number} color From 1 to 8, or 0 for gray.
 * @property {string} name
 * @property {number[]} values One for each period.
 */
/**
 * @typedef {object} StackedChart
 * @property {string[]} periods
 * @property {StackedSeries[]} series
 */
/**
 * @typedef {object} StackedPart
 * @property {StackedSeries} series
 * @property {number} from
 * @property {number} to
 */
/**
 * Positions in pixels, and the numbers on the vertical axis.
 * @typedef {object} StackedPlot
 * @property {number} left
 * @property {number} top
 * @property {number} bottom
 * @property {number} slot Width for each period.
 * @property {number} maximum
 * @property {number} step
 */
// Stacked columns, based on the line chart in plugins/charts.html of batsignal.js. Dispatch a
// "plot" event with the periods and series to draw.
// Batsignal evaluates this as an expression, so it must not have a leading semicolon.
({
  /**
   * @param {HTMLElement} el
   * @param {BatsignalContext} ctx
   * @returns {void}
   */
  init(el, ctx) {
    if (!el.hasAttribute('data-stacked-chart')) return
    const svg = /** @type {SVGSVGElement} */ (el.querySelector('svg'))
    const tooltip = /** @type {HTMLElement} */ (el.querySelector('.chart-tooltip'))
    const legends = /** @type {HTMLElement} */ (el.querySelector('.chart-legends'))
    /** @type {StackedChart} */
    let all = {periods: [], series: []}
    let chart = all
    /** @type {Set<string>} */
    const hidden = new Set()

    const draw = () => {
      tooltip.hidden = true
      chart = {periods: all.periods, series: all.series.filter(({name}) => !hidden.has(name))}
      this.draw(svg, chart)
    }
    const hide = () => { tooltip.hidden = true }
    const show = (/** @type {Event} */ evt) => {
      const column = /** @type {Element} */ (evt.target).closest('.chart-column')
      tooltip.hidden = !column
      if (column) this.showTooltip(tooltip, column, chart)
    }
    ctx.listen(legends, 'change', (/** @type {Event} */ evt) => {
      const {checked, value} = /** @type {HTMLInputElement} */ (evt.target)
      hidden[checked ? 'delete' : 'add'](value)
      draw()
    })
    ctx.listen(el, 'plot', (/** @type {CustomEvent<StackedChart>} */ evt) => {
      all = evt.detail
      this.drawLegends(legends, all.series, hidden)
      draw()
    })
    for (const name of ['pointerover', 'focusin']) ctx.listen(svg, name, show)
    for (const name of ['pointerleave', 'focusout']) ctx.listen(svg, name, hide)

    const observer = new ResizeObserver(draw)
    observer.observe(svg)
    ctx.signal?.addEventListener('abort', () => observer.disconnect(), {once: true})
  },

  /**
   * @param {Element} parent
   * @param {string} name
   * @param {Record<string, string|number>} attributes
   * @param {string} [text]
   * @returns {Element}
   */
  append(parent, name, attributes, text = '') {
    const el = document.createElementNS('http://www.w3.org/2000/svg', name)
    for (const [key, value] of Object.entries(attributes)) el.setAttribute(key, String(value))
    el.textContent = text
    parent.append(el)
    return el
  },

  /**
   * @param {SVGSVGElement} svg
   * @param {StackedChart} chart
   * @returns {void}
   */
  draw(svg, chart) {
    const {clientWidth: width, clientHeight: height} = svg
    svg.replaceChildren()
    if (!width || !chart.periods.length) return

    const totals = chart.periods.map((_, index) => this.stack(chart, index).at(-1)?.to || 0)
    const largest = Math.max(...totals)
    const step = this.step(largest)
    const [left, right] = [60, 8]
    const plot = {
      left,
      top: 12,
      bottom: height - 32,
      slot: (width - left - right) / chart.periods.length,
      maximum: Math.max(1, Math.ceil(largest / step)) * step,
      step,
    }
    this.drawGrid(svg, chart, plot)
    chart.periods.forEach((_, index) => this.drawColumn(svg, chart, plot, index))
  },

  /**
   * @param {SVGSVGElement} svg
   * @param {StackedChart} chart
   * @param {StackedPlot} plot
   * @param {number} index
   * @returns {void}
   */
  drawColumn(svg, chart, {left, top, bottom, slot, maximum}, index) {
    const parts = this.stack(chart, index)
    const label = `${chart.periods[index]}: ${this.format(parts.at(-1)?.to || 0)}`
    const column = this.append(svg, 'g', {
      class: 'chart-column', 'data-index': index, tabindex: 0, role: 'img', 'aria-label': label,
    })
    const x = left + slot * index
    // Makes the whole height react to the pointer.
    this.append(column, 'rect', {class: 'chart-hit', x, y: top, width: slot, height: bottom - top})

    const width = Math.min(24, slot * 0.75)
    const scale = (bottom - top) / maximum
    for (const {series, from, to} of parts) {
      this.append(column, 'rect', {
        class: `chart-series chart-color-${series.color}`,
        x: x + (slot - width) / 2,
        y: bottom - to * scale,
        width,
        // The gap separates the colors, but must not hide small numbers.
        height: Math.max(1, (to - from) * scale - 1),
      })
    }
  },

  /**
   * @param {SVGSVGElement} svg
   * @param {StackedChart} chart
   * @param {StackedPlot} plot
   * @returns {void}
   */
  drawGrid(svg, {periods}, {left, top, bottom, slot, maximum, step}) {
    const right = left + slot * periods.length
    for (let line = 0; line <= Math.round(maximum / step); line++) {
      const value = line * step
      const y = bottom - (bottom - top) * value / maximum
      this.append(svg, 'line', {x1: left, x2: right, y1: y, y2: y})
      const text = value.toLocaleString('en', {notation: maximum < 10000 ? 'standard' : 'compact'})
      this.append(svg, 'text', {x: left - 8, y: y + 4, 'text-anchor': 'end'}, text)
    }
    const labelWidth = periods[0].length * 10
    for (let index = 0; index < periods.length; index += Math.ceil(labelWidth / slot)) {
      const x = left + slot * (index + 0.5)
      this.append(svg, 'text', {x, y: bottom + 20, 'text-anchor': 'middle'}, periods[index])
    }
  },

  /**
   * @param {HTMLElement} legends
   * @param {StackedSeries[]} series
   * @param {Set<string>} hidden
   * @returns {void}
   */
  drawLegends(legends, series, hidden) {
    legends.querySelectorAll('label').forEach((label) => label.remove())
    for (const {color, name} of series) {
      const [label, input] = [document.createElement('label'), document.createElement('input')]
      label.className = `chart-color-${color}`
      Object.assign(input, {type: 'checkbox', checked: !hidden.has(name), value: name})
      label.append(input, name)
      legends.append(label)
    }
  },

  /**
   * @param {number} value
   * @returns {string}
   */
  format(value) {
    return value.toLocaleString('en', {maximumFractionDigits: 0})
  },

  /**
   * @param {HTMLElement} tooltip
   * @param {Element} column
   * @param {StackedChart} chart
   * @returns {void}
   */
  showTooltip(tooltip, column, chart) {
    const title = document.createElement('strong')
    title.textContent = column.getAttribute('aria-label')
    // In the same order as in the column.
    const rows = this.stack(chart, Number(column.getAttribute('data-index'))).reverse().map(({series, from, to}) => {
      const row = document.createElement('div')
      row.className = `chart-color-${series.color}`
      row.textContent = `${series.name}: ${this.format(to - from)}`
      return row
    })
    tooltip.replaceChildren(title, ...rows)

    const chartBox = /** @type {HTMLElement} */ (tooltip.offsetParent).getBoundingClientRect()
    const box = column.getBoundingClientRect()
    const isLeft = box.left - chartBox.left < chartBox.width / 2
    const left = isLeft ? box.right - chartBox.left : box.left - chartBox.left - tooltip.offsetWidth
    tooltip.style.left = `${Math.max(0, left)}px`
  },

  /**
   * The parts of a column, from the bottom.
   * @param {StackedChart} chart
   * @param {number} index
   * @returns {StackedPart[]}
   */
  stack({series}, index) {
    let to = 0
    return series
      .filter(({values}) => values[index] > 0)
      .map((series) => ({series, from: to, to: to += series.values[index]}))
  },

  /**
   * A round distance that gives at most four grid lines above zero.
   * @param {number} largest
   * @returns {number}
   */
  step(largest) {
    if (largest <= 0) return 1
    const magnitude = 10 ** Math.floor(Math.log10(largest / 4))
    return magnitude * ([1, 2, 2.5, 5].find((factor) => factor * magnitude * 4 >= largest) || 10)
  },
})
