/** @typedef {'ask'|'replace'|'skip'} UploadPolicy */
/** @typedef {'replace'|'skip'|'cancel'} UploadConflictChoice */
/** @typedef { {status: number, response: string} } UploadResponse */
/** @typedef { {uploaded?: boolean, failed?: boolean, skipped?: boolean, cancelled?: boolean, error?: string} } UploadFileOutcome */
/** @typedef { {uploaded: number, failed: number, skipped: number, cancelled: boolean, completedBytes: number, totalBytes: number, total: number, errors: string[], conflictPolicy: UploadPolicy} } UploadResult */

/**
 * @param {HTMLElement} el
 * @param {BrowserContext} ctx
 * @returns {void}
 */
function onBrowserUploadLoad(el, ctx) {
  /** @type {string|null} */
  let dropTarget = null
  el.dataset.pageUrl = location.href
  ctx.listen(window, 'fetch', evt => onListingFormFetch(el, evt))
  ctx.listen(el, 'refresh-listing', () => refreshBrowserListing(el, ctx))
  ctx.listen(document, 'notification:action', (/** @type {CustomEvent<NotificationActionDetail>} */ evt) => {
    if (evt.detail?.id === 'browser_upload' && evt.detail.action === 'refresh') refreshBrowserListing(el, ctx)
  })
  ctx.listen(window, 'dragover', evt => {
    if (!hasUploadFiles(evt)) return
    evt.preventDefault()
    const hovered = document.elementFromPoint(evt.clientX, evt.clientY)
    const link = hovered?.closest('a.action-browse[data-upload-target]')
    const targetLink = link instanceof HTMLAnchorElement && el.contains(link) ? link : null
    dropTarget = targetLink?.dataset.uploadTarget ?? null
    clearUploadDropTarget(el)
    el.classList.toggle('is-drop-target', targetLink === null)
    targetLink?.classList.add('is-drop-target')
    if (evt.dataTransfer) evt.dataTransfer.dropEffect = 'copy'
  })
  ctx.listen(window, 'dragleave', evt => {
    if (evt.relatedTarget instanceof Node && el.contains(evt.relatedTarget)) return
    dropTarget = null
    clearUploadDropTarget(el)
  })
  ctx.listen(window, 'drop', evt => {
    if (!hasUploadFiles(evt)) return
    evt.preventDefault()
    const target = dropTarget ?? el.dataset.uploadTarget ?? ''
    const files = Array.from(evt.dataTransfer?.files ?? [])
    dropTarget = null
    clearUploadDropTarget(el)
    if (files.length) uploadFiles(el, files, target, ctx)
  })
}

/**
 * Marks forms while they are being submitted, since refreshing the listing would abort them.
 * @param {HTMLElement} el
 * @param {CustomEvent<import('../../static/batsignal.types.js').BatsignalFetchEventDetail>} evt
 * @returns {void}
 */
function onListingFormFetch(el, evt) {
  const form = evt.target
  if (!(form instanceof HTMLFormElement) || form.method !== 'post') return
  const {error, response} = evt.detail
  if (!error && !response) {
    form.dataset.submitting = 'true'
    return
  }
  delete form.dataset.submitting
  if (!response?.ok) refreshAfterUpload(el, false) // A successful response replaces the listing
}

/**
 * @param {Event} _evt
 * @param {HTMLInputElement} el
 * @param {BrowserContext} ctx
 * @returns {void}
 */
function onUploadFilePickerChange(_evt, el, ctx) {
  const area = document.querySelector('#upload_area')
  if (area instanceof HTMLElement && el.files?.length) {
    uploadFiles(area, Array.from(el.files), area.dataset.uploadTarget ?? '', ctx)
  }
  el.value = ''
}

/**
 * @param {File} file
 * @param {string} target
 * @param {number} index
 * @param {number} count
 * @param {number} totalBytes
 * @param {number} completedBytes
 * @param {number} loaded
 * @param {number} size
 * @returns {void}
 */
function onUploadProgress(file, target, index, count, totalBytes, completedBytes, loaded, size) {
  const percent = size ? Math.round(loaded / size * 100) : 100
  const overall = totalBytes ? (completedBytes + loaded) / totalBytes * 100 : (index + 1) / count * 100
  notifyUpload({
    id: 'browser_upload',
    text: `Uploading to ${uploadTargetLabel(target)}: file ${index + 1} of ${count}, ${file.name} (${percent}%)`,
    progress: {max: 100, value: overall, label: `Overall upload progress, current file ${percent}%`},
    timeout: 0,
  })
}

/**
 * @param {HTMLElement} el
 * @param {string} target
 * @param {string} name
 * @returns {Promise<number>}
 */
function checkUploadFile(el, target, name) {
  return new Promise(resolve => {
    const request = new XMLHttpRequest()
    request.open('HEAD', uploadUrl(el, target, name).href)
    request.setRequestHeader('X-Upload-CSRF', el.dataset.uploadCsrf ?? '')
    request.onload = () => resolve(request.status)
    request.onerror = () => resolve(0)
    request.send()
  })
}

/** @param {HTMLElement} el @returns {void} */
function clearUploadDropTarget(el) {
  el.classList.remove('is-drop-target')
  el.querySelectorAll('a.action-browse.is-drop-target').forEach(node => node.classList.remove('is-drop-target'))
}

/**
 * @param {BrowserContext} ctx
 * @param {string} name
 * @param {boolean} hasMore Whether to offer to use the choice for the remaining files as well.
 * @returns {Promise<{choice: UploadConflictChoice, all: boolean}>}
 */
function conflictChoice(ctx, name, hasMore) {
  return new Promise(resolve => {
    const controller = new AbortController()
    const signal = ctx.signal
      ? AbortSignal.any([ctx.signal, controller.signal])
      : controller.signal
    ctx.listen(document, 'notification:action', (/** @type {CustomEvent<NotificationActionDetail>} */ evt) => {
      const detail = evt.detail
      if (detail?.id !== 'browser_upload_conflict') return
      controller.abort()
      document.dispatchEvent(new CustomEvent('notification:dismiss', {
        detail: {id: 'browser_upload_conflict'},
      }))
      const choice = detail.action === 'replace' || detail.action === 'skip' ? detail.action : 'cancel'
      resolve({choice, all: detail.checked?.includes('all') ?? false})
    }, {signal})
    notifyUpload({
      id: 'browser_upload_conflict',
      text: `${name} already exists. Choose what to do.`,
      progress: null,
      timeout: 0,
      dismissLabel: hasMore ? 'Cancel remaining uploads' : 'Cancel upload',
      actions: [
        {id: 'replace', label: 'Overwrite'},
        {id: 'skip', label: 'Skip'},
        ...(hasMore ? [{id: 'all', label: 'Apply to all', checkbox: true}] : []),
      ],
    })
  })
}

/**
 * @param {HTMLElement} el
 * @param {UploadResult} result
 * @returns {void}
 */
function finishUpload(el, result) {
  const active = Number(el.dataset.activeUploads) - 1
  el.dataset.activeUploads = String(active)
  el.classList.toggle('is-uploading', active > 0)
  const needsRefresh = refreshAfterUpload(el, result.uploaded > 0)
  const summary = [`Uploaded ${result.uploaded} of ${result.total} files`]
  if (result.skipped) summary.push(`${result.skipped} skipped`)
  if (result.failed) summary.push(`${result.failed} failed`)
  if (result.cancelled) summary.push('remaining uploads cancelled')
  if (result.errors.length) summary.push(result.errors[0])
  notifyUpload({
    id: 'browser_upload',
    text: summary.join(' · '),
    progress: {max: 100, value: result.totalBytes ? result.completedBytes / result.totalBytes * 100 : 100, label: 'Upload complete'},
    timeout: result.failed || needsRefresh ? 0 : 8000,
    actions: needsRefresh ? [{id: 'refresh', label: 'Refresh listing'}] : [],
  })
  if (result.errors.length > 1) {
    notifyUpload({
      id: 'browser_upload_errors',
      text: `Upload errors: ${result.errors.join(' · ')}`,
      timeout: 0,
    })
  }
}

/** @param {DragEvent} evt @returns {boolean} */
function hasUploadFiles(evt) {
  return Array.from(evt.dataTransfer?.types ?? []).includes('Files')
}

/** @param {NotificationDetail} detail @returns {void} */
function notifyUpload(detail) {
  document.dispatchEvent(new CustomEvent('notification:show', {detail}))
}

/**
 * Refreshes the listing of the directory that was open when the upload started, once it has no other active uploads.
 * @param {HTMLElement} el The upload area the upload started from, which may have left the page.
 * @param {boolean} changed Whether any files were uploaded.
 * @returns {boolean} True if the user has to refresh, since a file is being named in the listing.
 */
function refreshAfterUpload(el, changed) {
  /** @type {HTMLElement|null} */
  const area = document.querySelector('#upload_area')
  if (!area || area.dataset.browseUrl !== el.dataset.browseUrl) return false
  if (changed) area.dataset.uploadChanged = 'true'
  if (!area.dataset.uploadChanged || Number(area.dataset.activeUploads)) return false
  if (area.dataset.pageUrl !== location.href) return false // Another page is loading
  if (document.querySelector('form[data-submitting]')) return false
  if (area.querySelector('tbody form:not([hidden]) input[type="text"]')) return true
  area.dispatchEvent(new CustomEvent('refresh-listing'))
  return false
}

/**
 * Loads the listing again, keeping the checked files and the scroll position.
 * @param {HTMLElement} el
 * @param {BrowserContext} ctx
 * @returns {Promise<void>}
 */
async function refreshBrowserListing(el, ctx) {
  const url = el.dataset.browseUrl ?? ''
  /** @type {string[]} */
  let selected = []
  let scrollTop = 0
  // Runs before the event reaches the window, where batsignal replaces the page.
  ctx.listen(el, 'sse-patch-elements', () => {
    selected = browserSelection.selected()
    scrollTop = el.scrollTop
  })
  // As a navigation, it is aborted when the user opens another page.
  await ctx.fetch(url, {navigation: true})

  /** @type {HTMLElement|null} */
  const area = document.querySelector('#upload_area')
  if (!area || area === el || area.dataset.browseUrl !== url) return
  area.scrollTop = scrollTop
  $('tbody input[type=checkbox][name="id[]"]', (i) => i.checked = selected.includes(i.value))
  renderBrowserForms()
}

/**
 * Asks what to do with an existing file, unless the user has chosen for all files.
 * @param {BrowserContext} ctx
 * @param {File} file
 * @param {boolean} hasMore
 * @param {UploadResult} result Remembers a choice for all files.
 * @returns {Promise<UploadConflictChoice>}
 */
async function resolveUploadConflict(ctx, file, hasMore, result) {
  if (result.conflictPolicy !== 'ask') return result.conflictPolicy
  const {choice, all} = await conflictChoice(ctx, file.name, hasMore)
  if (all && choice !== 'cancel') result.conflictPolicy = choice
  return choice
}

/**
 * @param {HTMLElement} el
 * @param {File} file
 * @param {string} target
 * @param {UploadPolicy} policy
 * @param {(loaded: number, size: number) => void} onProgress
 * @param {string} name
 * @returns {Promise<UploadResponse>}
 */
function sendUploadFile(el, file, target, policy, onProgress, name) {
  return new Promise(resolve => {
    const request = new XMLHttpRequest()
    request.open('POST', uploadUrl(el, target, name, policy).href)
    request.setRequestHeader('Content-Type', 'application/octet-stream')
    request.setRequestHeader('X-Upload-CSRF', el.dataset.uploadCsrf ?? '')
    request.upload.onprogress = evt => {
      if (evt.lengthComputable) onProgress(evt.loaded, evt.total)
    }
    request.onload = () => resolve({status: request.status, response: request.responseText})
    request.onerror = () => resolve({status: 0, response: 'Network error'})
    request.send(file)
  })
}

/**
 * @param {HTMLElement} el
 * @param {File[]} files
 * @param {string} target
 * @param {BrowserContext} ctx
 * @returns {Promise<void>}
 */
async function uploadFiles(el, files, target, ctx) {
  const totalBytes = files.reduce((sum, file) => sum + file.size, 0)
  /** @type {UploadResult} */
  const result = {uploaded: 0, failed: 0, skipped: 0, cancelled: false, completedBytes: 0, totalBytes, total: files.length, errors: [], conflictPolicy: 'ask'}
  notifyUpload({
    id: 'browser_upload',
    text: `Uploading ${files.length} file${files.length === 1 ? '' : 's'} to ${uploadTargetLabel(target)}`,
    progress: {max: 100, value: 0, label: 'Upload progress'},
    timeout: 0,
    actions: [],
  })
  el.dataset.activeUploads = String(Number(el.dataset.activeUploads ?? 0) + 1)
  el.classList.add('is-uploading')
  for (let index = 0; index < files.length; index++) {
    const outcome = await uploadOne(el, files[index], target, index, result, ctx)
    if (outcome.cancelled) {
      result.cancelled = true
      break
    }
    if (outcome.uploaded) result.uploaded++
    if (outcome.failed) result.failed++
    if (outcome.skipped) result.skipped++
    if (outcome.error) result.errors.push(outcome.error)
    result.completedBytes += files[index].size
  }
  finishUpload(el, result)
}

/**
 * @param {HTMLElement} el
 * @param {File} file
 * @param {string} target
 * @param {number} index
 * @param {UploadResult} result Progress of all the files.
 * @param {BrowserContext} ctx
 * @returns {Promise<UploadFileOutcome>}
 */
async function uploadOne(el, file, target, index, result, ctx) {
  const {completedBytes, total, totalBytes} = result
  const hasMore = index + 1 < total
  /** @type {UploadPolicy} */
  let policy = 'ask'
  const check = await checkUploadFile(el, target, file.name)
  if (check === 409) {
    const choice = await resolveUploadConflict(ctx, file, hasMore, result)
    if (choice === 'cancel') return {cancelled: true}
    if (choice === 'skip') return {skipped: true}
    policy = choice
  } else if (check !== 204) {
    const reason = check === 413 ? 'File exceeds the configured upload limit' : `Server returned HTTP ${check}`
    return {failed: true, error: `${file.name}: ${reason}`}
  }

  let response = await sendUploadFile(el, file, target, policy,
    (loaded, size) => onUploadProgress(file, target, index, total, totalBytes, completedBytes, loaded, size), file.name)
  if (response.status === 409 && policy === 'ask') { // Created after the check
    const choice = await resolveUploadConflict(ctx, file, hasMore, result)
    if (choice === 'cancel') return {cancelled: true}
    if (choice === 'skip') return {skipped: true}
    policy = choice
    response = await sendUploadFile(el, file, target, policy,
      (loaded, size) => onUploadProgress(file, target, index, total, totalBytes, completedBytes, loaded, size), file.name)
  }
  if (response.status >= 200 && response.status < 300) return {uploaded: true}
  const reason = response.status === 413 ? 'File exceeds the configured upload limit'
    : response.status === 403 ? 'Upload permission denied or session expired'
      : response.status === 409 ? 'Cannot be overwritten'
        : `Server returned HTTP ${response.status}`
  return {failed: true, error: `${file.name}: ${reason}`}
}

/**
 * @param {string} target
 * @returns {string} The path, with a word joiner that prevents a line break after the first slash.
 */
function uploadTargetLabel(target) {
  return `/\u2060${target}`
}

/**
 * @param {HTMLElement} el
 * @param {string} target
 * @param {string} name
 * @param {UploadPolicy} [policy]
 * @returns {URL}
 */
function uploadUrl(el, target, name, policy) {
  const url = new URL(el.dataset.uploadUrl ?? '', location.href)
  const username = location.pathname.split('/')[1]
  url.pathname = `/${username}/upload${target ? `/${target.split('/').map(encodeURIComponent).join('/')}` : ''}`
  const params = new URLSearchParams({name})
  if (policy) params.set('conflict', policy)
  url.search = params.toString()
  return url
}
