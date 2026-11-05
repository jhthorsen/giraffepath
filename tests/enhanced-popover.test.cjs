const assert = require('node:assert/strict')
const {spawn} = require('node:child_process')
const {existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync} = require('node:fs')
const {tmpdir} = require('node:os')
const {join} = require('node:path')
const {test} = require('node:test')
const {pathToFileURL} = require('node:url')

// These checks run in Chrome, exercising native popovers and batsignal's lifecycle.
async function browserChecks() {
  const results = []
  const first = document.getElementById('first')
  const second = document.getElementById('second')
  const popover = document.getElementById('actions')
  const outside = document.getElementById('outside')
  const open = () => popover.matches(':popover-open')
  const pause = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms))
  const select = (el, checked) => {
    el.checked = checked
    el.dispatchEvent(new Event('change', {bubbles: true}))
  }
  const verify = (condition, message) => { if (!condition) throw new Error(message) }
  async function check(name, callback) {
    try {
      await callback()
      results.push({name, passed: true})
    } catch (error) {
      results.push({name, passed: false, error: String(error)})
    }
  }

  await check('unchecked triggers cannot open the toolbar', async () => {
    first.focus()
    first.dispatchEvent(new PointerEvent('pointerenter'))
    await pause()
    verify(!open(), 'unchecked focus/hover opened the toolbar')
    verify(first.getAttribute('aria-expanded') === 'false', 'incorrect collapsed state')
  })
  await check('selection opens and deselection closes the toolbar', async () => {
    select(first, true)
    verify(open(), 'selection did not open the toolbar')
    verify(first.getAttribute('aria-expanded') === 'true', 'incorrect expanded state')
    verify(first.getAttribute('aria-controls') === popover.id, 'missing toolbar relationship')
    select(first, false)
    verify(!open(), 'deselection did not close the toolbar')
    await pause()
  })
  await check('shared targets switch anchors and respect cancellation', async () => {
    select(first, true)
    second.dispatchEvent(new PointerEvent('pointerenter'))
    verify(first.getAttribute('aria-expanded') === 'true', 'unchecked hover stole the anchor')
    select(second, true)
    verify(first.getAttribute('aria-expanded') === 'false', 'previous anchor still expanded')
    verify(second.getAttribute('aria-expanded') === 'true', 'new anchor not expanded')
    select(first, false)
    verify(open(), 'deselecting another trigger closed the toolbar')
    popover.hidePopover()
    await pause()
    verify(second.getAttribute('aria-expanded') === 'false', 'native close left stale ARIA state')
  })
  await check('checked triggers reopen on focus and hover', async () => {
    outside.focus()
    second.focus()
    verify(open(), 'checked focus did not reopen the toolbar')
    popover.hidePopover()
    await pause()
    second.dispatchEvent(new PointerEvent('pointerenter'))
    verify(open(), 'checked hover did not reopen the toolbar')
  })
  await check('position stays inside the viewport', async () => {
    second.style.position = 'fixed'
    second.style.right = '0'
    second.style.bottom = '0'
    window.dispatchEvent(new Event('resize'))
    const box = popover.getBoundingClientRect()
    verify(box.left >= 8 && box.right <= innerWidth - 8, 'horizontal overflow')
    verify(box.top >= 8 && box.bottom <= innerHeight - 8, 'vertical overflow')
  })
  await checkPointerLeave({check, open, pause, popover, second, verify})
  await check('focus inside prevents hiding; leaving closes after a delay', async () => {
    second.dispatchEvent(new PointerEvent('pointerenter'))
    document.getElementById('action').focus()
    second.dispatchEvent(new PointerEvent('pointerleave'))
    await pause(300)
    verify(open(), 'toolbar closed with focus inside')
    outside.focus()
    await pause(300)
    verify(!open(), 'toolbar stayed open after focus left')
  })
  await check('batsignal replacement closes popovers and cleans up listeners', async () => {
    second.dispatchEvent(new PointerEvent('pointerenter'))
    verify(open(), 'setup did not open the toolbar')
    second.dispatchEvent(new PointerEvent('pointerleave'))
    document.dispatchEvent(new CustomEvent('sse-patch-elements', {bubbles: true, detail: {
      data: '<div id="fixture" data-swap="replaceWith">Replaced</div>', url: location.href,
    }}))
    await pause(300)
    verify(!popover.isConnected && !open(), 'removed toolbar is still open')
    first.dispatchEvent(new Event('change'))
    window.dispatchEvent(new Event('resize'))
    verify(!open(), 'destroyed listener reopened the toolbar')
  })
  document.getElementById('results').textContent = JSON.stringify(results)
}

async function checkPointerLeave({check, open, pause, popover, second, verify}) {
  await check('pointerleave hides a checked, focused checkbox toolbar', async () => {
    second.focus()
    second.dispatchEvent(new PointerEvent('pointerleave'))
    verify(open(), 'toolbar closed without the transfer delay')
    await pause(300)
    verify(!open(), 'focused checkbox kept the toolbar open')
    verify(second.checked && document.activeElement === second, 'selection or focus changed')
    verify(second.getAttribute('aria-expanded') === 'false', 'closed toolbar left stale ARIA state')
  })
  await check('entering the toolbar cancels a pending pointerleave close', async () => {
    second.dispatchEvent(new PointerEvent('pointerenter'))
    second.dispatchEvent(new PointerEvent('pointerleave'))
    await pause(100)
    popover.dispatchEvent(new PointerEvent('pointerenter'))
    await pause(300)
    verify(open(), 'toolbar closed while moving onto it')
    popover.dispatchEvent(new PointerEvent('pointerleave'))
    await pause(300)
    verify(!open(), 'checkbox focus kept the toolbar open after leaving it')
  })
  await check('moving directly between checkbox and toolbar keeps it open', async () => {
    second.dispatchEvent(new PointerEvent('pointerenter'))
    second.dispatchEvent(new PointerEvent('pointerleave', {relatedTarget: popover}))
    await pause(300)
    verify(open(), 'direct transfer to toolbar closed it')
    popover.dispatchEvent(new PointerEvent('pointerleave', {relatedTarget: second}))
    await pause(300)
    verify(open(), 'direct transfer to checkbox closed the toolbar')
  })
}

function runBrowser(chrome, path, directory) {
  return new Promise((resolve, reject) => {
    const browser = spawn(chrome, ['--headless', '--disable-gpu', '--disable-background-networking',
      '--disable-component-update', '--disable-extensions', '--no-first-run', '--no-default-browser-check',
      `--user-data-dir=${join(directory, 'profile')}`, '--virtual-time-budget=5000', '--dump-dom',
      pathToFileURL(path).href], {stdio: ['ignore', 'pipe', 'pipe']})
    let stdout = '', stderr = ''
    const timer = setTimeout(() => finish(new Error(`Browser checks timed out: ${stderr}`)), 30000)
    function finish(error, output) {
      clearTimeout(timer)
      // Some Chrome builds leave background processes holding the output pipes open.
      browser.kill()
      browser.stdout.destroy()
      browser.stderr.destroy()
      browser.unref()
      if (error) reject(error)
      else resolve(output)
    }
    browser.once('error', (error) => finish(error))
    browser.stderr.on('data', (data) => { stderr += data })
    browser.stdout.on('data', (data) => {
      stdout += data
      const output = stdout.match(/<pre id="results">([^<]+)<\/pre>/)?.[1]
      if (output && output !== 'pending') finish(null, output)
    })
    browser.once('exit', (code) => {
      if (!stdout.includes('<pre id="results">')) finish(new Error(`Chrome exited (${code}): ${stderr}`))
    })
  })
}

test('enhanced popover browser behavior', async (t) => {
  const chrome = [process.env.CHROME_BIN, '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
    '/usr/bin/chromium', '/usr/bin/chromium-browser', '/usr/bin/google-chrome'].find((path) => path && existsSync(path))
  if (!chrome) return t.skip('Set CHROME_BIN to a Chrome/Chromium executable')
  const directory = mkdtempSync(join(process.env.TMPDIR || tmpdir(), 'giraffepath-popover-'))
  try {
    const plugin = readFileSync(join(__dirname, '../templates/layouts/batsignal-plugin-enhanced-popover.js'), 'utf8')
    const batsignal = readFileSync(join(__dirname, '../static/batsignal.js'), 'utf8')
    const trigger = (id) => `<input id="${id}" type="checkbox" popovertarget="actions"
      data-popover-events="focus hover" on:load on:popover:beforeopen="if (!el.checked) evt.preventDefault()">`
    const html = `<!doctype html><html><body>
      <button id="outside" type="button">Outside</button>
      <div id="fixture">${trigger('first')}${trigger('second')}
        <div id="actions" popover="auto" on:load style="position:fixed;inset:auto;margin:0;width:160px">
          <button id="action" type="button">Action</button>
        </div>
      </div><pre id="results">pending</pre>
      <script type="text/plain" data-batsignal-plugin="enhanced-popover">${plugin}</script>
      <script>${batsignal}</script><script>${checkPointerLeave.toString()}
      ;(${browserChecks.toString()})()</script>
      </body></html>`
    const path = join(directory, 'test.html')
    writeFileSync(path, html)
    const output = await runBrowser(chrome, path, directory)
    const results = JSON.parse(output.replaceAll('&quot;', '"').replaceAll('&amp;', '&'))
    assert.equal(results.length, 10)
    for (const result of results) assert.ok(result.passed, `${result.name}: ${result.error}`)
  } finally {
    rmSync(directory, {recursive: true, force: true, maxRetries: 5, retryDelay: 100})
  }
})
