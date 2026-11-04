// @ts-check
/** @typedef {import('../../static/batsignal.types.js').BatsignalContext} BatsignalContext */
/** @typedef {import('../../static/batsignal.types.js').BatsignalHandler} BatsignalHandler */
// Batsignal evaluates this as an expression, so it must not have a leading semicolon.
({
  /**
   * @param {HTMLElement} el
   * @param {BatsignalContext} ctx
   * @returns {void}
   */
  init(el, ctx) {
    const kbd = el.dataset.kbd
    if (kbd == undefined) return
    // Format: data-kbd="key[,key]:handler; ctrl+shift+key:handler".
    /** @type {Map<string, BatsignalHandler[]>} */
    const bindings = new Map()
    for (const item of kbd.split(';')) {
      const split = item.indexOf(':')
      if (split < 0) continue
      const handler = /** @type {BatsignalHandler} */ Reflect.get(window, item.slice(split + 1).trim())
      if (typeof handler !== 'function' && handler != undefined) continue

      for (const combo of item.slice(0, split).split(',')) {
        const parts = combo.trim().toLowerCase().split('+')
        const key = parts.pop()
        const modifiers = new Set(parts.map((name) => name === 'control' ? 'ctrl' : name))
        if (!key || [...modifiers].some((name) => !['ctrl', 'alt', 'shift', 'meta'].includes(name))) continue
        const id = [key, ...['ctrl', 'alt', 'shift', 'meta'].map((name) => modifiers.has(name))].join('|')
        let handlers = bindings.get(id)
        if (!handlers) {
          handlers = []
          bindings.set(id, handlers)
        }
        handlers.push(handler)
      }
    }

    if (!bindings.size) return

    ctx.listen(window, 'keydown', (evt) => {
      const target = /** @type {HTMLElement} */ (evt.target)
      const textControl = target.matches?.('textarea, select, input:not([type="checkbox"]):not([type="radio"])') ||
        target.isContentEditable
      if (textControl && target !== el) return
      if (target.matches?.('input[type="checkbox"], input[type="radio"]') && target !== el && !el.contains(target)) {
        return
      }
      const key = evt.key.toLowerCase() === ' ' ? 'space' : evt.key.toLowerCase()
      const id = [key, evt.ctrlKey, evt.altKey, evt.shiftKey, evt.metaKey].join('|')
      const handlers = bindings.get(id)
      if (!handlers || evt.repeat) return
      if (el.matches(':disabled, [aria-disabled="true"]')) return

      handlers.forEach((handler) => handler(el, evt, ctx))
    })
  },
})
