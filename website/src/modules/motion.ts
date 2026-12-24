import gsap from 'gsap'

const reduced = matchMedia('(prefers-reduced-motion: reduce)')

// Keep all the numbers visible in the static and reduced-motion versions.
function animateOrders() {
  const label = document.getElementById('utterance')!
  const typing = (message: string) => {
    const index = { count: 0 }
    return gsap.to(index, {
      count: message.length, duration: .82, ease: 'none',
      onUpdate() { label.textContent = message.slice(0, Math.ceil(index.count)) },
    })
  }
  return gsap.timeline({ repeat: -1, repeatDelay: .4, defaults: { ease: 'power3.out' } })
    .set('.sum, .friday, .plot', { opacity: 0 })
    .set('.columns span', { '--bar': 0 })
    .set('.cell', { '--selected': 1 })
    .set('.pointer', { x: '-310%', y: '180%' })
    .add(typing('Log 96 orders'), 0)
    .to('.pointer', { x: '15%', y: '0%', duration: .9 }, .38)
    .to('.friday', { opacity: 1, duration: .2 }, 1.24)
    .from('.friday', { scale: 1.45, duration: .45 }, 1.24)
    .to('.cell', { '--selected': 0, duration: .4 }, 1.6)
    .add(typing('Total the week'), 2.45)
    .to('.pointer', { y: '98%', duration: .75 }, 2.78)
    .to('.sum', { opacity: 1, duration: .24 }, 3.54)
    .from('.sum', { scale: 1.6, duration: .55 }, 3.54)
    .add(typing('Chart the week'), 4.76)
    .to('.pointer', { x: '-480%', y: '10%', duration: 1.12 }, 5.12)
    .fromTo('.plot', { opacity: 0, scale: .83, y: 40, rotation: -14 },
      { opacity: 1, scale: 1, y: 0, rotation: -7, duration: .75 }, 5.86)
    .to('.columns span', { '--bar': 1, stagger: .085, duration: .75, ease: 'back.out(1.5)' }, 6.02)
    .to('.pointer', { x: '-350%', y: '80%', duration: .75 }, 6.6)
    .to('.plot, .sum, .friday', { opacity: 0, duration: .45 }, 9.35)
    .to('.pointer', { x: '-310%', y: '180%', duration: .7 }, 9.35)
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
  let orders: gsap.core.Timeline | undefined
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
      orders?.paused(!visible)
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
    // A repeated fromTo can leave its start style in place after a mid-cycle pause.
    gsap.set('.plot, .sum, .friday, .pointer', { clearProps: 'opacity,transform' })
    gsap.set('.columns span', { clearProps: '--bar' })
    orders = undefined
    document.getElementById('utterance')!.textContent = 'Chart the week'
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
          gsap.from('.sheet', { x: 45, rotation: 12, opacity: 0, duration: 1, ease:'power3.out' })
          gsap.from('#command', { y: 42, opacity: 0, duration: .77, ease: 'power3.out' })
        }
        orders = animateOrders().paused(!heroVisible)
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
