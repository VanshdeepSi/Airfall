import gsap from 'gsap';
import { ScrollTrigger } from 'gsap/ScrollTrigger';
import Lenis from 'lenis';

export interface CrownScrollHandle {
  getVelocity: () => number;
}

export function initWaveformCrown(): CrownScrollHandle {
  const reduced = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ?? false;
  let velocity = 0;

  const lenis = reduced
    ? null
    : new Lenis({
        lerp: 0.085,
        smoothWheel: true,
        touchMultiplier: 1.2,
      });

  const stickyNav = document.getElementById('sticky-nav');
  const scroller = document.getElementById('crown-scroller');
  const rail = document.getElementById('crown-rail');
  const ticksWrap = document.getElementById('crown-ticks');
  const activeDot = document.getElementById('crown-active-dot');
  const tooltip = document.getElementById('crown-tooltip');
  const hotspots = [...document.querySelectorAll<HTMLButtonElement>('.crown-hotspots button')];

  const tickCount = 20;
  const ticks: HTMLSpanElement[] = [];
  if (ticksWrap) {
    for (let i = 0; i < tickCount; i++) {
      const span = document.createElement('span');
      span.className = 'crown-tick';
      ticksWrap.appendChild(span);
      ticks.push(span);
    }
  }

  let hoverRatio: number | null = null;
  let dragging = false;

  function checkContrastState(): void {
    const midY = window.innerHeight * 0.5;
    const darkBands = ['#voice-studio', '#site-footer'];

    if (scroller) {
      let overDark = false;
      for (const sel of darkBands) {
        const el = document.querySelector<HTMLElement>(sel);
        if (!el) continue;
        const r = el.getBoundingClientRect();
        if (r.top <= midY && r.bottom >= midY) {
          overDark = true;
          break;
        }
      }
      scroller.classList.toggle('over-dark', overDark);
    }

    if (stickyNav) {
      let navOverDark = false;
      for (const sel of ['#voice-studio', '#site-footer']) {
        const el = document.querySelector<HTMLElement>(sel);
        if (!el) continue;
        const r = el.getBoundingClientRect();
        if (r.top <= 28 && r.bottom >= 28) {
          navOverDark = true;
          break;
        }
      }
      stickyNav.classList.toggle('over-dark', navOverDark);
    }
  }

  function renderCrown(): void {
    const maxY = Math.max(1, document.documentElement.scrollHeight - window.innerHeight);
    const scrollRatio = Math.max(0, Math.min(1, window.scrollY / maxY));

    if (activeDot && rail) {
      activeDot.style.top = `${(scrollRatio * rail.clientHeight).toFixed(1)}px`;
    }

    if (rail) {
      rail.setAttribute('aria-valuenow', String(Math.round(scrollRatio * 100)));
    }

    const focusRatio = hoverRatio !== null ? hoverRatio : scrollRatio;
    const velBoost = Math.min(7, Math.abs(velocity) * 0.18);

    for (let i = 0; i < ticks.length; i++) {
      const tr = i / (tickCount - 1);
      const distFocus = tr - focusRatio;
      const distScroll = tr - scrollRatio;
      const gHover = hoverRatio !== null ? Math.exp(-(distFocus * distFocus) / 0.016) : 0;
      const gScroll = Math.exp(-(distScroll * distScroll) / 0.02);
      const ripple = Math.sin(tr * 14 + scrollRatio * 18) * velBoost * 0.4;
      const w = 10 + Math.max(gHover * 24, gScroll * 16) + Math.max(0, ripple);
      ticks[i].style.width = `${w.toFixed(1)}px`;
      ticks[i].classList.toggle('near', Math.abs(distScroll) < 0.075 || (hoverRatio !== null && Math.abs(distFocus) < 0.09));
    }

    if (tooltip) {
      const idx = Math.min(
        hotspots.length - 1,
        Math.max(0, Math.round((hoverRatio !== null ? hoverRatio : scrollRatio) * (hotspots.length - 1))),
      );
      const lbl = hotspots[idx]?.dataset.label;
      if (lbl) tooltip.textContent = lbl;
    }

    checkContrastState();
  }

  if (lenis) {
    lenis.on('scroll', (e: { velocity: number }) => {
      velocity = e.velocity || 0;
      ScrollTrigger.update();
      renderCrown();
    });
    gsap.ticker.add((time) => {
      lenis.raf(time * 1000);
    });
    gsap.ticker.lagSmoothing(0);
  } else {
    window.addEventListener('scroll', renderCrown, { passive: true });
  }

  document.querySelectorAll<HTMLElement>('a[href^="#"], .crown-hotspots button').forEach((el) => {
    el.addEventListener('click', (ev) => {
      const sel = el.getAttribute('href') || (el.dataset.jump ? `#${el.dataset.jump}` : '');
      if (!sel || sel === '#') return;
      const target = document.querySelector<HTMLElement>(sel);
      if (!target) return;
      ev.preventDefault();
      if (lenis) {
        lenis.scrollTo(target, { offset: -64, duration: 0.95 });
      } else {
        target.scrollIntoView({ behavior: reduced ? 'auto' : 'smooth' });
      }
    });
  });

  if (rail && scroller) {
    const ratioFromY = (clientY: number) => {
      const r = rail.getBoundingClientRect();
      return Math.max(0, Math.min(1, (clientY - r.top) / Math.max(1, r.height)));
    };

    const scrubTo = (clientY: number) => {
      const f = ratioFromY(clientY);
      const maxY = Math.max(1, document.documentElement.scrollHeight - window.innerHeight);
      const y = f * maxY;
      if (lenis) lenis.scrollTo(y, { immediate: true });
      else window.scrollTo(0, y);
      hoverRatio = f;
      renderCrown();
    };

    rail.addEventListener('pointerenter', () => scroller.classList.add('hovering'));
    rail.addEventListener('pointerleave', () => {
      if (!dragging) {
        hoverRatio = null;
        scroller.classList.remove('hovering');
        renderCrown();
      }
    });
    rail.addEventListener('pointerdown', (ev) => {
      dragging = true;
      scroller.classList.add('dragging');
      rail.setPointerCapture(ev.pointerId);
      scrubTo(ev.clientY);
    });
    rail.addEventListener('pointermove', (ev) => {
      if (dragging) scrubTo(ev.clientY);
      else {
        hoverRatio = ratioFromY(ev.clientY);
        renderCrown();
      }
    });
    const endDrag = () => {
      dragging = false;
      scroller.classList.remove('dragging');
    };
    rail.addEventListener('pointerup', endDrag);
    rail.addEventListener('pointercancel', endDrag);
  }

  window.addEventListener('resize', renderCrown, { passive: true });
  renderCrown();
  return { getVelocity: () => velocity };
}
