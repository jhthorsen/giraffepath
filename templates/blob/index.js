/**
 * Shows the original of an image that could not be scaled, or else offers to download the file.
 * @param {HTMLElement} el Media element that failed.
 * @returns {void}
 */
function onBlobMediaError(el) {
  const picture = el.closest('picture')
  if (picture?.dataset.originalSrc) {
    const {originalSrc} = picture.dataset
    delete picture.dataset.originalSrc
    return setBlobImage(picture, originalSrc)
  }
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
 * @param {HTMLImageElement|HTMLMediaElement} el
 * @returns {void}
 */
function onBlobMediaLoad(el) {
  if (el instanceof HTMLMediaElement) {
    if (el.error) onBlobMediaError(el)
  } else if (el.complete && !el.naturalWidth) {
    // An SVG image can also have no size, so load it again to find out if it fails.
    el.src = el.src
  }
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
 * Replaces a scaled image with a larger one, once that has loaded.
 * @param {HTMLInputElement} el Checked when the image is shown in full size.
 * @returns {void}
 */
function loadBlobFullSize(el) {
  /** @type {HTMLElement|null} */
  const picture = $(el.parentElement, 'picture')
  const url = picture?.dataset.fullSrc
  if (!el.checked || !url) return
  delete picture.dataset.fullSrc
  // The original, shown when scaling failed, is already the largest.
  if (!$(picture, 'source')) return
  const image = new Image()
  image.onload = () => $(picture, 'source') && setBlobImage(picture, url)
  image.src = url
}

/**
 * Loads the next image in advance, once this one is shown, in the size that its page will use.
 * @param {import('../../static/batsignal.types.js').BatsignalContext} ctx
 * @returns {void}
 */
function preloadBlobNextImage(ctx) {
  /** @type {HTMLTemplateElement|null} */
  const template = $('#next_image')
  /** @type {HTMLImageElement|null} */
  const current = $('main.blob-page .media-wrapper img')
  if (!template || !current) return

  const preload = () => {
    /** @type {HTMLSourceElement[]} */
    const sources = $(template.content, 'source', (i) => i)
    const source = sources.find((i) => matchMedia(i.media).matches)
    new Image().src = source?.srcset || $(template.content, 'img').getAttribute('src')
  }
  if (current.complete) return preload()
  ctx.listen(current, 'load', preload, {once: true})
  ctx.listen(current, 'error', preload, {once: true})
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
 * Shows this file, whatever the size of the screen.
 * @param {HTMLElement} picture
 * @param {string} url
 * @returns {void}
 */
function setBlobImage(picture, url) {
  $(picture, 'source', (i) => i.remove())
  $(picture, 'img').src = url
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
