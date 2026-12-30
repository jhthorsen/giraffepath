/** @typedef {import('../../static/batsignal.types.js').BatsignalContext} BrowserContext */
/** @typedef {'copy'|'move'} BrowserOperation */
/**
 * The last used file, saved in session storage for each directory.
 * @typedef {object} BrowserPosition
 * @property {number} index Row number.
 * @property {string} [path] Image shown last in the preview, used instead of the row number.
 */
/**
 * File paths saved in session storage for a later copy or move.
 * @typedef {object} BrowserSelection
 * @property {BrowserOperation} operation
 * @property {string[]} marked
 * @property {() => void} clear
 * @property {() => void} load
 * @property {(operation: BrowserOperation, paths?: string[]) => void} mark Uses the checked files by default.
 * @property {() => string[]} options Selectable file paths.
 * @property {() => string[]} selected Currently checked file paths.
 */

/** @type {BrowserSelection} */
window.browserSelection = {
  // Data
  operation: 'copy',
  marked: [],

  // Methods
  /** @returns {void} */
  clear() {
    this.operation = 'copy'
    this.marked = []
    sessionStorage.removeItem('giraffepath:browserSelection')
  },
  /** @returns {void} */
  load() {
    /** @type {Partial<Pick<BrowserSelection, 'operation'|'marked'>>} */
    const stored = JSON.parse(sessionStorage.getItem('giraffepath:browserSelection') || '{}') || {}
    this.operation = stored.operation === 'move' ? 'move' : 'copy'
    this.marked = stored.marked || []
  },
  /**
   * @param {BrowserOperation} operation
   * @param {string[]} [paths]
   * @returns {void}
   */
  mark(operation, paths = this.selected()) {
    sessionStorage.setItem(
      'giraffepath:browserSelection',
      JSON.stringify({
        operation: this.operation = operation,
        marked: this.marked = paths,
      }),
    )
  },
  /** @returns {string[]} */
  options() {
    return $('tbody input[type=checkbox][name="id[]"]', (i) => i.value)
  },
  /** @returns {string[]} */
  selected() {
    return $('tbody input[type=checkbox][name="id[]"]:checked', (i) => i.value)
  },
}

/**
 * @param {BrowserContext} ctx Lifecycle-bound helpers for the file table.
 * @returns {void}
 */
function onBrowserLoad({listen}) {
  browserSelection.load()
  $(`table input[type=checkbox]`, (i) => i.checked = false)
  renderBrowserForms()

  const area = /** @type {HTMLElement} */ ($('#upload_area'))
  // Not location, which can be encoded differently for the same directory and changes before this page is replaced.
  const key = `giraffepath:browserPosition:${area.dataset.browseUrl}`

  /** @returns {void} */
  const restorePosition = () => {
    /** @type {BrowserPosition|null} */
    const position = JSON.parse(sessionStorage.getItem(key) || 'null')
    if (!position) return
    const rows = $('tbody tr[data-rel-path]', (i) => i)
    const row = rows.find((i) => i.dataset.relPath === position.path) ?? rows[position.index]
    if (!row) return
    $(row, 'td.name a')?.focus({preventScroll: true})
    row.scrollIntoView({block: 'nearest'})
  }

  /** @param {Event} evt */
  const storeRow = (evt) => {
    const row = /** @type {Element} */ (evt.target).closest?.('tr[data-rel-path]')
    if (!row) return
    const index = $('tbody tr[data-rel-path]', (i) => i).indexOf(row)
    sessionStorage.setItem(key, JSON.stringify({index}))
  }

  listen(window, 'pageshow', restorePosition)
  listen(window, 'focusin', storeRow)
  // Safari does not focus links when they are clicked.
  listen(window, 'click', storeRow)
  requestAnimationFrame(restorePosition)
  observeBrowserThumbnails(area)
}

/**
 * Shows the old name again when renaming fails, since the page stays open.
 * @param {HTMLFormElement} el
 * @param {CustomEvent<import('../../static/batsignal.types.js').BatsignalFetchEventDetail>} evt
 * @returns {void}
 */
function onBrowserRenameFetch(el, evt) {
  const {error, response} = evt.detail
  if (!error && (!response || response.ok)) return
  $(el, 'input[type="text"]').readOnly = false
  abortBrowserRename(el.closest('tr'))
}

/**
 * @param {HTMLTableRowElement} $tr
 * @returns {void}
 */
function abortBrowserRename($tr) {
  /** @type {HTMLFormElement} */
  const $form = $($tr, 'td.name form')
  /** @type {HTMLInputElement} */
  const $input = $($form, 'input[type="text"]')
  $form.hidden = true
  $input.value = $input.defaultValue
  $($tr, 'td.name a').hidden = false
}

/**
 * @param {HTMLButtonElement} el
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function browserActionCopy(el, evt) {
  evt.preventDefault()
  el.click()
}
/**
 * @param {HTMLButtonElement} el
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function browserActionMove(el, evt) {
  evt.preventDefault()
  el.click()
}
/**
 * @param {HTMLButtonElement} el
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function browserActionPaste(el, evt) {
  evt.preventDefault()
  el.click()
}
/**
 * @param {HTMLButtonElement} el
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function browserActionTrash(el, evt) {
  evt.preventDefault()
  el.click()
}

/**
 * @param {Element} _el
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function browserClearSelection(_el, evt) {
  evt.preventDefault()
  deselectBrowserFiles()
}

/**
 * Keyboard plugin handler for the grid.
 * @param {Element} el
 * @param {KeyboardEvent} evt
 * @param {BrowserContext} ctx
 * @returns {void}
 */
function browserFocusAbove(el, evt, ctx) {
  browserFocusNext(el, evt, ctx, -browserGridColumns(evt))
}

/**
 * Keyboard plugin handler for the grid.
 * @param {Element} el
 * @param {KeyboardEvent} evt
 * @param {BrowserContext} ctx
 * @returns {void}
 */
function browserFocusBelow(el, evt, ctx) {
  browserFocusNext(el, evt, ctx, browserGridColumns(evt))
}

/**
 * @param {Element} _el
 * @param {KeyboardEvent} evt
 * @param {BrowserContext} _ctx
 * @param {number} [direction=1] Rows to move, which is more than one in a grid.
 * @returns {void}
 */
function browserFocusNext(_el, evt, _ctx, direction = 1) {
  const rows = $('tbody tr[data-rel-path]', (i) => i)
  const row = /** @type {Element} */ (evt.target).closest('tr[data-rel-path]')
  if (!rows.length) return
  const index = row ? rows.indexOf(row) : (direction < 0 ? rows.length : -1)
  for (let i = index + direction; i >= 0 && i < rows.length; i += direction) {
    const link = $(rows[i], 'td.name a')
    if (!link) continue
    evt.preventDefault()
    link.focus({preventScroll: true})
    rows[i].scrollIntoView({block: 'nearest'})
    return
  }
}

/**
 * @param {Element} el
 * @param {KeyboardEvent} evt
 * @param {BrowserContext} ctx
 * @returns {void}
 */
function browserFocusPrevious(el, evt, ctx) {
  browserFocusNext(el, evt, ctx, -1)
}

/**
 * @param {KeyboardEvent} evt
 * @returns {number} Files beside each other in the grid, or 1 to start from the first or last file.
 */
function browserGridColumns(evt) {
  if (!(/** @type {Element} */ (evt.target).closest('tr[data-rel-path]'))) return 1
  const tops = $('tbody tr[data-rel-path]', (i) => i.offsetTop)
  return tops.filter((top) => top === tops[0]).length
}

/**
 * @param {Element} _el
 * @param {KeyboardEvent} evt
 * @returns {Array<void>|null} Click results when a file row is focused.
 */
function browserOpen(_el, evt) {
  const row = /** @type {Element} */ (evt.target).closest('tr[data-rel-path]')
  return row && [evt.preventDefault(), $(row, 'td.name a')?.click()]
}

/**
 * @param {Element} _el
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function browserRename(_el, evt) {
  const row = /** @type {Element} */ (evt.target).closest('tr[data-rel-path]')
  if (!row) return
  evt.preventDefault()
  toggleBrowserRename(row)
}

/**
 * @param {Element} _el
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function browserSelectAll(_el, evt) {
  evt.preventDefault()
  $('tbody input[type="checkbox"][name="id[]"]', (i) => i.checked = true)
  renderBrowserForms()
}

/**
 * @param {Element} _el
 * @param {Event} evt
 * @param {BrowserContext} ctx
 * @param {HTMLTableRowElement|null} [row] The row of the event target by default.
 * @returns {Promise<void>}
 */
async function browserToggleBookmark(_el, evt, ctx, row = evt.target.closest('tr[data-rel-path]')) {
  if (!row) return
  evt.preventDefault()
  const bookmarked = row.dataset.bookmarked === 'true'
  const response = await ctx.fetch(row.dataset.bookmarkUrl, {method: bookmarked ? 'DELETE' : 'POST'})
  if (!response?.ok) return
  row.dataset.bookmarked = String(!bookmarked)
  ctx.dispatch(document.getElementById('browser_locations'), 'refresh-bookmarks')
}

/**
 * @param {Element} _el
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function browserToggleSelection(_el, evt) {
  const row = /** @type {Element} */ (evt.target).closest('tr[data-rel-path]')
  /** @type {HTMLInputElement|null} */
  const checkbox = row && $(row, 'input[type="checkbox"][name="id[]"]')
  if (!checkbox) return
  evt.preventDefault()
  checkbox.checked = !checkbox.checked
  checkbox.dispatchEvent(new Event('change', {bubbles: true}))
}

/**
 * Forgets the files marked to be copied or moved.
 * @returns {void}
 */
function cancelBrowserPaste() {
  browserSelection.clear()
  renderBrowserForms()
}

/**
 * Closes the file menu. This moves focus back, so call it before focusing something else.
 * @returns {HTMLTableRowElement|undefined} The row the menu was opened for.
 */
function closeFileMenu() {
  const $menu = $('#file_menu')
  $menu.hidePopover()
  return $('tbody tr[data-rel-path]', (i) => i).find((i) => i.dataset.relPath === $menu.dataset.relPath)
}

/** @returns {void} */
function deselectBrowserFiles() {
  $('tbody input[type="checkbox"][name="id[]"]', (i) => i.checked = false)
  renderBrowserForms()
}

/**
 * Remembers files for a later paste.
 * @param {BrowserOperation} operation
 * @param {string[]} [paths] Uses the checked files by default.
 * @returns {void}
 */
function markSelectedFiles(operation, paths) {
  browserSelection.mark(operation, paths)
  deselectBrowserFiles()
}

/**
 * Loads the thumbnails in the grid when they are almost visible. Those that are scrolled away before they are loaded
 * are cancelled, since only a few can be made at the same time.
 * @param {HTMLElement} area The element that scrolls.
 * @returns {void}
 */
function observeBrowserThumbnails(area) {
  const observer = new IntersectionObserver((entries) => {
    for (const {isIntersecting, target} of entries) {
      const image = /** @type {HTMLImageElement} */ (target)
      if (isIntersecting && !image.hasAttribute('src')) image.src = image.dataset.src
      if (!isIntersecting && !image.complete) image.removeAttribute('src')
    }
  }, {root: area, rootMargin: '50% 0%'})
  $('.thumbnail img', (i) => observer.observe(i))
}

/**
 * Makes the file menu, which all rows share, act on the given row.
 * @param {HTMLTableRowElement} row
 * @returns {void}
 */
function prepareFileMenu(row) {
  const $menu = $('#file_menu')
  // Lets the button of another row move the menu there instead of closing it.
  if ($menu.matches(':popover-open') && $menu.dataset.relPath !== row.dataset.relPath) $menu.hidePopover()
  $menu.dataset.relPath = row.dataset.relPath

  /** @type {HTMLInputElement|null} */
  const $checkbox = $(row, 'input[type="checkbox"][name="id[]"]')
  $($menu, '[data-action="select"]').closest('li').hidden = !$checkbox || $checkbox.checked

  const bookmarked = row.dataset.bookmarked === 'true'
  const $bookmark = $($menu, '[data-action="bookmark"]')
  $($bookmark, '.icon').textContent = bookmarked ? '\uf02e' : '\uf097'
  $($bookmark, '.label').textContent = bookmarked ? 'Remove bookmark' : 'Bookmark'
  $($menu, '[data-action="download"]').href = row.dataset.downloadUrl
}

/** @returns {void} */
function renderBrowserForms() {
  const selected = browserSelection.selected().length

  $('.browser-action-copy, .browser-action-move, .browser-action-trash', (i) => {
    i.disabled = selected === 0
    i.title = i.ariaLabel = i.ariaLabel.replace(/\d+/, selected)
  })

  const $count = $('#browser_files_action .count')
  $count.textContent = $count.textContent.replace(/\d+/, selected)

  /** @type {HTMLInputElement} */
  const $mainToggle = $('thead input[type=checkbox]')
  const options = browserSelection.options().length
  $mainToggle.hidden = options === 0
  $mainToggle.checked = selected > 0
  $mainToggle.indeterminate = selected > 0 && selected < options

  renderBrowserPaste()
}

/**
 * Shows the floating paste form while files are marked to be copied or moved.
 * @returns {void}
 */
function renderBrowserPaste() {
  const {marked, operation} = browserSelection
  const isMove = operation === 'move'
  /** @type {HTMLFormElement} */
  const $form = $('#browser_paste_form')
  const {canCreate, copyAction, moveAction, target} = $form.dataset
  $form.hidden = marked.length === 0
  $form.action = isMove ? moveAction : copyAction

  const alreadyHere = marked.every((path) => path.split('/').slice(0, -1).join('/') === target)
  /** @type {HTMLButtonElement} */
  const $button = $($form, '.browser-action-paste')
  $($button, '.icon').textContent = isMove ? '\uf0c4' : '\uf0c5'
  $($button, '.label').textContent =
    `${isMove ? 'Move' : 'Copy'} ${marked.length} ${marked.length === 1 ? 'file' : 'files'}`
  $button.disabled = marked.length === 0 || canCreate !== 'true' || (isMove && alreadyHere)

  $($form, 'input[type=hidden]', (i) => i.remove())
  for (const path of marked) {
    for (const name of ['id[]', 'name[]']) {
      const input = document.createElement('input')
      input.type = 'hidden'
      input.name = name
      input.value = name === 'name[]' ? target : path
      $form.appendChild(input)
    }
  }
}

/**
 * Does nothing for read-only files, which have no form.
 * @param {HTMLTableRowElement} $tr
 * @param {boolean} [edit] Omit to toggle the current form visibility.
 * @returns {void}
 */
function toggleBrowserRename($tr, edit) {
  /** @type {HTMLFormElement} */
  const $form = $($tr, 'td.name form')
  if (!$form) return
  if (edit == undefined) edit = $form.hidden

  /** @type {HTMLInputElement} */
  const $input = $($form, 'input[type="text"]')
  if ($input.readOnly) return

  const val = $input.value.trim()
  if (edit == false && val.length > 0 && val !== $input.defaultValue) {
    const relDir = $form.dataset.relDir
    $($form, 'input[name="name[]"]').value = relDir ? `${relDir}/${val}` : val
    $input.form.requestSubmit()
    $input.readOnly = true
  } else if (edit == false) {
    abortBrowserRename($tr)
  } else {
    // Show the rename form and hide the link
    $($tr, 'td.name a').hidden = true
    $form.hidden = false
    $input.value = $input.defaultValue
    $input.focus()
    $input.select()
  }
}

/**
 * Asks before moving the file to the trash, whatever files are selected. Shift skips the question.
 * @param {HTMLTableRowElement} row
 * @returns {void}
 */
function trashFile(row) {
  const path = row.dataset.relPath
  const $form = $('#file_trash_form')
  $($form, 'input').value = path
  $form.dataset.confirm = `Are you sure you want to move "${path.split('/').pop()}" to the trash?`
  $form.requestSubmit()
}
