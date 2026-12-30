/**
 * Offers to download a file that the browser cannot show.
 * @param {HTMLElement} el Media element that failed.
 * @returns {void}
 */
function onBlobMediaError(el) {
  /** @type {HTMLElement|null} */
  const wrapper = el.closest('.media-wrapper')
  /** @type {HTMLElement|null} */
  const download = $('main.blob-page .download-preview')
  if (!wrapper || !download) return
  wrapper.hidden = true
  download.hidden = false
}

/**
 * Handles media that failed before its error handler was added.
 * @param {HTMLMediaElement} el
 * @returns {void}
 */
function onBlobMediaLoad(el) {
  if (el.error) onBlobMediaError(el)
}

/**
 * Keyboard plugin handler: opens the next image, unless the keys are needed for scrolling the full size image.
 * @param {Element} _el
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function handleBlobNextImage(_el, evt) {
  /** @type {HTMLAnchorElement|null} */
  const link = $('a.blob-image-next')
  if (!link || evt.defaultPrevented || $('main.blob-page .media-wrapper input:checked')) return
  evt.preventDefault()
  link.click()
}

/**
 * Keyboard plugin handler for Escape: closes the full size image, or else the page.
 * @param {Element} _el
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function handleBlobPageEscape(_el, evt) {
  const target = /** @type {Element} */ (evt.target)
  if (target.matches('button, audio, video') && !target.closest('.media-wrapper label')) return
  /** @type {HTMLInputElement|null} */
  const zoom = $('main.blob-page input[type="checkbox"]')
  if (!zoom?.checked) return onParentDirectoryKey(_el, evt)
  evt.preventDefault()
  zoom.checked = false
}

/**
 * Keyboard plugin handler: opens the previous image, unless the keys are needed for scrolling the full size image.
 * @param {Element} _el
 * @param {KeyboardEvent} evt
 * @returns {void}
 */
function handleBlobPreviousImage(_el, evt) {
  /** @type {HTMLAnchorElement|null} */
  const link = $('a.blob-image-previous')
  if (!link || evt.defaultPrevented || $('main.blob-page .media-wrapper input:checked')) return
  evt.preventDefault()
  link.click()
}

/**
 * Makes the file list return to this image, instead of the one that was opened from there.
 * @param {HTMLElement} el
 * @returns {void}
 */
function rememberBlobPosition(el) {
  const path = el.dataset.relPath
  const directory = $('a.browser-action-parent')?.getAttribute('href')
  if (!path || !directory) return
  const key = `giraffepath:browserPosition:${directory}`
  const position = JSON.parse(sessionStorage.getItem(key) || 'null') || {index: -1}
  sessionStorage.setItem(key, JSON.stringify({...position, path}))
}

/**
 * @param {HTMLAudioElement} $audio Audio element beside the visualization canvas.
 * @returns {number} Interval ID to clear when playback pauses or ends.
 */
function visualizeBlobAudio($audio) {
  const fps = 24
  const context = new AudioContext()
  const src = context.createMediaElementSource($audio)
  const analyser = context.createAnalyser()

  src.connect(analyser)
  analyser.connect(context.destination)
  analyser.fftSize = 256

  const canvas = /** @type {HTMLCanvasElement} */ (
    /** @type {ParentNode} */ ($audio.parentNode).querySelector('canvas')
  )
  const ctx = canvas.getContext('2d')
  const bufferLength = analyser.frequencyBinCount
  const dataArray = new Uint8Array(bufferLength)

  return setInterval(() => {
    const dpr = window.devicePixelRatio || 1
    const width = canvas.clientWidth
    const height = canvas.clientHeight
    if (width && height && (canvas.width !== width * dpr || canvas.height !== height * dpr)) {
      canvas.width = width * dpr
      canvas.height = height * dpr
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0)
    }

    analyser.getByteFrequencyData(dataArray)
    ctx.clearRect(0, 0, width, height)

    const barWidth = (width / bufferLength) * 2.5
    let x = 0
    for (let i = 0; i < bufferLength; i++) {
      const barHeight = dataArray[i]
      const r = barHeight + (25 * (i / bufferLength))
      const g = 250 * (i / bufferLength)
      const b = 50

      ctx.fillStyle = 'rgb(' + r + ',' + g + ',' + b + ')'
      ctx.fillRect(x, height - barHeight, barWidth, barHeight)
      x += barWidth + 1
    }
  }, 1000 / fps)
}
