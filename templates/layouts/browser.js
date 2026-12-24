/** @typedef {import('../../static/batsignal.types.js').BatsignalContext} BrowserMenuContext */

/**
 * @param {BrowserMenuContext} ctx
 * @returns {void}
 */
function onBrowserMenuLoad(ctx) {
  const smallScreen = matchMedia('(max-width: 48rem)')
  placeBrowserTooltips(smallScreen.matches)
  ctx.listen(smallScreen, 'change', () => {
    placeBrowserTooltips(smallScreen.matches)
    toggleBrowserMenu(false)
  })
}

/** @returns {void} */
function closeBrowserMenu() {
  toggleBrowserMenu(false)
}

/**
 * Shows the tooltips of the actions above them when they are at the bottom of the screen.
 * @param {boolean} smallScreen
 * @returns {void}
 */
function placeBrowserTooltips(smallScreen) {
  for (const $action of document.querySelectorAll('.browser-shell :is(nav, [role="toolbar"]) [data-placement]')) {
    $action.dataset.placement = smallScreen ? 'top' : 'bottom'
  }
}

/**
 * Opens or closes the menu on small screens. It is always visible on larger screens.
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
  for (const $toggle of document.querySelectorAll('[aria-controls="file_browser_sidebar"]')) {
    $toggle.setAttribute('aria-expanded', String(open))
  }
  if (!open && hadFocus) $('.menu-toggle').focus({preventScroll: true})
}
