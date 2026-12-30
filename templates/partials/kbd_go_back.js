// Batsignal evaluates this as an expression, so it must not have a leading semicolon.
({
  /**
   * @param {HTMLElement} el
   * @param {import('../../static/batsignal.types.js').BatsignalContext} ctx
   * @returns {void}
   */
  init(el, ctx) {
    const shortcut = el.dataset.kbdGoBack
    if (!shortcut) return
    const keys = new Set(shortcut.split(',').map((key) => key.trim().toLowerCase()))
    ctx.listen(window, 'keydown', (evt) => {
      const target = /** @type {Element} */ (evt.target)
      if (target.matches?.('input[type="checkbox"], input[type="radio"]')) return
      if (target.matches?.('button, audio, video, input, select, textarea') && !target.closest('.media-wrapper label')) return
      // Such as Cmd+Backspace, which moves files to the trash
      if (evt.ctrlKey || evt.altKey || evt.shiftKey || evt.metaKey) return
      const key = evt.key.toLowerCase() === ' ' ? 'space' : evt.key.toLowerCase()
      if (!keys.has(key) || evt.repeat || evt.defaultPrevented || evt.isComposing) return
      // The browser closes an open menu or dialog on Escape
      if (key === 'escape' && document.querySelector('dialog[open], [popover]:popover-open:not([role="tooltip"])')) return

      /** @type {HTMLAnchorElement[]} */
      const crumbs = $('#breadcrumbs a', (i) => i)
      const parent = crumbs[Math.max(0, crumbs.length - 2)]
      if (!parent) return
      evt.preventDefault()
      history.pushState({}, null, parent.href)
      ctx.fetch(parent.href, {method: 'GET', navigation: true})
    })
  },
})
