/** @typedef {import('../../static/batsignal.types.js').BatsignalContext} BrowserContext */
/** @typedef {'copy'|'move'} BrowserOperation */
/**
 * Floating toolbar state, populated when a file checkbox is clicked.
 * @typedef {object} BrowserFilesAction
 * @property {HTMLElement} [popover]
 * @property {HTMLInputElement} [prev]
 * @property {number} [tid] Pending hide timer.
 * @property {() => void} hide
 * @property {(el: HTMLElement & {checked?: boolean}, show?: boolean) => void} show
 */
/**
 * File paths saved in session storage for a later copy or move.
 * @typedef {object} BrowserSelection
 * @property {BrowserOperation} operation
 * @property {string[]} marked
 * @property {() => void} clear
 * @property {() => void} load
 * @property {(operation: BrowserOperation) => void} mark
 * @property {() => string[]} options Selectable file paths.
 * @property {() => string[]} selected Currently checked file paths.
 */

/** @type {BrowserFilesAction} */
window.browserFilesAction = {
  /** @returns {void} */
  hide() {
    if (!this.popover) return
    clearTimeout(browserFilesAction.tid)
    browserFilesAction.tid = setTimeout(() => {
      this.popover.dataset.open = 'false'
    }, 150)
  },
  /**
   * @param {HTMLElement & {checked?: boolean}} el Checkbox or toolbar element.
   * @param {boolean} [show=true]
   * @returns {void}
   */
  show(el, show = true) {
    if (!this.popover) this.popover = $('#browser_files_action')
    if (show === false) return this.hide()
    if (el.checked || this.popover == el) clearTimeout(browserFilesAction.tid)
    if (!el.checked) return
    const pos = el.getBoundingClientRect()
    this.popover = $('#browser_files_action')
    this.popover.dataset.open = 'true'
    this.popover.style.top = pos.top + 'px'
    this.popover.style.left = pos.right + 'px'
    this.prev = /** @type {HTMLInputElement} */ (el)
  },
}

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
   * @returns {void}
   */
  mark(operation) {
    sessionStorage.setItem(
      'giraffepath:browserSelection',
      JSON.stringify({
        operation: this.operation = operation,
        marked: this.marked = this.selected(),
      }),
    )
  },
  /** @returns {string[]} */
  options() {
    return $('tbody input[type=checkbox][name="id[]"]:not(:disabled)', (i) => i.value)
  },
  /** @returns {string[]} */
  selected() {
    return $('tbody input[type=checkbox][name="id[]"]:checked:not(:disabled)', (i) => i.value)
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

  /** @returns {void} */
  const restorePosition = () => {
    const stored = sessionStorage.getItem(`giraffepath:browserPosition:${location.pathname}`)
    if (stored === null) return
    const index = Number(stored)
    if (!Number.isInteger(index) || index < 0) return
    const row = $('tbody tr[data-rel-path]', (i) => i)[index]
    if (!row) return
    const link = $(row, 'td.name a')
    link?.focus({preventScroll: true})
    row.scrollIntoView({block: 'nearest'})
  }

  listen(window, 'pageshow', restorePosition)
  listen(window, 'focusin', (evt) => {
    const row = /** @type {Element} */ (evt.target).closest?.('tr[data-rel-path]')
    if (!row) return
    const rows = $('tbody tr[data-rel-path]', (i) => i)
    sessionStorage.setItem(`giraffepath:browserPosition:${location.pathname}`, rows.indexOf(row))
  })
  requestAnimationFrame(restorePosition)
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
  const $link = $($tr, 'td.name a')
  if ($link) $link.hidden = false
  $($tr, 'td.action-rename .icon').textContent = '\uf044'
}

/**
 * @param {KeyboardEvent} evt
 * @param {HTMLButtonElement} el
 * @returns {void}
 */
function browserActionCopy(evt, el) {
  evt.preventDefault()
  el.click()
}
/**
 * @param {KeyboardEvent} evt
 * @param {HTMLButtonElement} el
 * @returns {void}
 */
function browserActionMove(evt, el) {
  evt.preventDefault()
  el.click()
}
/**
 * @param {KeyboardEvent} evt
 * @param {HTMLButtonElement} el
 * @returns {void}
 */
function browserActionPaste(evt, el) {
  evt.preventDefault()
  el.click()
}
/**
 * @param {KeyboardEvent} evt
 * @param {HTMLButtonElement} el
 * @returns {void}
 */
function browserActionTrash(evt, el) {
  evt.preventDefault()
  el.click()
}

/**
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function browserClearSelection(evt) {
  evt.preventDefault()
  $('tbody input[type="checkbox"][name="id[]"]', (i) => i.checked = false)
  renderBrowserForms()
}

/**
 * @param {KeyboardEvent} evt
 * @param {Element} _el
 * @param {BrowserContext} _ctx
 * @param {number} [direction=1] Row traversal direction.
 * @returns {void}
 */
function browserFocusNext(evt, _el, _ctx, direction = 1) {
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
 * @param {KeyboardEvent} evt
 * @param {Element} el
 * @param {BrowserContext} ctx
 * @returns {void}
 */
function browserFocusPrevious(evt, el, ctx) {
  browserFocusNext(evt, el, ctx, -1)
}

/**
 * @param {KeyboardEvent} evt
 * @returns {Array<void>|null} Click results when a file row is focused.
 */
function browserOpen(evt) {
  const row = /** @type {Element} */ (evt.target).closest('tr[data-rel-path]')
  return row && [evt.preventDefault(), $(row, 'td.name a')?.click()]
}

/**
 * @param {KeyboardEvent} evt
 * @param {HTMLButtonElement} el
 * @returns {void}
 */
function browserRename(evt, el) {
  if (document.activeElement.closest('tr[data-rel-path]') !== el.closest('tr[data-rel-path]')) return
  evt.preventDefault()
  el.click()
}

/**
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function browserSelectAll(evt) {
  evt.preventDefault()
  $('tbody input[type="checkbox"][name="id[]"]:not(:disabled)', (i) => i.checked = true)
  renderBrowserForms()
}

/**
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function browserToggleBookmark(evt) {
  const row = /** @type {Element} */ (evt.target).closest('tr[data-rel-path]')
  const button = row && $(row, 'td.action-bookmark button')
  if (!button) return
  evt.preventDefault()
  button.click()
}

/**
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function browserToggleSelection(evt) {
  const row = /** @type {Element} */ (evt.target).closest('tr[data-rel-path]')
  /** @type {HTMLInputElement|null} */
  const checkbox = row && $(row, 'input[type="checkbox"][name="id[]"]')
  if (!checkbox || checkbox.disabled) return
  evt.preventDefault()
  checkbox.checked = !checkbox.checked
  checkbox.dispatchEvent(new Event('change', {bubbles: true}))
}

/** @returns {void} */
function renderBrowserForms() {
  const selected = browserSelection.selected().length
  $('.browser-action-copy, .browser-action-move, .browser-action-trash', (i) => {
    i.disabled = selected === 0
    i.dataset.tooltip = i.ariaLabel = i.ariaLabel.replace(/\d+/, selected)
  })

  const marked = browserSelection.marked
  $('.browser-action-paste', (i) => {
    i.disabled = selected > 0 || marked.length === 0
    i.dataset.tooltip = i.ariaLabel = i.ariaLabel.replace(/\d+/, marked.length)
  })

  const $count = $('#browser_files_action .count')
  $count.textContent = $count.textContent.replace(/\d+/, selected)

  /** @type {HTMLInputElement} */
  const $mainToggle = $('thead input[type=checkbox]')
  const options = browserSelection.options().length
  $mainToggle.checked = selected > 0
  $mainToggle.indeterminate = selected > 0 && selected < options

  /** @type {HTMLFormElement} */
  const $pasteForm = $('#browser_paste_form')
  $pasteForm.action = browserSelection.operation === 'move'
    ? $pasteForm.dataset.moveAction
    : $pasteForm.dataset.copyAction
  $($pasteForm, 'input[type=hidden]', (i) => i.remove())

  for (const path of marked) {
    for (const name of ['id[]', 'name[]']) {
      const input = document.createElement('input')
      input.type = 'hidden'
      input.name = name
      input.value = name === 'name[]' ? $pasteForm.dataset.target : path
      $pasteForm.appendChild(input)
    }
  }
}

/**
 * @param {HTMLTableRowElement} $tr
 * @param {boolean} [edit] Omit to toggle the current form visibility.
 * @returns {void}
 */
function toggleBrowserRename($tr, edit) {
  /** @type {HTMLFormElement} */
  const $form = $($tr, 'td.name form')
  if (!$($tr, 'td.name a')) return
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
    $($tr, 'td.action-rename .icon').textContent = '\uf00c'
  }
}

/**
 * @param {HTMLElement} el
 * @param {boolean} [clicked=true]
 * @returns {void}
 */
function tooltipClicked(el, clicked = true) {
  if (clicked) {
    if (el.dataset.tooltip === el.dataset.tooltipClicked) return
    el.dataset.tooltipOriginal = el.dataset.tooltip
    el.dataset.tooltip = el.dataset.tooltipClicked
    el.dataset.x = el.dataset.tooltipClicked
  } else if (el.dataset.tooltipOriginal) {
    el.dataset.tooltip = el.dataset.tooltipOriginal
    delete el.dataset.tooltipOriginal
  }
}
