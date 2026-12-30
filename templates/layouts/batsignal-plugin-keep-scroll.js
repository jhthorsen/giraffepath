// @ts-check
/** @typedef {import('../../static/batsignal.types.js').BatsignalContext} BatsignalContext */
// Keeps the scroll position of elements with data-keep-scroll="key" for the browser session, also
// when the page is opened again from a link. Elements with the same key share the position.
// Batsignal evaluates this as an expression, so it must not have a leading semicolon.
({
  /**
   * @param {HTMLElement} el
   * @param {BatsignalContext} ctx
   * @returns {void}
   */
  init(el, ctx) {
    if (!el.dataset.keepScroll) return
    const key = `batsignal:keepScroll:${el.dataset.keepScroll}`

    const restore = () => {
      const stored = sessionStorage.getItem(key)
      if (stored !== null) el.scrollTop = Number(stored)
    }

    ctx.listen(el, 'scroll', () => sessionStorage.setItem(key, String(el.scrollTop)))
    ctx.listen(window, 'pageshow', restore)
    restore()
  },
})
