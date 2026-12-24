import gsap from 'gsap'

const reduced = matchMedia('(prefers-reduced-motion: reduce)')

// The HTML contains the finished illustration so it also works without motion.
function animateWeekend() {
  const command = document.getElementById('utterance')!
  const draft = document.getElementById('draft')!
  const type = (target: HTMLElement, message: string) => {
    const index = { count: 0 }
    return gsap.to(index, {
      count: message.length, duration: .9, ease: 'none',
      onUpdate() {
        const text = message.slice(0, Math.ceil(index.count))
        if (target.textContent !== text) target.textContent = text
      },
    })
  }
  return gsap.timeline({ repeat: -1, defaults: { ease: 'power3.out' } })
    .set('.original', { opacity: 1 })
    .set('.translation', { opacity: 0 })
    .set('.pointer', { x: '220%', y: '50%' })
    .set('.conversation', { autoAlpha: 0, yPercent: 24, rotation: -12 })
    .call(() => { draft.textContent = '' })
    .add(type(command, 'Translate this page'), 0)
    .to('.pointer', { x: '-95%', y: '-385%', duration: 1.1 }, .64)
    .fromTo('.scan', { xPercent: -100, opacity: 1 }, { xPercent: 1020, duration: 1, ease: 'power2.inOut' }, 1.72)
    .to('.original', { opacity: 0, y: -7, duration: .24 }, 1.99)
    .fromTo('.translation', { opacity: 0, y: 8 }, { opacity: 1, y: 0, duration: .46 }, 2.18)
    .to('.pointer', { x: '185%', y: '-135%', duration: 1.15 }, 2.36)
    .to('.conversation', { autoAlpha: 1, yPercent: 0, rotation: -6, duration: .85, ease: 'back.out(1.35)' }, 3.14)
    .add(type(command, 'Draft a reply to Sam'), 4.12)
    .to('.pointer', { x: '-35%', y: '25%', duration: .87 }, 4.55)
    .add(type(draft, 'Lakeside Park at 6?'), 5.45)
    .to('.pointer', { x: 0, y: 0, duration: .6 }, 6.12)
    .to('.conversation', { autoAlpha: 0, yPercent: 12, rotation: -10, duration: .48 }, 9.24)
    .to('.pointer', { x: '220%', y: '50%', duration: .67 }, 9.24)
    .to('.translation', { opacity: 0, duration: .35 }, 9.33)
    .to('.original', { opacity: 1, y: 0, duration: .37 }, 9.54)
}

export function initMotion() {
  const root = document.documentElement
  const pause = document.querySelector<HTMLButtonElement>('#toggle-motion')!
  const hero = document.querySelector<HTMLElement>('#home')!
  const silk = document.querySelector<HTMLCanvasElement>('#silk')!
  const desktop = document.querySelector<HTMLElement>('.desktop')!
  const header = document.querySelector('header')!
  const progress = document.getElementById('progress')!
  const player = document.querySelector<HTMLElement>('.player')!
  const links = Array.from(document.querySelectorAll<HTMLAnchorElement>('header nav a'))
  const sections = links.map(a => document.querySelector(a.hash)!)
  const track = document.querySelector('.prompt-track')!
  const copy = track.firstElementChild!.cloneNode(true) as HTMLElement
  copy.setAttribute('aria-hidden', 'true')
  track.append(copy)
  for (const [index,height] of [6,10,17,23,12,25,15,19,12,8,14,6].entries()) {
    const bar = document.createElement('i')
    bar.style.height = height / 26 * 100 + '%'
    bar.style.animationDelay = (-index * .21) + 's'
    document.querySelector('.waves')!.append(bar)
  }

  let paused = reduced.matches
  let queued = false
  let context: gsap.Context | undefined
  let weekend: gsap.core.Timeline | undefined
  let reveal: IntersectionObserver | undefined
  let heroVisible = true

  function scrollState() {
    queued = false
    const ratio = scrollY / Math.max(1, root.scrollHeight - innerHeight)
    const box = player.parentElement!.getBoundingClientRect()
    const active = sections.findIndex(el => {
      const rect = el.getBoundingClientRect()
      return rect.top < innerHeight * .42 && rect.bottom >= innerHeight * .42
    })
    const visible = scrollY < hero.offsetHeight
    if (heroVisible !== visible) {
      heroVisible = visible
      weekend?.paused(!visible)
    }
    progress.style.transform = 'scaleX(' + Math.max(0,Math.min(1,ratio)) + ')'
    header.classList.toggle('scrolled',scrollY > 30)
    links.forEach((a,i) => {
      if (active === i) a.setAttribute('aria-current','location')
      else a.removeAttribute('aria-current')
    })
    if (paused) return
    if (visible) {
      const y = scrollY / innerHeight
      silk.style.transform = 'translateY(' + y*13 + '%) scale(1.07)'
      desktop.style.transform = 'translateY(' + y*7 + '%) rotateX(' + y*9 + 'deg)'
    }
    // Tip the recording into place as its top edge enters the viewport.
    const distance = Math.max(0,Math.min(1,(box.top / innerHeight - .34) / .68))
    player.style.transform = distance ? 'rotateX(' + distance*11 + 'deg) scale(' + (1-distance*.11) + ')' : ''
  }
  const requestScroll = () => {
    if (!queued) requestAnimationFrame(scrollState)
    queued = true
  }
  addEventListener('scroll',requestScroll,{ passive:true })
  addEventListener('resize',requestScroll)
  new ResizeObserver(requestScroll).observe(document.body)

  function configure(enter = false) {
    reveal?.disconnect()
    context?.revert()
    // A looping GSAP timeline can revert to its first keyframe on a later pass.
    // Restore the finished CSS illustration even if motion stops mid-translation.
    gsap.set('.original, .translation, .pointer, .scan, .conversation', {
      clearProps: 'transform,opacity,visibility',
    })
    weekend = undefined
    document.getElementById('utterance')!.textContent = 'Draft a reply to Sam'
    document.getElementById('draft')!.textContent = 'Lakeside Park at 6?'
    desktop.style.transform = silk.style.transform = player.style.transform = ''
    pause.setAttribute('aria-pressed', String(paused))
    pause.querySelector('span')!.textContent = paused ? 'Play motion' : 'Pause motion'
    root.classList.toggle('motion-paused', paused)
    root.classList.toggle('motion-enabled', !paused)
    dispatchEvent(new Event('airfall-motion'))
    if (!paused) {
      context = gsap.context(self => {
        if (enter) {
          gsap.from('.intro .release,h1 span,h1 em,.intro p,.intro .actions,.intro small', {
            y: 30, opacity: 0, duration: .86, stagger: .085, ease: 'power3.out', clearProps:'transform,opacity',
          })
          gsap.from('.guide-window', { x: 45, rotation: 12, opacity: 0, duration: 1, ease:'power3.out' })
          gsap.from('#command', { y: 42, opacity: 0, duration: .77, ease: 'power3.out' })
        }
        weekend = animateWeekend().paused(!heroVisible)
        // Register observer animations with the context for clean cancellation.
        self.add('show', (elements: Element[]) => {
          gsap.fromTo(elements, { y: 38, opacity: 0 }, {
            y: 0, opacity: 1, duration: .78, stagger: .09, ease: 'power3.out', clearProps:'opacity,transform',
          })
        })
        reveal = new IntersectionObserver(entries => {
          const items = entries.filter(entry => entry.isIntersecting).map(entry => entry.target)
          for (const item of items) reveal!.unobserve(item)
          if (items.length) self.show(items)
        }, { rootMargin: '0px 0px -4% 0px' })
        const targets = document.querySelectorAll('.section-head > *, .choices button, .stage, .sandbox-shell, .voice-card, .learn-card, .faq > div:first-child, .faq details, #download .wrap > *, footer .wrap')
        for (const node of targets) {
          if (node.getBoundingClientRect().top >= innerHeight) {
            gsap.set(node, { opacity: 0 })
            reveal.observe(node)
          }
        }
      })
    }
    scrollState()
  }

  pause.onclick = () => {
    paused = !paused
    configure()
  }
  reduced.addEventListener('change', () => {
    paused = reduced.matches
    configure()
  })
  configure(true)
}
