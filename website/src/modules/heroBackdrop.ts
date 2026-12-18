import gsap from 'gsap';

const PHRASES = [
  'Arrange my browser and notes side by side',
  "Find last week's project PDF and export it",
  'Show me where the export button is without clicking',
  'Browser kholo aur naya note banao',
];

export function initHeroBackdrop(): void {
  const hero = document.getElementById('hero');
  if (!hero) return;

  const reduced = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ?? false;
  const slats = hero.querySelector<HTMLElement>('.window-light-slats');
  const capsuleWrap = document.getElementById('hero-capsule-stage');
  const capsule = document.getElementById('hero-3d-capsule');
  const waveCanvas = document.getElementById('hero-capsule-wave') as HTMLCanvasElement | null;
  const phraseEl = document.getElementById('hero-capsule-phrase');
  const guideH = document.getElementById('sg-line-h');
  const guideV = document.getElementById('sg-line-v');
  const snapBox = document.getElementById('sg-snap-box');
  const sgCoord = document.getElementById('sg-coord');
  const sgDist = document.getElementById('sg-dist');
  const autoCursor = document.getElementById('hero-auto-cursor');
  const autoTrail = document.getElementById('hero-auto-trail-path');
  const autoTrailSvg = document.getElementById('hero-auto-trail');
  const capRipple = document.getElementById('hero-capsule-ripple');
  const headline = hero.querySelector<HTMLElement>('.hero-h1');
  const dlCta = document.getElementById('hero-dl-cta');

  const snapTargets = [headline, dlCta, capsule].filter((el): el is HTMLElement => Boolean(el));

  // ---- 1. Masked Headline Word Reveal on Load ----
  if (!reduced) {
    const words = hero.querySelectorAll<HTMLElement>('.h1-line-inner');
    if (words.length > 0) {
      gsap.fromTo(
        words,
        { yPercent: 108, opacity: 0 },
        { yPercent: 0, opacity: 1, duration: 0.85, ease: 'power4.out', stagger: 0.1, delay: 0.08, clearProps: 'transform' },
      );
    }
    if (capsule) {
      gsap.fromTo(
        capsule,
        { opacity: 0, scale: 0.97 },
        { opacity: 1, scale: 1, duration: 0.85, ease: 'power3.out', delay: 0.16, clearProps: 'opacity,scale' },
      );
    }
  }

  // ---- 2. Subtle Grounded Scroll Parallax (NEVER fade hero out!) ----
  if (!reduced && capsuleWrap) {
    const mm = gsap.matchMedia();
    mm.add('(min-width: 900px)', () => {
      const tween = gsap.to(capsuleWrap, {
        y: 52,
        scale: 0.97,
        ease: 'none',
        immediateRender: false,
        scrollTrigger: {
          trigger: '#hero',
          start: 'top top',
          end: 'bottom top',
          scrub: 0.45,
        },
      });
      return () => tween.kill();
    });
  }

  // ---- 3. 60fps Organic Voice Wave Inside the Floating 3D Capsule ----
  let heroVisible = true;
  let waveEnergy = 0.7;
  let targetWaveEnergy = 0.7;

  if (waveCanvas) {
    const ctx = waveCanvas.getContext('2d');
    if (ctx) {
      let phase = 0;
      const resizeWave = () => {
        const dpr = Math.min(window.devicePixelRatio || 1, 2);
        const w = waveCanvas.clientWidth || 72;
        const h = waveCanvas.clientHeight || 28;
        waveCanvas.width = Math.round(w * dpr);
        waveCanvas.height = Math.round(h * dpr);
        ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      };
      resizeWave();
      window.addEventListener('resize', resizeWave, { passive: true });

      const drawWave = () => {
        const w = waveCanvas.clientWidth || 72;
        const h = waveCanvas.clientHeight || 28;
        const mid = h / 2;
        waveEnergy += (targetWaveEnergy - waveEnergy) * 0.08;
        if (!reduced) phase += 0.068;

        ctx.clearRect(0, 0, w, h);
        const strands = [
          { alpha: 0.92, amp: 8.2, freq: 0.14, off: 0, width: 1.45, color: '247, 246, 242' },
          { alpha: 0.55, amp: 5.8, freq: 0.18, off: 1.4, width: 1.1, color: '34, 197, 94' },
          { alpha: 0.34, amp: 4.1, freq: 0.11, off: 2.7, width: 0.95, color: '247, 246, 242' },
        ];
        for (const s of strands) {
          ctx.beginPath();
          ctx.lineWidth = s.width;
          ctx.strokeStyle = `rgba(${s.color}, ${s.alpha})`;
          for (let x = 0; x <= w; x += 2) {
            const env = Math.sin((x / w) * Math.PI);
            const y = mid + Math.sin(x * s.freq + phase + s.off) * s.amp * waveEnergy * env;
            if (x === 0) ctx.moveTo(x, y);
            else ctx.lineTo(x, y);
          }
          ctx.stroke();
        }
        if (!reduced && heroVisible) {
          requestAnimationFrame(drawWave);
        }
      };
      drawWave();

      if ('IntersectionObserver' in window) {
        const io = new IntersectionObserver(
          (entries) => {
            const nowVisible = entries.some((e) => e.isIntersecting);
            if (nowVisible && !heroVisible && !reduced) {
              heroVisible = true;
              requestAnimationFrame(drawWave);
            } else {
              heroVisible = nowVisible;
            }
          },
          { threshold: 0.02 },
        );
        io.observe(hero);
      }
    }
  }

  // ---- 4. Calm Cycling Spoken Phrases Inside the 3D Capsule ----
  let phraseIdx = 0;
  let charTimer: number | null = null;
  let phraseTimer: number | null = null;

  const showPhrase = (idx: number, instant = false) => {
    if (!phraseEl) return;
    phraseIdx = idx % PHRASES.length;
    const text = PHRASES[phraseIdx];
    if (charTimer !== null) {
      window.clearInterval(charTimer);
      charTimer = null;
    }
    if (instant || reduced) {
      phraseEl.textContent = text;
      targetWaveEnergy = 0.68;
      return;
    }
    phraseEl.textContent = '';
    targetWaveEnergy = 1.15;
    let c = 0;
    charTimer = window.setInterval(() => {
      c += 1;
      if (phraseEl) phraseEl.textContent = text.slice(0, c);
      if (c >= text.length) {
        if (charTimer !== null) {
          window.clearInterval(charTimer);
          charTimer = null;
        }
        window.setTimeout(() => {
          targetWaveEnergy = 0.62;
        }, 420);
      }
    }, 28);
  };

  const resetPhraseCycle = () => {
    if (phraseTimer !== null) window.clearInterval(phraseTimer);
    if (reduced) return;
    phraseTimer = window.setInterval(() => {
      showPhrase(phraseIdx + 1);
    }, 4200);
  };

  showPhrase(0, true);
  resetPhraseCycle();

  // ---- 5. Smooth Cursor-Reactive 3D Tilt + Window-Light Parallax + Smart-Guides ----
  let targetRx = 0;
  let targetRy = 0;
  let curRx = 0;
  let curRy = 0;
  let tiltRaf: number | null = null;

  const updateTilt = () => {
    curRx += (targetRx - curRx) * 0.1;
    curRy += (targetRy - curRy) * 0.1;
    if (capsule) {
      capsule.style.transform = `perspective(1200px) rotateX(${curRx.toFixed(2)}deg) rotateY(${curRy.toFixed(2)}deg)`;
    }
    if (Math.abs(targetRx - curRx) > 0.02 || Math.abs(targetRy - curRy) > 0.02) {
      tiltRaf = requestAnimationFrame(updateTilt);
    } else {
      tiltRaf = null;
    }
  };

  const kickTilt = () => {
    if (reduced || tiltRaf !== null) return;
    tiltRaf = requestAnimationFrame(updateTilt);
  };

  const hideGuides = () => {
    guideH?.classList.remove('visible');
    guideV?.classList.remove('visible');
    snapBox?.classList.remove('visible');
    sgCoord?.classList.remove('visible');
    sgDist?.classList.remove('visible');
  };

  window.addEventListener(
    'scroll',
    () => {
      if (window.scrollY > 40) {
        hideGuides();
      }
      if (window.scrollY > 120) {
        autoCursor?.classList.remove('visible');
        if (autoTrail) autoTrail.style.opacity = '0';
      }
    },
    { passive: true },
  );

  hero.addEventListener(
    'pointermove',
    (ev) => {
      if (ev.pointerType === 'touch') return;
      if (window.scrollY > 60) {
        hideGuides();
        return;
      }
      const hr = hero.getBoundingClientRect();
      const mx = ev.clientX - hr.left;
      const my = ev.clientY - hr.top;
      const nx = (mx / Math.max(1, hr.width) - 0.5) * 2;
      const ny = (my / Math.max(1, hr.height) - 0.5) * 2;

      // Subtle sunlight slat parallax
      if (slats && !reduced) {
        slats.style.transform = `translate3d(${(-nx * 18).toFixed(1)}px, ${(-ny * 10).toFixed(1)}px, 0)`;
      }

      // Smooth 3D tilt on floating Airfall capsule
      if (capsule && !reduced) {
        targetRy = nx * 5.2;
        targetRx = -ny * 4.4;
        kickTilt();
      }

      // Smart-guides hairlines snapped softly to nearest hero element edge
      let snapX = mx;
      let snapY = my;
      let bestEl: HTMLElement | null = null;
      let bestDist = 110;
      let edgeLabel = '';

      for (const el of snapTargets) {
        const er = el.getBoundingClientRect();
        const l = er.left - hr.left;
        const r = er.right - hr.left;
        const t = er.top - hr.top;
        const b = er.bottom - hr.top;
        const cx = (l + r) * 0.5;
        const cy = (t + b) * 0.5;
        const dx = Math.max(l - mx, 0, mx - r);
        const dy = Math.max(t - my, 0, my - b);
        const dist = Math.hypot(dx, dy);

        if (dist < bestDist) {
          bestDist = dist;
          bestEl = el;
          if (Math.abs(mx - l) < 18) snapX = l;
          else if (Math.abs(mx - r) < 18) snapX = r;
          else if (Math.abs(mx - cx) < 18) snapX = cx;

          if (Math.abs(my - t) < 18) snapY = t;
          else if (Math.abs(my - b) < 18) snapY = b;
          else if (Math.abs(my - cy) < 18) snapY = cy;

          if (dist > 4) {
            edgeLabel = `${Math.round(dist)}px`;
          } else {
            edgeLabel = `${Math.round(er.width)}×${Math.round(er.height)}`;
          }
        }
      }

      if (guideH) {
        guideH.style.transform = `translate3d(0, ${snapY.toFixed(1)}px, 0)`;
        guideH.classList.add('visible');
      }
      if (guideV) {
        guideV.style.transform = `translate3d(${snapX.toFixed(1)}px, 0, 0)`;
        guideV.classList.add('visible');
      }
      if (sgCoord) {
        sgCoord.textContent = `x ${Math.round(snapX)} · y ${Math.round(snapY)}`;
        sgCoord.style.transform = `translate3d(${Math.min(hr.width - 118, snapX + 10).toFixed(1)}px, ${Math.max(66, snapY - 22).toFixed(1)}px, 0)`;
        sgCoord.classList.add('visible');
      }
      if (snapBox && bestEl) {
        const er = bestEl.getBoundingClientRect();
        const pad = 6;
        snapBox.style.left = `${(er.left - hr.left - pad).toFixed(1)}px`;
        snapBox.style.top = `${(er.top - hr.top - pad).toFixed(1)}px`;
        snapBox.style.width = `${(er.width + pad * 2).toFixed(1)}px`;
        snapBox.style.height = `${(er.height + pad * 2).toFixed(1)}px`;
        snapBox.classList.add('visible');
        if (sgDist) {
          sgDist.textContent = edgeLabel;
          sgDist.style.left = `${(er.right - hr.left - 34).toFixed(1)}px`;
          sgDist.style.top = `${(er.top - hr.top - 24).toFixed(1)}px`;
          sgDist.classList.add('visible');
        }
      } else {
        snapBox?.classList.remove('visible');
        sgDist?.classList.remove('visible');
      }
    },
    { passive: true },
  );

  hero.addEventListener('pointerleave', () => {
    targetRx = 0;
    targetRy = 0;
    kickTilt();
    if (slats) slats.style.transform = 'translate3d(0,0,0)';
    hideGuides();
  });

  // Clicking the floating capsule manually advances the phrase with ripple
  capsule?.addEventListener('click', () => {
    if (capRipple) {
      capRipple.classList.remove('pop');
      void capRipple.offsetWidth;
      capRipple.classList.add('pop');
    }
    showPhrase(phraseIdx + 1);
    resetPhraseCycle();
  });

  // ---- 6. Autonomous Origami-A Cursor Accent Around Floating Capsule ----
  if (!reduced && autoCursor && capsuleWrap && capsule) {
    let flightId: number | null = null;
    const runCursorSweep = () => {
      if (!heroVisible || !capsuleWrap || !autoCursor || window.scrollY > 90) return;
      const hr = hero.getBoundingClientRect();
      const cr = capsule.getBoundingClientRect();
      if (hr.width < 640 || cr.width < 100) return;

      if (autoTrailSvg) {
        autoTrailSvg.setAttribute('viewBox', `0 0 ${Math.round(hr.width)} ${Math.round(hr.height)}`);
      }

      const sx = cr.right - hr.left + 84;
      const sy = cr.top - hr.top - 52;
      const tx = cr.left - hr.left + cr.width * 0.72;
      const ty = cr.top - hr.top + cr.height * 0.56;
      const cx = (sx + tx) * 0.5 - 38;
      const cy = Math.min(sy, ty) - 18;

      autoCursor.classList.add('visible');
      if (autoTrail) autoTrail.style.opacity = '1';
      const start = performance.now();
      const dur = 950;

      const tick = (now: number) => {
        const t = Math.min(1, (now - start) / dur);
        const e = 1 - Math.pow(1 - t, 3);
        const inv = 1 - e;
        const x = inv * inv * sx + 2 * inv * e * cx + e * e * tx;
        const y = inv * inv * sy + 2 * inv * e * cy + e * e * ty;
        autoCursor.style.transform = `translate3d(${x.toFixed(1)}px, ${y.toFixed(1)}px, 0)`;

        if (autoTrail) {
          const tt = Math.max(0, e - 0.42);
          const ti = 1 - tt;
          const tailX = ti * ti * sx + 2 * ti * tt * cx + tt * tt * tx;
          const tailY = ti * ti * sy + 2 * ti * tt * cy + tt * tt * ty;
          const mx = (tailX + x) * 0.5;
          const my = (tailY + y) * 0.5 - 6;
          autoTrail.setAttribute('d', `M${tailX.toFixed(1)} ${tailY.toFixed(1)} Q${mx.toFixed(1)} ${my.toFixed(1)} ${x.toFixed(1)} ${y.toFixed(1)}`);
          autoTrail.style.opacity = `${(0.85 * (1 - t * 0.45)).toFixed(2)}`;
        }

        if (t < 1) {
          flightId = requestAnimationFrame(tick);
        } else {
          flightId = null;
          if (capRipple) {
            capRipple.classList.remove('pop');
            void capRipple.offsetWidth;
            capRipple.classList.add('pop');
          }
          showPhrase(phraseIdx + 1);
          resetPhraseCycle();
          window.setTimeout(() => {
            if (autoTrail) autoTrail.style.opacity = '0';
            autoCursor.classList.remove('visible');
          }, 820);
        }
      };

      if (flightId !== null) cancelAnimationFrame(flightId);
      flightId = requestAnimationFrame(tick);
    };

    window.setTimeout(runCursorSweep, 2200);
    window.setInterval(runCursorSweep, 5600);
  }
}
