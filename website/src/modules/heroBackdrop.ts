export function initHeroBackdrop(): void {
  const hero = document.getElementById('hero');
  const canvas = document.getElementById('hero-airflow-canvas') as HTMLCanvasElement | null;
  if (!hero || !canvas) return;
  const ctx = canvas.getContext('2d');
  if (!ctx) return;

  const reduced = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ?? false;
  let width = 1440;
  let height = 900;
  let dpr = 1;
  let visible = true;
  let rafId: number | null = null;
  let time = 0;

  // Spring-smoothed pointer in hero-local coordinates
  let targetX = -9999;
  let targetY = -9999;
  let curX = -9999;
  let curY = -9999;
  let pointerStrength = 0;
  let targetStrength = 0;

  const STREAM_COUNT = 16;
  const GRID_STEP = 64;
  const RADIUS = 168;

  const resize = () => {
    const r = hero.getBoundingClientRect();
    width = Math.max(1, Math.round(r.width));
    height = Math.max(1, Math.round(r.height));
    dpr = Math.min(window.devicePixelRatio || 1, 1.5);
    canvas.width = Math.round(width * dpr);
    canvas.height = Math.round(height * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  };

  const renderFrame = (dt: number) => {
    if (!reduced) {
      time += dt;
    }
    const lerp = Math.min(1, dt * 8.5);
    pointerStrength += (targetStrength - pointerStrength) * lerp;
    if (curX < -9000 && targetX > -9000) {
      curX = targetX;
      curY = targetY;
    } else if (targetX > -9000) {
      curX += (targetX - curX) * lerp;
      curY += (targetY - curY) * lerp;
    }

    ctx.clearRect(0, 0, width, height);

    // 1. Subtle radial daylight clarity spotlight following the pointer
    if (pointerStrength > 0.01 && curX > -900) {
      const spot = ctx.createRadialGradient(curX, curY, 0, curX, curY, 260);
      spot.addColorStop(0, `rgba(255, 255, 255, ${(0.42 * pointerStrength).toFixed(3)})`);
      spot.addColorStop(0.55, `rgba(148, 163, 184, ${(0.06 * pointerStrength).toFixed(3)})`);
      spot.addColorStop(1, 'rgba(255, 255, 255, 0)');
      ctx.fillStyle = spot;
      ctx.fillRect(0, 0, width, height);
    }

    // 2. Architectural coordinate grid + delicate crosshair ticks
    ctx.save();
    ctx.lineWidth = 1;
    ctx.strokeStyle = 'rgba(15, 16, 19, 0.036)';
    ctx.beginPath();
    for (let x = (width % GRID_STEP) * 0.5; x < width; x += GRID_STEP) {
      const px = Math.round(x) + 0.5;
      ctx.moveTo(px, 0);
      ctx.lineTo(px, height);
    }
    for (let y = (height % GRID_STEP) * 0.5; y < height; y += GRID_STEP) {
      const py = Math.round(y) + 0.5;
      ctx.moveTo(0, py);
      ctx.lineTo(width, py);
    }
    ctx.stroke();

    // Subtle ticks at intersections near upper/side architectural field
    ctx.strokeStyle = 'rgba(15, 16, 19, 0.085)';
    ctx.beginPath();
    for (let x = (width % GRID_STEP) * 0.5; x < width; x += GRID_STEP) {
      const px = Math.round(x) + 0.5;
      for (let y = (height % GRID_STEP) * 0.5; y < height; y += GRID_STEP) {
        const py = Math.round(y) + 0.5;
        ctx.moveTo(px - 3, py);
        ctx.lineTo(px + 3, py);
        ctx.moveTo(px, py - 3);
        ctx.lineTo(px, py + 3);
      }
    }
    ctx.stroke();
    ctx.restore();

    // 3. Fluid aerodynamic streamlines bending smoothly around the cursor
    const segStep = Math.max(22, Math.round(width / 46));
    const usableTop = 36;
    const usableBottom = Math.max(usableTop + 120, height - 24);
    const band = usableBottom - usableTop;

    for (let i = 0; i < STREAM_COUNT; i++) {
      const norm = i / (STREAM_COUNT - 1);
      const baseY = usableTop + norm * band;
      const freqA = 0.0026 + (i % 4) * 0.00055;
      const freqB = 0.0052 + (i % 3) * 0.0008;
      const speedA = 0.34 + (i % 5) * 0.07;
      const phaseOffset = i * 0.85;
      const amp = 11 + (i % 4) * 4.5;

      // Subtle prominence variation so streamlines feel atmospheric and layered
      const edgeFade = Math.sin(Math.min(1, Math.max(0, norm)) * Math.PI);
      const baseAlpha = 0.052 + edgeFade * 0.036 + (i % 3 === 0 ? 0.014 : 0);

      ctx.beginPath();
      ctx.lineWidth = i % 4 === 0 ? 1.25 : 0.9;
      let maxBend = 0;

      for (let x = -20; x <= width + 20; x += segStep) {
        const wave =
          Math.sin(x * freqA - time * speedA + phaseOffset) * amp +
          Math.cos(x * freqB + time * 0.22 + phaseOffset * 0.6) * (amp * 0.38);
        let y = baseY + wave;

        if (pointerStrength > 0.01 && curX > -900) {
          const dx = x - curX;
          const dy = y - curY;
          const distSq = dx * dx + dy * dy;
          const radSq = RADIUS * RADIUS;
          if (distSq < radSq) {
            const dist = Math.sqrt(distSq) || 1;
            const falloff = (1 - dist / RADIUS);
            const smooth = falloff * falloff * (3 - 2 * falloff);
            const dir = dy >= 0 ? 1 : -1;
            const push = smooth * 54 * pointerStrength;
            y += dir * push;
            if (smooth > maxBend) maxBend = smooth;
          }
        }

        if (x === -20) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }

      const alpha = Math.min(0.18, baseAlpha + maxBend * 0.085);
      ctx.strokeStyle =
        maxBend > 0.25 && i % 4 === 0
          ? `rgba(22, 163, 74, ${(0.08 + maxBend * 0.08).toFixed(3)})`
          : `rgba(15, 16, 19, ${alpha.toFixed(3)})`;
      ctx.stroke();
    }
  };

  let lastTs = performance.now();
  const loop = (ts: number) => {
    const dt = Math.min(0.05, Math.max(0.001, (ts - lastTs) / 1000));
    lastTs = ts;
    if (visible) renderFrame(dt);
    if (!reduced && visible) {
      rafId = requestAnimationFrame(loop);
    } else {
      rafId = null;
    }
  };

  const startLoop = () => {
    if (reduced || !visible || rafId !== null) return;
    lastTs = performance.now();
    rafId = requestAnimationFrame(loop);
  };

  const onMove = (ev: PointerEvent) => {
    const r = hero.getBoundingClientRect();
    targetX = ev.clientX - r.left;
    targetY = ev.clientY - r.top;
    targetStrength = 1;
  };

  const onLeave = () => {
    targetStrength = 0;
  };

  resize();
  renderFrame(0.016);
  if (!reduced) startLoop();

  window.addEventListener(
    'resize',
    () => {
      resize();
      renderFrame(0.001);
    },
    { passive: true },
  );
  hero.addEventListener('pointermove', onMove, { passive: true });
  hero.addEventListener('pointerleave', onLeave, { passive: true });

  if ('IntersectionObserver' in window) {
    const io = new IntersectionObserver(
      (entries) => {
        visible = entries.some((e) => e.isIntersecting);
        if (visible && !reduced) startLoop();
      },
      { threshold: 0.02 },
    );
    io.observe(hero);
  }
}
