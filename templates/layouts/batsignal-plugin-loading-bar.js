// @ts-check
/** @typedef {import('../../static/batsignal.types.js').BatsignalContext} BatsignalContext */
// Shows a guessed progress while batsignal navigates or submits a form.
// Batsignal evaluates this as an expression, so it must not have a leading semicolon.
({
  /**
   * @param {HTMLElement} el
   * @param {BatsignalContext} ctx
   * @returns {void}
   */
  init(el, ctx) {
    if (el.id !== 'loading_bar') return
    const guess = 0.9
    /** @type {Animation | undefined} */
    let animation
    /** @type {Element | null} */
    let source = null

    /** @param {Event} evt */
    const finish = (evt) => {
      // Other requests, such as loading the bookmarks, run at the same time. If one of them
      // removed the source from the page, then the events of the navigation never get here.
      if (!source || (evt.target !== source && source.isConnected)) return
      source = null
      const progress = animation?.effect?.getComputedTiming().progress
      animation?.cancel()
      // Still in the delay, so the bar was never visible.
      if (!progress) return
      animation = el.animate([
        {opacity: 1, transform: `scaleX(${guess * progress})`},
        {opacity: 1, transform: 'scaleX(1)', offset: 0.5},
        {opacity: 0, transform: 'scaleX(1)'},
      ], {duration: 300})
    }

    ctx.listen(window, 'fetch', (evt) => {
      if (evt.detail.error) return finish(evt)
      if (!evt.detail.options?.navigation) return
      // A new navigation aborts the pending one, which then never finishes.
      source = /** @type {Element} */ (evt.target)
      animation?.cancel()
      const reduced = matchMedia('(prefers-reduced-motion: reduce)').matches
      animation = el.animate([
        {opacity: 1, transform: `scaleX(${reduced ? guess : 0})`},
        {opacity: 1, transform: `scaleX(${guess})`},
      ], {delay: 100, duration: 1000, easing: 'ease-out', fill: 'forwards'})
    })
    ctx.listen(window, 'sse-patch-elements', finish)
    ctx.listen(window, 'sse-message', finish)
    ctx.listen(window, 'sse-unknown', finish)
  },
})
