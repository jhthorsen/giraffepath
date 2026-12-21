/**
 * Asks before leaving the page while `document.body.dataset.beforeunload` holds a message,
 * and requests full error pages for navigations.
 * Loaded once, before batsignal, so these listeners run before batsignal's navigation.
 * @returns {void}
 */
function navigationGuard() {
  let pageURL = location.href
  const allow = () => {
    const message = document.body.dataset.beforeunload
    if (message && !confirm(message)) return false
    delete document.body.dataset.beforeunload
    return true
  }
  /** @param {Event} evt */
  const block = (evt) => {
    evt.preventDefault()
    evt.stopImmediatePropagation()
  }

  window.addEventListener("beforeunload", (evt) => {
    if (document.body.dataset.beforeunload) evt.preventDefault()
  })
  window.addEventListener("click", (evt) => {
    const link = /** @type {Element} */ (evt.target).closest?.("a[href]")
    if (!link || link.getAttribute("href")?.startsWith("#") || link.hasAttribute("target")) return
    if (link.hasAttribute("download") || evt.button || evt.ctrlKey || evt.metaKey || evt.shiftKey || evt.altKey) return
    if (!allow()) block(evt)
  })
  window.addEventListener("submit", (evt) => {
    const form = /** @type {HTMLFormElement} */ (evt.target)
    // In-place submits keep the page, and data-confirm forms ask on their own.
    if (form.dataset.history === "none" || form.hasAttribute("data-confirm")) return
    if (!allow()) block(evt)
  })
  // Navigations update the URL, so their errors must replace the page instead of showing a notification.
  window.addEventListener("fetch", (evt) => {
    const {detail, target} = /** @type {CustomEvent<import('../../static/batsignal.types.js').BatsignalFetchEventDetail>} */ (evt)
    if (!detail.headers || !detail.options.navigation) return
    if (/** @type {HTMLElement} */ (target).dataset?.history !== "none") detail.headers.set("accept", "text/html")
  })
  // Batsignal has updated the URL by the time a navigation response is patched in.
  window.addEventListener("sse-patch-elements", () => (pageURL = location.href))
  window.addEventListener("popstate", (evt) => {
    if (allow()) return
    history.pushState({}, "", pageURL)
    evt.stopImmediatePropagation()
  })
}

navigationGuard()
