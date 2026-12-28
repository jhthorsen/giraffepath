// @ts-check
/** @typedef {import('../../static/batsignal.types.js').BatsignalContext} BatsignalContext */
// The server does not know the timezone of the user, so it renders <time> elements in UTC. This
// rewrites them to local time, with "Today" and "Yesterday" for recent dates.
// Batsignal evaluates this as an expression, so it must not have a leading semicolon.
({
  /**
   * @param {HTMLElement} el
   * @param {BatsignalContext} ctx
   * @returns {void}
   */
  init(el, ctx) {
    if (el.tagName !== 'TIME') return
    const date = new Date(/** @type {HTMLTimeElement} */ (el).dateTime)
    if (Number.isNaN(date.getTime())) return

    const render = () => { el.textContent = this.format(date, new Date()) }
    render()
    // "Today" is wrong in a tab that was left open past midnight.
    ctx.listen(document, 'visibilitychange', () => { if (!document.hidden) render() })
  },

  /**
   * @param {Date} date
   * @param {Date} now
   * @returns {string}
   */
  format(date, now) {
    /** @param {number} value */
    const pad = (value) => String(value).padStart(2, '0')
    const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1)
    const day = date.toDateString() === now.toDateString()
      ? 'Today'
      : date.toDateString() === yesterday.toDateString()
        ? 'Yesterday'
        : `${String(date.getFullYear()).padStart(4, '0')}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`
    return `${day} ${pad(date.getHours())}:${pad(date.getMinutes())}`
  },
})
