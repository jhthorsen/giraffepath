// Batsignal evaluates this as an expression, so it must not have a leading semicolon.
({
  /**
   * Asks for the data-confirm message before submitting a form. With data-confirm-skip="shift", holding shift
   * when clicking or pressing a key to submit skips the question.
   * @param {HTMLElement} el
   * @param {import('../../static/batsignal.types.js').BatsignalContext} ctx
   * @returns {void}
   */
  init(el, ctx) {
    if (el.tagName !== 'FORM' || !el.hasAttribute('data-confirm')) return
    let shift = false
    if (el.dataset.confirmSkip === 'shift') {
      /** @param {MouseEvent|KeyboardEvent} evt */
      const remember = (evt) => {
        if (evt.isTrusted) shift = evt.shiftKey // Shortcuts call click(), which knows nothing about shift
      }
      ctx.listen(window, 'click', remember, {capture: true})
      ctx.listen(window, 'keydown', remember, {capture: true})
    }
    ctx.listen(el, 'submit', (evt) => {
      if (shift) return
      const selector = el.dataset.confirmCount
      const count = selector ? document.querySelectorAll(selector).length : 0
      const message = (el.dataset.confirm ?? '').replaceAll('{count}', count.toString())
      if (message.length && !window.confirm(message)) evt.preventDefault()
    })
  },
})
