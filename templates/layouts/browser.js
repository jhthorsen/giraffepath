/** @typedef {import('../../static/batsignal.types.js').BatsignalContext} BrowserMenuContext */

/**
 * @param {BrowserMenuContext} ctx
 * @returns {void}
 */
function onBrowserMenuLoad(ctx) {
  const smallScreen = matchMedia('(max-width: 48rem)')
  ctx.listen(smallScreen, 'change', () => toggleBrowserMenu(false))
}

/** @returns {void} */
function closeBrowserMenu() {
  toggleBrowserMenu(false)
}

/**
 * Opens or closes the menu on small screens and next to editors. It is always visible otherwise.
 * @param {boolean} [open] Omit to toggle.
 * @returns {void}
 */
function toggleBrowserMenu(open) {
  const $menu = $('#file_browser_sidebar')
  const wasOpen = $menu.classList.contains('is-open')
  open ??= !wasOpen
  if (open === wasOpen) return
  const hadFocus = $menu.contains(document.activeElement)
  $menu.classList.add('is-animated')
  $menu.classList.toggle('is-open', open)
  const $toggles = /** @type {HTMLElement[]} */ (
    [...document.querySelectorAll('[aria-controls="file_browser_sidebar"]')]
  )
  for (const $toggle of $toggles) {
    $toggle.setAttribute('aria-expanded', String(open))
  }
  // The menu button is hidden next to the office editor, which leaves the logo.
  if (!open && hadFocus) $toggles.findLast(($toggle) => $toggle.checkVisibility())?.focus({preventScroll: true})
}
