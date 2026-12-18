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

  const scroller = document.getElementById('crown-scroller');
  const rail = document.getElementById('crown-rail');
  const ticksWrap = document.getElementById('crown-ticks');
  const activeDot = document.getElementById('crown-active-dot');
  const tooltip = document.getElementById('crown-tooltip');
  const hotspots = [...document.querySelectorAll<HTMLButtonElement>('.crown-hotspots button')];

  const tickCount = 25;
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

  function checkContrastBehindCrown(): void {
    if (!scroller) return;
    const midY = window.innerHeight * 0.5;
    const darkBands = ['#voice-studio', '#site-footer'];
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

  function renderCrown(): void {
    const maxY = Math.max(1, document.documentElement.scrollHeight - window.innerHeight);
    const scrollRatio = Math.max(0, Math.min(1, window.scrollY / maxY));

    if (activeDot && rail) {
      const pad = 12;
      const usable = rail.clientHeight - pad * 2;
      activeDot.style.top = `${(pad + scrollRatio * usable).toFixed(1)}px`;
    }

    if (rail) {
      rail.setAttribute('aria-valuenow', String(Math.round(scrollRatio * 100)));
    }

    const focusRatio = hoverRatio !== null ? hoverRatio : scrollRatio;
    const velBoost = Math.min(6, Math.abs(velocity) * 0.16);

    for (let i = 0; i < ticks.length; i++) {
      const tr = i / (tickCount - 1);
      const distFocus = tr - focusRatio;
      const distScroll = tr - scrollRatio;
      const gHover = hoverRatio !== null ? Math.exp(-(distFocus * distFocus) / 0.014) : 0;
      const gScroll = Math.exp(-(distScroll * distScroll) / 0.018);
      const ripple = Math.sin(tr * 16 + scrollRatio * 20) * velBoost * 0.35;
      const w = 9 + Math.max(gHover * 18, gScroll * 13) + Math.max(0, ripple);
      ticks[i].style.width = `${w.toFixed(1)}px`;
      ticks[i].classList.toggle('near', Math.abs(distScroll) < 0.07 || (hoverRatio !== null && Math.abs(distFocus) < 0.08));
    }

    if (tooltip) {
      const idx = Math.min(
        hotspots.length - 1,
        Math.max(0, Math.round((hoverRatio !== null ? hoverRatio : scrollRatio) * (hotspots.length - 1))),
      );
      const lbl = hotspots[idx]?.dataset.label;
      if (lbl) tooltip.textContent = lbl;
    }

    checkContrastBehindCrown();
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

  // Click section anchors / hotspots cleanly
  document.querySelectorAll<HTMLElement>('a[href^="#"], .crown-hotspots button').forEach((el) => {
    el.addEventListener('click', (ev) => {
      const sel = el.getAttribute('href') || (el.dataset.jump ? `#${el.dataset.jump}` : '');
      if (!sel || sel === '#') return;
      const target = document.querySelector<HTMLElement>(sel);
      if (!target) return;
      ev.preventDefault();
      if (lenis) {
        lenis.scrollTo(target, { offset: -72, duration: 0.95 });
      } else {
        target.scrollIntoView({ behavior: reduced ? 'auto' : 'smooth' });
      }
    });
  });

  // Hover magnification + drag-to-scrub
  if (rail && scroller) {
    const ratioFromY = (clientY: number) => {
      const r = rail.getBoundingClientRect();
      return Math.max(0, Math.min(1, (clientY - r.top - 10) / Math.max(1, r.height - 20)));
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
      if (dragging) {
        scrubTo(ev.clientY);
      } else {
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
