// @ts-check
/** @typedef { {label: string, href?: string, id?: string, disabled?: boolean, checkbox?: boolean} } NotificationAction */
/** @typedef { {id: string, action: string, checked?: string[]} } NotificationActionDetail Holds the ids of the checked checkboxes. */
/** @typedef { {max?: number, value?: number | null, label?: string} } NotificationProgress */
/** @typedef { {id: string, op?: string, text?: string, progress?: NotificationProgress | null, actions?: NotificationAction[], dismissLabel?: string, timeout?: number} } NotificationDetail */
/** @typedef { {id: string, card: HTMLElement, text: HTMLElement, progress: HTMLProgressElement, actions: HTMLElement, timer: ReturnType<typeof setTimeout> | undefined, timeout: number, visible: boolean, dismissing?: boolean, resetTimer?: boolean} } NotificationItem */
// Batsignal evaluates this as an expression, so it must not have a leading semicolon.
({
  maxVisible: 3,
  /** @type {Map<string, NotificationItem>} */
  notifications: new Map(),
  /** @type {HTMLElement | null} */
  overflowNotice: null,
  /** @type {HTMLTemplateElement | null} */
  template: null,

  /**
   * @param {HTMLElement} el
   * @param {string} id
   */
  dismiss(el, id) {
    const item = this.notifications.get(id)
    if (!item || item.dismissing) return
    clearTimeout(item.timer)
    if (!item.visible || matchMedia('(prefers-reduced-motion: reduce)').matches) {
      this.remove(el, id)
      return
    }
    item.dismissing = true
    item.card.classList.add('is-dismissing')
    item.timer = setTimeout(() => this.remove(el, id), 250)
  },

  /**
   * @param {HTMLElement} el
   * @param {import('../../static/batsignal.types.js').BatsignalContext} ctx
   */
  init(el, ctx) {
    if (el.id !== 'notifications') return
    this.maxVisible = Math.max(1, Number(el.dataset.maxVisible) || 3)
    this.overflowNotice = el.querySelector('.notification-overflow')
    this.template = el.querySelector('template')

    ctx.listen(document, 'notification:show', (/** @type {CustomEvent<NotificationDetail>} */ evt) => this.show(el, ctx, evt.detail))
    ctx.listen(document, 'notification:dismiss', (/** @type {CustomEvent<{id: string}>} */ evt) => this.dismiss(el, evt.detail?.id ?? ''))
    ctx.listen(document, 'sse-notification', (/** @type {CustomEvent<import('../../static/batsignal.types.js').BatsignalResponseDataDetail>} */ evt) => {
      try { this.receive(el, ctx, JSON.parse(evt.detail.data)) }
      catch (error) { console.error('Invalid SSE notification', error) }
    })

    ctx.listen(el, 'click', evt => {
      if (!(evt.target instanceof Element)) return
      const close = evt.target.closest('.notification-dismiss')
      if (close instanceof HTMLElement) {
        const id = close.dataset.notificationDismiss ?? ''
        this.dismiss(el, id)
        ctx.dispatch(el, 'notification:action', {id, action: 'dismiss'}, {bubbles: true})
      }
      const action = evt.target.closest('[data-notification-action]')
      if (action instanceof HTMLElement) ctx.dispatch(el, 'notification:action', {
        id: action.dataset.notificationId,
        action: action.dataset.notificationAction,
        checked: Array.from(action.parentElement?.querySelectorAll('input:checked') ?? [], input => /** @type {HTMLInputElement} */ (input).value),
      }, {bubbles: true})
    })
    ctx.listen(el, 'animationend', evt => {
      if (evt.animationName !== 'notification-exit') return
      if (!(evt.target instanceof Element)) return
      const card = evt.target.closest('.notification.is-dismissing')
      if (card instanceof HTMLElement) this.remove(el, card.dataset.notificationId ?? '')
    })
    ctx.listen(el, 'destroy', () => {
      for (const item of this.notifications.values()) clearTimeout(item.timer)
    })

    // Built in notification
    ctx.listen(window, 'offline', () => this.show(el, ctx, {id: 'network_offline', text: 'You are offline.'}))
    ctx.listen(window, 'online', () => this.dismiss(el, 'network_offline'))
    if (!navigator.onLine) this.show(el, ctx, {id: 'network_offline', text: 'You are offline.'})
  },

  /**
   * @param {HTMLElement} el
   * @param {import('../../static/batsignal.types.js').BatsignalContext} ctx
   * @param {NotificationDetail} detail
   */
  receive(el, ctx, detail) {
    if (!detail || typeof detail !== 'object') return
    if (detail.op === 'dismiss') this.dismiss(el, detail.id)
    else if (detail.op === 'show') this.show(el, ctx, detail)
  },

  /**
   * @param {HTMLElement} el
   * @param {string} id
   */
  remove(el, id) {
    const item = this.notifications.get(id)
    if (!item) return
    clearTimeout(item.timer)
    item.card.remove()
    this.notifications.delete(id)
    this.render(el)
  },

  /** @param {HTMLElement} el */
  render(el) {
    const items = [...this.notifications.values()]
    const visible = items.slice(0, this.maxVisible)
    for (const item of items) {
      const isVisible = visible.includes(item)
      item.card.hidden = !isVisible
      if (isVisible && item.timeout > 0 && (!item.visible || item.resetTimer)) {
        clearTimeout(item.timer)
        item.timer = setTimeout(() => this.dismiss(el, item.id), item.timeout)
      } else if (!isVisible) {
        clearTimeout(item.timer)
        item.timer = undefined
      }
      item.visible = isVisible
      item.resetTimer = false
    }
    const overflow = items.length - visible.length
    el.dataset.overflow = String(overflow)
    el.setAttribute('aria-label', overflow ? `Notifications, ${overflow} more queued` : 'Notifications')
    if (!this.overflowNotice) return
    this.overflowNotice.hidden = overflow === 0
    this.overflowNotice.textContent = overflow ? `${overflow} more notification${overflow === 1 ? '' : 's'} queued` : ''
  },

  /**
   * @param {HTMLElement} el
   * @param {import('../../static/batsignal.types.js').BatsignalContext} ctx
   * @param {NotificationDetail} detail
   */
  show(el, ctx, detail) {
    if (!detail || typeof detail.id !== 'string' || !detail.id) return
    let item = this.notifications.get(detail.id)
    const isNew = !item
    if (item?.dismissing) {
      clearTimeout(item.timer)
      item.card.classList.remove('is-dismissing')
      item.dismissing = false
    }
    if (!item) {
      if (!this.template?.content.firstElementChild) return
      const card = /** @type {HTMLElement} */ (this.template.content.firstElementChild.cloneNode(true))
      card.dataset.notificationId = detail.id
      const text = /** @type {HTMLElement} */ (card.querySelector('.notification-text'))
      const close = /** @type {HTMLButtonElement} */ (card.querySelector('.notification-dismiss'))
      close.dataset.notificationDismiss = detail.id
      if (detail.dismissLabel) close.title = close.ariaLabel = detail.dismissLabel
      const progress = /** @type {HTMLProgressElement} */ (card.querySelector('progress'))
      const actions = /** @type {HTMLElement} */ (card.querySelector('.notification-actions'))
      item = {id: detail.id, card, text, progress, actions, timer: undefined, timeout: 0, visible: false}
      this.notifications.set(detail.id, item)
    }
    if (detail.text !== undefined) item.text.textContent = String(detail.text)
    if (detail.progress !== undefined) this.updateProgress(item.progress, detail.progress)
    if (detail.actions !== undefined) this.updateActions(item.actions, detail.id, detail.actions)
    if (detail.timeout !== undefined) {
      item.timeout = Math.max(0, Number(detail.timeout) || 0)
      item.resetTimer = true
    }
    if (isNew) el.append(item.card)
    this.render(el)
  },

  /**
   * @param {HTMLElement} container
   * @param {string} id
   * @param {NotificationAction[]} actions
   */
  updateActions(container, id, actions) {
    container.replaceChildren()
    for (const action of Array.isArray(actions) ? actions : []) {
      if (!action || typeof action.label !== 'string') continue
      if (typeof action.href === 'string') {
        let url
        try { url = new URL(action.href, location.href) } catch { continue }
        if (!['http:', 'https:'].includes(url.protocol)) continue
        const link = document.createElement('a')
        link.href = url.href
        link.textContent = action.label
        container.append(link)
      } else if (action.checkbox && action.id) {
        const input = document.createElement('input')
        input.type = 'checkbox'
        input.value = action.id
        input.disabled = Boolean(action.disabled)
        const label = document.createElement('label')
        label.append(input, action.label)
        container.append(label)
      } else if (typeof action.id === 'string' && action.id) {
        const button = document.createElement('button')
        button.type = 'button'
        button.dataset.notificationId = id
        button.dataset.notificationAction = action.id
        button.textContent = action.label
        button.disabled = Boolean(action.disabled)
        container.append(button)
      }
    }
  },

  /**
   * @param {HTMLProgressElement} progress
   * @param {NotificationProgress | null} detail
   */
  updateProgress(progress, detail) {
    progress.hidden = detail === null
    if (!detail || typeof detail !== 'object') return
    progress.max = Number(detail.max) > 0 ? Number(detail.max) : 1
    if (detail.value === null || detail.value === undefined) progress.removeAttribute('value')
    else progress.value = Math.max(0, Math.min(progress.max, Number(detail.value) || 0))
    progress.setAttribute('aria-label', detail.label || 'Progress')
  },
})
