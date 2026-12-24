import assert from 'node:assert/strict'
import { chromium } from 'playwright-core'
import { preview } from 'vite'

// Exercise the files that Pages serves. Use a system browser with native H.264 support.
const server = await preview({ preview: { host: '127.0.0.1', port: 0 } })
let browser
try {
  browser = await chromium.launch({ channel: process.env.BROWSER_CHANNEL || 'chrome' })
  for (const reducedMotion of ['no-preference', 'reduce']) {
    const reduced = reducedMotion === 'reduce'
    const page = await browser.newPage({
      reducedMotion,
      viewport: reduced ? { width: 390, height: 844 } : { width: 1366, height: 768 },
    })
    const errors = []
    page.on('pageerror', error => errors.push(error.message))
    page.on('response', r => { if (r.status() >= 400) errors.push(r.url()) })
    await page.goto(server.resolvedUrls.local[0], { waitUntil: 'networkidle' })

    assert.equal(await page.locator('.github').getAttribute('href'), 'https://github.com/VanshdeepSi/Airfall')
    const motion = page.locator('#toggle-motion')
    assert.equal(await motion.getAttribute('aria-pressed'), String(reduced))
    if (!reduced) {
      for (const text of ['Log 96 orders', 'Total the week', 'Chart the week', 'Log 96 orders']) {
        await page.waitForFunction(expected => document.querySelector('#utterance').textContent === expected, text)
      }
      await motion.click()
    }
    assert.equal(await page.locator('.prompt-track').evaluate(node => getComputedStyle(node).transform), 'none')
    assert.equal(await page.locator('.plot').evaluate(node => getComputedStyle(node).opacity), '1')
    if (!reduced) await motion.click()

    const film = page.locator('video')
    if (reduced) {
      // Seeking must work even before the first play on a fresh page.
      await page.locator('[data-seek="15"]').click()
      await page.waitForFunction(() => document.querySelector('video').currentTime >= 15)
    } else {
      await page.locator('#watch-demo').click()
    }
    await page.waitForFunction(() => document.querySelector('video').readyState >= 3)
    assert.deepEqual(await film.evaluate(v => [v.duration, v.videoWidth, v.paused]), [24, 1600, false])
    await page.waitForFunction(() => document.querySelector('video').textTracks[0]?.cues?.length === 11)
    await page.locator('#sound').click()
    assert(await film.evaluate(v => v.muted))
    await page.locator('#play-toggle').click()
    assert(await film.evaluate(v => v.paused))
    await page.locator('#seek').focus()
    const before = await film.evaluate(v => v.currentTime)
    await page.keyboard.press('ArrowRight')
    assert((await film.evaluate(v => v.currentTime)) > before)
    for (const start of [8, 15, 0]) {
      await page.locator('[data-seek="' + start + '"]').click()
      await page.waitForFunction(t => {
        const v = document.querySelector('video')
        return !v.paused && v.currentTime > t + .1 && v.currentTime < t + 3
          && document.querySelector('[aria-current=true][data-seek]')?.dataset.seek === String(t)
      }, start)
    }
    await film.evaluate(v => { v.currentTime = 23.6 })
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
    for (const width of [320, 375, 390, 768, 1024, 1280, 1440]) {
      await page.setViewportSize({ width, height: 870 })
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), width)
    }
    assert.deepEqual(errors, [])
    console.log(reducedMotion, 'passed playback, motion, chapters, previews, modes and seven widths')
    await page.close()
  }
} finally {
  await browser?.close()
  await server.close()
}