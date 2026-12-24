import '@fontsource-variable/instrument-sans'
import '@fontsource/instrument-serif/latin-italic.css'
import './styles/studio.css'
import './styles/airfall.css'
import { initModeSandbox } from './modules/modeSandbox'
import { initVoiceAndClosing } from './modules/voiceAndClosing'
import { initFeatures } from './modules/features'
import { renderSilk } from './modules/silk'
import gsap from 'gsap'

initModeSandbox()
initVoiceAndClosing()
initFeatures()
const silk = document.querySelector<HTMLCanvasElement>('#silk')!
renderSilk(silk)
const waves = document.querySelector('.waves')!
for (const [index, height] of [6,10,17,23,12,25,15,19,12,8,14,6].entries()) {
  const bar = document.createElement('i')
  bar.style.height = height + 'px'
  bar.style.animationDelay = (-index * .21) + 's'
  waves.append(bar)
}
const header = document.querySelector('header')!
const progress = document.getElementById('progress')!
const nav = document.querySelectorAll<HTMLAnchorElement>('header nav a')
const reduced = matchMedia('(prefers-reduced-motion: reduce)')
let queued = false
function scrollState() {
  queued = false
  const ratio = scrollY / Math.max(1, document.documentElement.scrollHeight - innerHeight)
  progress.style.transform = 'scaleX(' + Math.min(1,ratio) + ')'
  header.classList.toggle('scrolled', scrollY > 30)
  if (!reduced.matches && scrollY < innerHeight) silk.style.transform = 'translateY(' + scrollY * .15 + 'px) scale(1.05)'
  nav.forEach(a => {
    const box = document.querySelector(a.hash)!.getBoundingClientRect()
    if (box.top < innerHeight*.4 && box.bottom >= innerHeight*.4) a.setAttribute('aria-current','location')
    else a.removeAttribute('aria-current')
  })
}
addEventListener('scroll', () => {
  if (!queued) requestAnimationFrame(scrollState)
  queued = true
}, {passive:true})
scrollState()
const command = document.querySelector<HTMLButtonElement>('#command')!
gsap.matchMedia().add('(prefers-reduced-motion: no-preference)', () => {
  document.documentElement.style.scrollBehavior = 'smooth'
  const observer = new IntersectionObserver(entries => {
    for (const entry of entries) if (entry.isIntersecting) {
      gsap.fromTo(entry.target,{y:32,opacity:0},{y:0,opacity:1,duration:.72,ease:'power3.out',clearProps:'transform,opacity'})
      observer.unobserve(entry.target)
    }
  }, {threshold:.06})
  document.querySelectorAll('.reveal,.voice-card,.learn-card,.sandbox-shell').forEach(el=>observer.observe(el))
  gsap.from('.intro > *',{y:16,opacity:0,duration:.72,stagger:.075,ease:'power3.out',clearProps:'transform,opacity'})
  const demo = gsap.timeline({delay:.25})
    .from('.note',{y:25,opacity:0,duration:.45})
    .from('.circled path',{strokeDasharray:1,strokeDashoffset:1,duration:.75},'-.1')
    .from('#command',{y:15,opacity:0,duration:.45},.32)
    .from('.trajectory',{opacity:0,duration:.45},.84)
    .from('.event',{y:25,opacity:0,duration:.5},1.1)
    .from('.meeting',{opacity:0,x:8,duration:.35})
  command.onclick = () => demo.restart()
  return () => {
    observer.disconnect()
    document.documentElement.style.scrollBehavior = ''
    command.onclick = null
  }
})
command.addEventListener('click', () => {
  if (reduced.matches) document.getElementById('features')!.scrollIntoView()
})
