function clock(seconds: number) {
  return Math.floor(seconds / 60) + ':' + String(Math.floor(seconds % 60)).padStart(2, '0')
}

export function initFilm() {
  const player = document.querySelector<HTMLElement>('.player')!
  const video = document.querySelector<HTMLVideoElement>('#film')!
  const overlay = document.querySelector<HTMLButtonElement>('#play-film')!
  const chapters = document.querySelector<HTMLElement>('.chapters')!
  const buttons = Array.from(chapters.querySelectorAll<HTMLButtonElement>('[data-seek]'))
  const starts = buttons.map(button => Number(button.dataset.seek))
  const controls = document.querySelector<HTMLElement>('.film-controls')!
  const toggle = document.querySelector<HTMLButtonElement>('#play-toggle')!
  const seek = document.querySelector<HTMLInputElement>('#seek')!
  const elapsed = document.getElementById('elapsed')!
  const sound = document.querySelector<HTMLButtonElement>('#sound')!
  const expand = document.querySelector<HTMLButtonElement>('#expand')!
  const caption = document.getElementById('mobile-caption')!
  const descriptions = video.textTracks[0]
  if (descriptions) {
    descriptions.mode = 'hidden'
    descriptions.oncuechange = () => {
      const cue = descriptions.activeCues?.[0] as VTTCue | undefined
      caption.textContent = cue?.text || ''
    }
  }

  function play(time?: number) {
    if (time !== undefined) video.currentTime = time
    video.play().catch(syncPlayback)
  }

  function syncPlayback() {
    const playing = !video.paused && !video.ended
    player.classList.toggle('playing', playing)
    toggle.setAttribute('aria-label', playing ? 'Pause' : 'Play')
    overlay.hidden = playing || (video.currentTime > 0 && !video.ended)
  }

  function syncTime() {
    const time = video.currentTime
    const duration = video.duration || Number(seek.max)
    elapsed.textContent = clock(time) + ' / ' + clock(duration)
    seek.value = String(time)
    seek.setAttribute('aria-valuetext', clock(time) + ' of ' + clock(duration))
    seek.style.setProperty('--played', time / duration * 100 + '%')
    buttons.forEach((button, i) => {
      const start = starts[i]
      const end = starts[i + 1] ?? duration
      const progress = Math.max(0, Math.min((time - start) / (end - start), 1))
      button.style.setProperty('--played', String(progress))
      button.setAttribute('aria-current', String(time >= start && time < end))
    })
  }

  // Use the untransformed container so the scroll animation cannot move the target.
  function showPlayer() {
    const header = document.querySelector('header')!
    const top = getComputedStyle(header).position === 'fixed' ? header.offsetHeight : 0
    const bounds = player.parentElement!.getBoundingClientRect()
    const room = innerHeight - top
    let padding = (room - player.offsetHeight) / 2
    if (caption.offsetHeight) {
      // Include the introduction only when it fits above the mobile chapter controls.
      const intro = bounds.top - document.querySelector('#demo .section-head')!.getBoundingClientRect().top
      const free = room - (chapters.getBoundingClientRect().bottom - bounds.top)
      padding = free >= intro + 40 ? intro + 20 : Math.min(18, free / 2)
    }
    window.scrollTo({ top: scrollY + bounds.top - top - Math.max(0, padding) })
  }

  document.getElementById('watch-demo')!.addEventListener('click', event => {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return
    event.preventDefault()
    if (location.hash !== '#demo') history.pushState(null, '', '#demo')
    toggle.focus({ preventScroll: true })
    showPlayer()
    play()
  })
  overlay.onclick = () => {
    toggle.focus({ preventScroll: true })
    play()
  }
  toggle.onclick = video.onclick = () => video.paused ? play() : video.pause()
  seek.oninput = () => {
    video.currentTime = Number(seek.value)
    syncTime()
    syncPlayback()
  }
  sound.onclick = () => { video.muted = !video.muted }
  video.onvolumechange = () => {
    sound.classList.toggle('muted', video.muted)
    sound.setAttribute('aria-label', video.muted ? 'Unmute' : 'Mute')
  }
  const ios = video as HTMLVideoElement & { webkitEnterFullscreen?: () => void }
  expand.hidden = !document.fullscreenEnabled && !ios.webkitEnterFullscreen
  expand.onclick = async () => {
    if (!document.fullscreenEnabled) return ios.webkitEnterFullscreen?.()
    try {
      if (document.fullscreenElement) await document.exitFullscreen()
      else await player.requestFullscreen()
    } catch { /* Embedded browsers may deny fullscreen. Keep the inline player usable. */ }
  }
  document.addEventListener('fullscreenchange', () => {
    expand.setAttribute('aria-label', document.fullscreenElement ? 'Exit full screen' : 'Full screen')
  })
  buttons.forEach((button, i) => {
    button.onclick = () => {
      if (player.getBoundingClientRect().top < document.querySelector('header')!.offsetHeight) showPlayer()
      play(starts[i])
    }
  })
  for (const event of ['play','pause','ended','error']) video.addEventListener(event, syncPlayback)
  for (const event of ['timeupdate','seeked','loadedmetadata']) video.addEventListener(event, syncTime)
  // Pause only after the recording has entered view. A smooth jump from the hero takes several frames.
  let wasVisible = false
  new IntersectionObserver(([entry]) => {
    if (wasVisible && !entry.isIntersecting && !document.fullscreenElement) video.pause()
    wasVisible = entry.isIntersecting
  }).observe(video)
  syncTime()
  syncPlayback()
  video.controls = false
  controls.hidden = chapters.hidden = false
}