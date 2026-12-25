// @ts-check
/** @typedef {import('../../static/batsignal.types.js').BatsignalContext} TooltipContext */
/**
 * The element whose title is taken over, from entering it until leaving it.
 * @typedef {object} TooltipOwner
 * @property {HTMLElement} el
 * @property {string} text
 * @property {boolean} byFocus
 * @property {boolean} dismissed Closed by the user, and stays closed until the element is left.
 */
/**
 * Shows the title of any element in #tooltip instead of the browser's own tooltip, and gives screen
 * readers what the title says. Elements with data-title-keep are left to the browser.
 */
// Batsignal evaluates this as an expression, so it must not have a leading semicolon.
({
  /** Clicking or tapping these does something else than showing the tooltip. */
  clickable: 'a, button, input, label, select, summary, textarea, [role="button"]',
  delay: 500,
  hiddenAt: -Infinity,
  /** @type {WeakSet<Element>} Elements with an aria-label from this plugin */
  labelled: new WeakSet(),
  /** @type {TooltipOwner|null} */
  owner: null,
  /** @type {number|undefined} */
  timer: undefined,

  /** @param {HTMLElement} tooltip @returns {void} */
  dismiss(tooltip) {
    this.hide(tooltip)
    if (this.owner) this.owner.dismissed = true
  },

  /**
   * @param {HTMLElement} tooltip
   * @param {HTMLElement} el
   * @param { {byFocus?: boolean, delay?: number} } [options]
   * @returns {void}
   */
  enter(tooltip, el, {byFocus = false, delay = 0} = {}) {
    this.leave(tooltip)
    this.owner = {el, text: el.title, byFocus, dismissed: false}
    el.title = '' // Stops the browser's own tooltip, also from parent elements
    this.timer = setTimeout(() => this.show(tooltip), delay)
  },

  /**
   * @param {EventTarget|null} target
   * @returns {HTMLElement|null} The element with a tooltip at the target.
   */
  find(target) {
    const el = target instanceof Element ? target.closest('[title]') : null
    if (!(el instanceof HTMLElement) || el.hasAttribute('data-title-keep')) return null
    return el.title || el === this.owner?.el ? el : null
  },

  /** @param {HTMLElement} tooltip @returns {void} */
  hide(tooltip) {
    clearTimeout(this.timer)
    if (tooltip.matches(':popover-open')) {
      tooltip.hidePopover()
      this.hiddenAt = performance.now()
    }
    const el = this.owner?.el
    if (!el?.hasAttribute('aria-describedby')) return
    const ids = (el.getAttribute('aria-describedby') ?? '').split(/\s+/).filter((id) => id && id !== tooltip.id)
    if (ids.length) el.setAttribute('aria-describedby', ids.join(' '))
    else el.removeAttribute('aria-describedby')
  },

  /**
   * @param {Element} el
   * @param {TooltipContext} ctx
   * @returns {void}
   */
  init(el, ctx) {
    if (el.id !== 'tooltip' || !(el instanceof HTMLElement)) return
    if (!CSS.supports('position-area: top') || typeof el.showPopover !== 'function') return
    this.listen(el, ctx)

    this.label(document.documentElement)
    const observer = new MutationObserver((records) => this.update(el, records))
    observer.observe(document.documentElement, {attributeFilter: ['disabled', 'title'], childList: true, subtree: true})
    ctx.listen(el, 'destroy', () => {
      observer.disconnect()
      this.leave(el)
    })
  },

  /**
   * Names the elements that only have a title, since screen readers do not hover.
   * @param {Element} root
   * @returns {void}
   */
  label(root) {
    for (const el of [root, ...root.querySelectorAll('[title]')]) {
      if (!(el instanceof HTMLElement) || !el.title || el.hasAttribute('data-title-keep')) continue
      // An <abbr> cannot have an aria-label, but the column header it is in can.
      const header = el.localName === 'abbr' ? el.closest('th') : null
      const target = header ?? el
      const named = header ? header.hasAttribute('aria-label') : this.name(el) !== ''
      if (named && !this.labelled.has(target)) continue
      if (target.getAttribute('aria-label') !== el.title) target.setAttribute('aria-label', el.title)
      this.labelled.add(target)
    }
  },

  /** @param {HTMLElement} tooltip @returns {void} */
  leave(tooltip) {
    this.hide(tooltip)
    if (this.owner?.el.getAttribute('title') === '') this.owner.el.title = this.owner.text
    this.owner = null
  },

  /**
   * @param {HTMLElement} tooltip
   * @param {TooltipContext} ctx
   * @returns {void}
   */
  listen(tooltip, ctx) {
    ctx.listen(document, 'pointerover', (evt) => {
      const el = this.find(evt.target)
      if (el && el === this.owner?.el) return
      const touch = evt.pointerType === 'touch'
      if (!el || (touch && el.closest(this.clickable))) return this.leave(tooltip)
      const warm = tooltip.matches(':popover-open') || performance.now() - this.hiddenAt < 300
      this.enter(tooltip, el, {delay: touch || warm ? 0 : this.delay})
    })
    ctx.listen(document, 'pointerout', (evt) => {
      if (evt.pointerType !== 'touch' && !evt.relatedTarget) this.leave(tooltip) // Left the page
    })
    ctx.listen(document, 'pointerdown', (evt) => {
      const el = this.find(evt.target)
      if (!el || el.closest(this.clickable)) return this.dismiss(tooltip)
      if (el !== this.owner?.el) return this.enter(tooltip, el)
      this.owner.dismissed = false
      clearTimeout(this.timer)
      this.show(tooltip)
    }, {capture: true})
    ctx.listen(document, 'focusin', (evt) => {
      const el = this.find(evt.target)
      if (el && el !== this.owner?.el && el.matches(':focus-visible')) this.enter(tooltip, el, {byFocus: true})
    })
    ctx.listen(document, 'focusout', () => {
      if (this.owner?.byFocus) this.leave(tooltip)
    })
    /** @param {KeyboardEvent} evt */
    const press = (evt) => {
      if (['Enter', 'Escape', ' '].includes(evt.key)) this.dismiss(tooltip)
    }
    ctx.listen(document, 'keydown', press, {capture: true})
    ctx.listen(document, 'keyup', press, {capture: true}) // Closing the menu stops the keydown event
    ctx.listen(document, 'scroll', () => {
      if (!this.owner?.byFocus) this.dismiss(tooltip) // Focusing an element can scroll to it
    }, {capture: true})
  },

  /**
   * @param {HTMLElement} el
   * @returns {string} What a screen reader calls the element, without its title.
   */
  name(el) {
    const label = el.getAttribute('aria-label')?.trim()
    if (label) return label
    const ids = el.getAttribute('aria-labelledby')?.split(/\s+/) ?? []
    const labels = 'labels' in el && el.labels instanceof NodeList ? [...el.labels] : []
    const sources = ids.length ? ids.map((id) => document.getElementById(id)) : [...labels, el]
    return sources.map((source) => {
      const copy = source?.cloneNode(true)
      if (!(copy instanceof Element)) return ''
      for (const hidden of copy.querySelectorAll('[aria-hidden="true"], [hidden]')) hidden.remove()
      const alts = [...copy.querySelectorAll('img[alt], [aria-label]')]
        .map((i) => i.getAttribute('aria-label') ?? i.getAttribute('alt'))
      return [copy.textContent, ...alts].join(' ')
    }).join(' ').replace(/\s+/g, ' ').trim()
  },

  /** @param {HTMLElement} tooltip @returns {void} */
  show(tooltip) {
    const owner = this.owner
    if (!owner?.el.isConnected || owner.dismissed) return
    const {el, text} = owner
    tooltip.textContent = text
    if (!tooltip.matches(':popover-open')) tooltip.showPopover({source: el})
    // Not when the name already says it, or it would be read twice.
    if (this.name(el).toLowerCase().includes(text.replace(/\s+/g, ' ').trim().toLowerCase())) return
    const ids = (el.getAttribute('aria-describedby') ?? '').split(/\s+/).filter((id) => id && id !== tooltip.id)
    el.setAttribute('aria-describedby', [...ids, tooltip.id].join(' '))
  },

  /**
   * @param {HTMLElement} tooltip
   * @param {MutationRecord[]} records
   * @returns {void}
   */
  update(tooltip, records) {
    for (const record of records) {
      if (record.type === 'attributes' && record.target instanceof Element) this.label(record.target)
      for (const node of record.addedNodes) if (node instanceof Element) this.label(node)
    }
    const owner = this.owner
    if (!owner) return
    if (!owner.el.isConnected) return this.leave(tooltip)
    // Such as after copying, when no files are selected any more
    if (records.some((i) => i.attributeName === 'disabled' && i.target === owner.el)
      && owner.el.matches(':disabled')) this.dismiss(tooltip)
    if (!owner.el.title) return
    // A script changed the title while the tooltip was in use.
    owner.text = owner.el.title
    owner.el.title = ''
    if (tooltip.matches(':popover-open')) this.show(tooltip)
  },
})
