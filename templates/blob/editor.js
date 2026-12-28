/**
 * Keyboard plugin handler for Escape: closes the editor options.
 * @param {HTMLDetailsElement} el
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function onTextOptionsEscapeKey(el, evt) {
  if (!el.open) return
  evt.preventDefault() // Do not leave the page as well
  const hadFocus = el.contains(document.activeElement)
  el.open = false
  if (hadFocus) el.querySelector('summary')?.focus()
}

/**
 * Keyboard plugin handler for Ctrl/Cmd+S: saves when there are changes, and never opens the
 * browser's "Save page" dialog.
 * @param {HTMLElement} el Code element carrying the binding.
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function onTextSaveKey(el, evt) {
  evt.preventDefault()
  const button = /** @type {HTMLButtonElement} */ (document.getElementById('text_save'))
  if (!button.disabled) el.closest('form')?.requestSubmit()
}

/**
 * Replaces the save form's textarea with highlighted code: a CodeJar editor, or a static view
 * when the file is read-only.
 * @param {HTMLFormElement} saveForm Form holding the textarea, the hidden gutter and code element.
 * @param {import('../../static/batsignal.types.js').BatsignalContext} ctx
 * @returns {Promise<void>}
 */
async function startTextEditor(saveForm, ctx) {
  const source = /** @type {HTMLTextAreaElement} */ (saveForm.elements.namedItem('source'))
  try {
    const filename = /** @type {HTMLInputElement} */ (saveForm.elements.namedItem('name')).value
    const { language, paint } = await textPainter(filename)
    if (ctx.signal?.aborted) return

    const statusLang = /** @type {HTMLElement} */ (document.getElementById('text_language'))
    statusLang.textContent = language || 'Plain text'

    const editor = /** @type {HTMLElement} */ (document.getElementById('text_editor'))
    const gutter = /** @type {HTMLElement} */ (editor.previousElementSibling)
    editor.textContent = source.value
    paint(editor)
    editor.tabIndex = 0
    editor.ariaLabel = source.readOnly ? filename : `Edit ${filename}`
    if (!source.readOnly) await textStartEditing(saveForm, editor, ctx, paint)
    if (ctx.signal?.aborted) return

    source.hidden = true
    gutter.hidden = false
    editor.hidden = false
  } catch (error) {
    console.error(error)
    if (ctx.signal?.aborted) return
    const detail = { id: 'text_editor_error', text: 'Cannot load editor. Reload to retry.', timeout: 0 }
    ctx.dispatch(document, 'notification:show', detail)
  }
}

/**
 * Handles the choices in the notification about a file that changed since it was opened.
 * @param {HTMLFormElement} saveForm Form holding the ETag of the edited version.
 * @param {import('../../static/batsignal.types.js').BatsignalContext} ctx
 * @param {() => boolean} hasConflict Whether the last save of this editor had a conflict. The
 *   notification may still be from an editor that was left.
 * @returns {void}
 */
function textHandleConflict(saveForm, ctx, hasConflict) {
  const etag = /** @type {HTMLInputElement} */ (saveForm.elements.namedItem('etag'))
  ctx.listen(document, 'notification:action', (/** @type {CustomEvent<{id: string, action: string}>} */ event) => {
    const { id, action } = event.detail
    if (id !== 'text_conflict' || !hasConflict()) return
    if (action === 'reload') {
      delete document.body.dataset.beforeunload
      location.reload()
    } else if (action === 'overwrite') {
      // Batsignal reads the form while it is submitted, so this only applies to this save.
      const edited = etag.value
      etag.value = '*'
      saveForm.requestSubmit()
      etag.value = edited
    }
  })
}

/**
 * Loads Prism and the grammar for a file, then creates a highlighter for CodeJar or a static
 * code view. The highlighter also fills the line-number gutter that precedes the code element.
 * @param {string} filename Name of the file, used to pick the language from its extension.
 * @returns {Promise<{language: string|null, paint: (code: HTMLElement) => void}>} The Prism
 *   language name, or null without a grammar, and the highlighter.
 */
async function textPainter(filename) {
  const ext = filename.includes('.') ? filename.toLowerCase().split('.').pop() ?? '' : ''
  const [name = '', ...load] = ext2lang(ext)
  if (name && !window.Prism) await import('/static/prism-core@1.30.0.js')
  // Grammars extend their dependencies when they load, so load them one at a time, in order.
  for (const dependency of load) {
    if (!Prism.languages[dependency]) await import(`/static/prism-${dependency}@1.30.0.js`)
  }

  let lines = 0
  const grammar = name ? Prism.languages[name] : null
  const paint = (/** @type {HTMLElement} */ code) => {
    const text = code.textContent || ''
    // Keep large files responsive: skip highlighting instead of running Prism on every keystroke.
    if (grammar && text.length <= 100_000) {
      code.innerHTML = Prism.highlight(text, grammar, name)
    } else if (code.firstElementChild) {
      code.textContent = text
    }
    // A trailing newline does not render an extra line in <pre>.
    const count = Math.max(1, text.split('\n').length - (text.endsWith('\n') ? 1 : 0))
    if (count === lines) return
    lines = count
    const gutter = /** @type {HTMLElement} */ (code.previousElementSibling)
    gutter.textContent = Array.from({ length: count }, (_, i) => i + 1).join('\n')
  }

  return { language: grammar ? name : null, paint }

  /**
   * @param {string} ext Lowercase file extension.
   * @returns {string[]} The Prism language name, followed by the components to load in order:
   *   dependencies first, then the language, then languages it can embed. Empty without a grammar.
   */
  function ext2lang(ext) {
    if (['sh', 'bash', 'zsh'].includes(ext)) return ['bash', 'bash']
    if (['c', 'h', 'cc', 'cpp', 'cxx', 'hpp', 'hxx', 'java', 'cs', 'kt'].includes(ext)) return ['clike', 'clike']
    if (['css', 'scss', 'less'].includes(ext)) return ['css', 'css']
    if (['html', 'htm', 'xml', 'svg', 'xhtml'].includes(ext)) {
      return ['markup', 'markup', 'css', 'clike', 'javascript']
    }
    if (['js', 'mjs', 'cjs', 'jsx'].includes(ext)) return ['javascript', 'clike', 'javascript']
    if (['md', 'markdown', 'mdown', 'mkd', 'mkdn', 'mkdown'].includes(ext)) {
      return ['markdown', 'markup', 'yaml', 'markdown']
    }
    if (['pl', 'pm', 't'].includes(ext)) return ['perl', 'perl']
    if (['py', 'pyw'].includes(ext)) return ['python', 'python']
    if (['ts', 'tsx'].includes(ext)) return ['typescript', 'clike', 'javascript', 'typescript']
    if (['yaml', 'yml'].includes(ext)) return ['yaml', 'yaml']
    if (ext === 'go') return ['go', 'clike', 'go']
    if (['json', 'lua', 'sql', 'toml'].includes(ext)) return [ext, ext]
    if (ext === 'rs') return ['rust', 'rust']
    return []
  }
}

/**
 * Makes the code view editable with CodeJar and keeps the hidden textarea in step with it.
 * @param {HTMLFormElement} saveForm Form holding the textarea.
 * @param {HTMLElement} editor Code element, already filled and painted.
 * @param {import('../../static/batsignal.types.js').BatsignalContext} ctx
 * @param {(code: HTMLElement) => void} paint Highlighter from textPainter().
 * @returns {Promise<void>}
 */
async function textStartEditing(saveForm, editor, ctx, paint) {
  const { CodeJar } = await import('/static/codejar@5.0.0.js')
  if (ctx.signal?.aborted) return

  const encodingForm = /** @type {HTMLFormElement} */ (document.getElementById('text_encoding_form'))
  const source = /** @type {HTMLTextAreaElement} */ (saveForm.elements.namedItem('source'))
  editor.ariaMultiLine = 'true'
  editor.role = 'textbox'

  // Leave Tab to move focus, so keyboard users are not trapped in the editor.
  const jar = CodeJar(editor, paint, { tab: '  ', catchTab: false, addClosing: false })
  ctx.listen(saveForm, 'destroy', () => {
    jar.destroy()
    ctx.dispatch(document, 'notification:dismiss', { id: 'text_conflict' })
    delete document.body.dataset.beforeunload
  })

  // Rich drop data must never become live HTML when contenteditable falls back to "true".
  ctx.listen(editor, 'dragover', (event) => event.preventDefault())
  ctx.listen(editor, 'drop', (event) => event.preventDefault())

  const saveBtn = /** @type {HTMLButtonElement} */ (document.getElementById('text_save'))
  let saved = source.value
  let pending = saved
  let saving = false
  let conflict = false

  const refresh = () => {
    const dirty = source.value !== saved
    // Another save would still have the old ETag, and conflict with the one in progress.
    saveBtn.disabled = !dirty || saving
    // The confirm-form plugin reads the attribute on submit; an empty message does not ask.
    encodingForm.dataset.confirm = dirty ? 'Discard unsaved text changes to switch encoding?' : ''
    if (dirty) document.body.dataset.beforeunload = 'Discard unsaved text changes?'
    else delete document.body.dataset.beforeunload
  }

  jar.onUpdate((/** @type {string} */ code) => {
    source.value = code
    refresh()
  })

  // CodeJar only updates on non-composing keyup; catch IME, dictation, spell-check and similar.
  ctx.listen(editor, 'input', () => {
    source.value = jar.toString()
    refresh()
  })
  ctx.listen(editor, 'compositionend', () => {
    const position = jar.save()
    jar.updateCode(jar.toString()) // re-highlights and calls onUpdate
    jar.restore(position)
  })

  jar.updateCode(source.value)
  textHandleConflict(saveForm, ctx, () => conflict && !saving)
  ctx.listen(saveForm, 'submit', () => {
    pending = source.value
    saving = true
    refresh()
  })
  // Batsignal aborts the save, without an event, when something else navigates.
  ctx.listen(window, 'fetch', (/** @type {CustomEvent<{options?: {navigation?: boolean}, headers?: Headers}>} */ event) => {
    if (event.target === saveForm || !event.detail.headers || !event.detail.options?.navigation) return
    saving = false
    refresh()
  })

  // Save results arrive as HTML that batsignal patches in: a notification and the line endings.
  ctx.listen(saveForm, 'fetch', (/** @type {CustomEvent<{response?: Response, error?: unknown}>} */ event) => {
    const { response, error } = event.detail
    if (!response && !error) return // The request is about to start
    saving = false
    if (response) conflict = response.status === 412
    if (response?.ok) {
      const etag = /** @type {HTMLInputElement} */ (saveForm.elements.namedItem('etag'))
      etag.value = response.headers.get('etag') ?? ''
      saved = pending
    }
    refresh()
    if (error) {
      const text = 'Save failed. Your edits are still here; retry.'
      ctx.dispatch(document, 'notification:show', { id: 'request_error', text, timeout: 0 })
    }
  })
}
