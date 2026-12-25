// @ts-check
/** @typedef {import('../../static/batsignal.types.js').BatsignalContext} PopoverContext */
/**
 * @typedef {object} PopoverState
 * @property {HTMLElement|null} trigger
 * @property {number} [timer]
 */
// Batsignal evaluates this as an expression, so it must not have a leading semicolon.
({
  /** @type {WeakMap<HTMLElement, PopoverState>} */
  states: new WeakMap(),

  /**
   * @param {HTMLElement} popover
   * @param {PopoverContext} ctx
   * @returns {void}
   */
  bindPopover(popover, ctx) {
    const state = this.state(popover)
    ctx.listen(window, 'resize', () => this.position(popover))
    ctx.listen(window, 'scroll', () => this.position(popover), {capture: true})
    ctx.listen(popover, 'focusin', () => clearTimeout(state.timer))
    ctx.listen(popover, 'pointerenter', () => clearTimeout(state.timer))
    ctx.listen(popover, 'focusout', (evt) => {
      if (evt.relatedTarget instanceof Node && popover.contains(evt.relatedTarget)) return
      this.scheduleHide(popover, 200)
    })
    ctx.listen(popover, 'pointerleave', (evt) => {
      if (evt.pointerType === 'touch') return // Lifting the finger is not leaving
      if (evt.relatedTarget instanceof Node && (popover.contains(evt.relatedTarget)
        || state.trigger?.contains(evt.relatedTarget))) return
      this.scheduleHide(popover, 250, true)
    })
    ctx.listen(popover, 'beforetoggle', (/** @type {ToggleEvent & {source?: Element|null}} */ evt) => {
      if (evt.newState !== 'open') return
      const trigger = evt.source instanceof HTMLElement ? evt.source : state.trigger
      if (!trigger) return
      if (!ctx.dispatch(trigger, 'popover:beforeopen', {popover, trigger}, {bubbles: true, cancelable: true})) {
        state.trigger = null
        evt.preventDefault()
      } else {
        state.trigger = trigger
      }
    })
    ctx.listen(popover, 'toggle', () => {
      if (popover.matches(':popover-open')) {
        this.position(popover)
        this.sync(popover)
      } else {
        this.hide(popover)
      }
    })
    ctx.listen(popover, 'destroy', () => {
      this.hide(popover)
      this.states.delete(popover)
    })
  },

  /**
   * @param {HTMLElement} el
   * @param {HTMLElement} popover
   * @param {PopoverContext} ctx
   * @returns {void}
   */
  bindTrigger(el, popover, ctx) {
    const state = this.state(popover)
    const events = (el.dataset.popoverEvents ?? '').split(/\s+/)
    const show = () => this.show(el, popover, ctx)
    /** @param {FocusEvent|PointerEvent} evt */
    const leave = (evt) => {
      if (state.trigger !== el) return
      if (evt instanceof PointerEvent && evt.pointerType === 'touch') return
      if (evt.relatedTarget instanceof Node && (popover.contains(evt.relatedTarget)
        || el.contains(evt.relatedTarget))) return
      this.scheduleHide(popover, evt.type === 'focusout' ? 200 : 250, evt.type === 'pointerleave')
    }
    el.setAttribute('aria-controls', popover.id)
    el.setAttribute('aria-expanded', String(state.trigger === el && popover.matches(':popover-open')))

    if (el.tagName === 'BUTTON') {
      // The browser opens the popover, but not every browser tells which button did it.
      ctx.listen(el, 'click', () => { state.trigger = el })
    } else if (events.includes('click')) {
      ctx.listen(el, 'click', show)
    }
    if (events.includes('focus')) {
      if (el instanceof HTMLInputElement && ['checkbox', 'radio'].includes(el.type)) {
        ctx.listen(el, 'change', () => {
          if (el.checked) show()
          else if (state.trigger === el) this.hide(popover)
        })
      }
      ctx.listen(el, 'focus', show)
      ctx.listen(el, 'focusout', leave)
    }
    if (events.includes('hover')) {
      ctx.listen(el, 'pointerenter', show)
      ctx.listen(el, 'pointerleave', leave)
    }
    ctx.listen(el, 'destroy', () => {
      if (state.trigger === el) this.hide(popover)
    })
  },

  /** @param {HTMLElement} popover @returns {void} */
  hide(popover) {
    const state = this.state(popover)
    clearTimeout(state.timer)
    state.trigger = null
    if (popover.matches(':popover-open')) popover.hidePopover()
    this.sync(popover)
  },

  /**
   * @param {Element} el
   * @param {PopoverContext} ctx
   * @returns {void}
   */
  init(el, ctx) {
    if (!(el instanceof HTMLElement) || el.role === 'tooltip') return // The tooltip plugin handles it
    const isPopover = el.hasAttribute('popover')
    const target = el.getAttribute('popovertarget')
    if (!isPopover && !target) return
    const popover = isPopover ? el : document.getElementById(target ?? '')
    if (!popover?.hasAttribute('popover') || typeof popover.showPopover !== 'function') return
    if (isPopover) this.bindPopover(popover, ctx)
    else this.bindTrigger(el, popover, ctx)
  },

  /** @param {HTMLElement} popover @returns {void} */
  position(popover) {
    const source = this.state(popover).trigger
    if (!source?.isConnected || !popover.matches(':popover-open')) return
    // Placed by CSS. An empty value means that the browser does not support it.
    if ((getComputedStyle(popover).getPropertyValue('position-area') || 'none') !== 'none') return
    const anchor = source.getBoundingClientRect()
    const popup = popover.getBoundingClientRect()
    const desiredLeft = anchor.right + 4
    const preferredLeft = desiredLeft + popup.width <= window.innerWidth - 8
      ? desiredLeft : anchor.left - popup.width - 4
    const left = Math.max(8, Math.min(preferredLeft, window.innerWidth - popup.width - 8))
    const top = Math.max(8, Math.min(anchor.top, window.innerHeight - popup.height - 8))
    popover.style.left = `${left}px`
    popover.style.top = `${top}px`
  },

  /**
   * @param {HTMLElement} popover
   * @param {number} delay Milliseconds to allow moving between trigger and toolbar.
   * @param {boolean} [ignoreTriggerFocus=false] Pointer-leave may hide a focused checkbox's toolbar.
   * @returns {void}
   */
  scheduleHide(popover, delay, ignoreTriggerFocus = false) {
    const state = this.state(popover)
    clearTimeout(state.timer)
    state.timer = setTimeout(() => {
      const focused = popover.contains(document.activeElement)
        || (!ignoreTriggerFocus && state.trigger?.contains(document.activeElement))
      const hovered = popover.matches(':hover') || state.trigger?.matches(':hover')
      if (!focused && !hovered) this.hide(popover)
    }, delay)
  },

  /**
   * @param {HTMLElement} el
   * @param {HTMLElement} popover
   * @param {PopoverContext} ctx
   * @returns {void}
   */
  show(el, popover, ctx) {
    const state = this.state(popover)
    if (el.matches(':disabled, [aria-disabled="true"]')) return
    if (popover.matches(':popover-open')) {
      if (state.trigger !== el) {
        if (!ctx.dispatch(el, 'popover:beforeopen', {popover, trigger: el}, {bubbles: true, cancelable: true})) return
        state.trigger = el
      }
    } else {
      state.trigger = el
      popover.showPopover({source: el})
    }
    clearTimeout(state.timer)
    this.position(popover)
    this.sync(popover)
  },

  /** @param {HTMLElement} popover @returns {PopoverState} */
  state(popover) {
    let state = this.states.get(popover)
    if (!state) this.states.set(popover, state = {trigger: null})
    return state
  },

  /** @param {HTMLElement} popover @returns {void} */
  sync(popover) {
    const state = this.state(popover)
    for (const trigger of this.triggers(popover)) {
      trigger.setAttribute('aria-expanded', String(state.trigger === trigger && popover.matches(':popover-open')))
    }
  },

  /** @param {HTMLElement} popover @returns {NodeListOf<HTMLElement>} */
  triggers(popover) {
    return document.querySelectorAll(`[popovertarget="${CSS.escape(popover.id)}"]`)
  },
})
