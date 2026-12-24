import assert from 'node:assert/strict'
import { chromium } from 'playwright-core'
import { preview } from 'vite'

// Exercise the files that Pages serves. Use a system browser with native H.264 support.
const server = await preview({ preview: { host: '127.0.0.1', port: 0 } })
let browser
try {
  browser = await chromium.launch({ channel: process.env.BROWSER_CHANNEL || 'chrome' })
  for (const reducedMotion of ['no-preference', 'reduce']) {
    console.log(browser.browserType().name(), process.env.BROWSER_CHANNEL || 'chrome', reducedMotion)
    const reduced = reducedMotion === 'reduce'
    const page = await browser.newPage({
      reducedMotion,
      viewport: reduced ? { width: 390, height: 844 } : { width: 1366, height: 768 },
    })
    // Stub clipboard writes to exercise the button without overwriting local data.
    await page.addInitScript(() => {
      Object.defineProperty(navigator, 'clipboard', {
        value: { writeText: async text => { window.lastCopy = text } },
      })
    })
    const errors = []
    page.on('pageerror', error => errors.push(error.message))
    page.on('response', r => { if (r.status() >= 400) errors.push(r.url()) })
    await page.goto(server.resolvedUrls.local[0], { waitUntil: 'networkidle' })

    assert.equal(await page.locator('.github').getAttribute('href'), 'https://github.com/VanshdeepSi/Airfall')
    const motion = page.locator('#toggle-motion')
    assert.equal(await motion.getAttribute('aria-pressed'), String(reduced))
    if (!reduced) {
      for (const text of ['Translate this page', 'Draft a reply to Sam', 'Translate this page']) {
        await page.waitForFunction(expected => document.querySelector('#utterance').textContent === expected, text)
        if (text.startsWith('Draft')) {
          await page.waitForFunction(() => document.querySelector('#draft').textContent === 'Lakeside Park at 6?')
          assert.equal(await page.locator('.translation').evaluate(node => getComputedStyle(node).opacity), '1')
        }
      }
      await motion.click()
    }
    assert.equal(await page.locator('.prompt-track').evaluate(node => getComputedStyle(node).transform), 'none')
    for (const part of ['.conversation', '.translation']) {
      assert.equal(await page.locator(part).evaluate(node => getComputedStyle(node).opacity), '1')
    }
    assert.equal(await page.locator('#draft').textContent(), 'Lakeside Park at 6?')
    if (!reduced) await motion.click()

    const film = page.locator('video')
    if (reduced) {
      // Seeking must work even before the first play on a fresh page.
      await page.locator('[data-seek="24"]').click()
      await page.waitForFunction(() => document.querySelector('video').currentTime >= 24)
    } else {
      await page.locator('#watch-demo').click()
    }
    await page.waitForFunction(() => document.querySelector('video').readyState >= 3)
    assert.deepEqual(await film.evaluate(v => [v.duration, v.videoWidth, v.paused]), [30, 1600, false])
    await page.waitForFunction(() => document.querySelector('video').textTracks[0]?.cues?.length === 10)
    // Let the smooth jump finish before clicking consecutive playback controls.
    await page.waitForFunction(() => {
      const box = document.querySelector('.player').getBoundingClientRect()
      return box.top >= document.querySelector('header').offsetHeight && box.bottom <= innerHeight
        && document.querySelector('video').currentTime > 0.9
    })
    await page.locator('#sound').click()
    assert(await film.evaluate(v => v.muted))
    await page.locator('#play-toggle').click()
    assert(await film.evaluate(v => v.paused))
    await page.locator('#seek').focus()
    const before = await film.evaluate(v => v.currentTime)
    await page.keyboard.press('ArrowRight')
    assert((await film.evaluate(v => v.currentTime)) > before)
    for (const start of [6, 12, 18, 24, 0]) {
      await page.locator('[data-seek="' + start + '"]').click()
      await page.waitForFunction(t => {
        const v = document.querySelector('video')
        return !v.paused && v.currentTime > t + .1 && v.currentTime < t + 3
          && document.getElementById('mobile-caption').textContent === v.textTracks[0].activeCues[0]?.text
          && document.querySelector('[aria-current=true][data-seek]')?.dataset.seek === String(t)
      }, start)
    }
    await film.evaluate(v => { v.currentTime = 29.6 })
    await page.locator('#play-film').click()
    await page.waitForFunction(() => document.querySelector('video').currentTime < 3)
    await page.evaluate(() => document.querySelector('#features').scrollIntoView({ behavior: 'instant' }))
    await page.waitForFunction(() => document.querySelector('video').paused && getComputedStyle(document.querySelector('.stage')).opacity === '1')

    for (const [index, steps] of [3, 1, 2, 3, 2].entries()) {
      await page.locator('[data-demo]').nth(index).click()
      for (let i = 0; i < steps; i++) await page.locator('#run-demo').click()
      assert.equal(await page.locator('#run-demo').textContent(), 'Replay preview')
    }
    for (const mode of ['guide', 'watch', 'dry', 'drive']) {
      await page.locator('[data-sb-mode="' + mode + '"]').click()
      assert.equal(await page.locator('.sb-mode.active').getAttribute('data-sb-mode'), mode)
    }
    for (const [index, example] of ['Night light', 'Quiz me', 'train', 'checklist'].entries()) {
      const topic = page.locator('.topics button').nth(index)
      await topic.click()
      assert.equal(await topic.getAttribute('aria-pressed'), 'true')
      const request = await page.locator('#request-text').textContent()
      assert.ok(request.includes(example))
      await page.locator('#copy-request').click()
      assert.equal(await page.evaluate(() => window.lastCopy), request)
    }
    await page.setViewportSize({ width: 320, height: 586 })
    await page.locator('#watch-demo').click()
    await page.waitForFunction(() => {
      const player = document.querySelector('.player').getBoundingClientRect()
      return player.top >= document.querySelector('header').offsetHeight
        && document.querySelector('.chapters').getBoundingClientRect().bottom <= innerHeight
        && !document.querySelector('video').paused
    }, null, { timeout: 5000 })
    for (const width of [320, 375, 390, 768, 1024, 1280, 1440]) {
      await page.setViewportSize({ width, height: 870 })
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), width)
    }
    assert.deepEqual(errors, [])
    console.log(reducedMotion, 'passed playback, motion, chapters, previews, modes, starter requests and seven widths')
    await page.close()
  }
} finally {
  await browser?.close()
  await server.close()
}