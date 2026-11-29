// Batsignal evaluates this as an expression, so it must not have a leading semicolon.
({
  /**
   * @param {HTMLElement} el
   * @param {import('../../static/batsignal.types.js').BatsignalContext} ctx
   * @returns {void}
   */
  init(el, ctx) {
    if (el.tagName !== 'FORM' || !el.hasAttribute('data-confirm')) return
    ctx.listen(el, 'submit', (evt) => {
      const selector = el.dataset.confirmCount
      const count = selector ? document.querySelectorAll(selector).length : 0
      const message = (el.dataset.confirm ?? '').replaceAll('{count}', count.toString())
      if (message.length && !window.confirm(message)) evt.preventDefault()
    })
  },
})
