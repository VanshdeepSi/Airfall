export function initModeSandbox(): void {
  const paused = () => document.documentElement.classList.contains('motion-paused');
  let springFrame = 0;
  const timers = new Set<number>();
  function schedule(fn: () => void, delay: number) {
    const id = window.setTimeout(() => { timers.delete(id); fn() }, paused() ? 0 : delay);
    timers.add(id);
  }
  const stage = document.getElementById('sandbox-stage');
  const win = document.getElementById('sb-window');
  const winTitle = document.getElementById('sb-win-title');
  const hint = document.getElementById('sb-mode-hint');
  const coords = document.getElementById('sb-coords');
  const driveCtrl = document.getElementById('sb-drive-controls');
  const watchCtrl = document.getElementById('sb-watch-controls');
  const dryCtrl = document.getElementById('sb-dry-controls');
  const dryLabel = document.getElementById('sb-dry-label');
  const dryMarkersWrap = document.getElementById('sb-dry-markers');
  const contextMenu = document.getElementById('sb-context');
  const filesWrap = document.getElementById('sb-files');
  const tracker = document.getElementById('sb-tracker');
  const trackerTag = document.getElementById('sb-tracker-tag');
  const cursor = document.getElementById('sb-cursor');
  const trailCanvas = document.getElementById('sb-trail-canvas') as HTMLCanvasElement | null;
  const trailCtx = trailCanvas?.getContext('2d') ?? null;

  type SbMode = 'drive' | 'guide' | 'watch' | 'dry';
  let mode: SbMode = 'drive';
  let dryPoints: { x: number; y: number }[] = [];

  const HINTS: Record<SbMode, string> = {
    drive: 'Pick a task to preview what Airfall would do.',
    guide: 'Guide: Hover over any control below — callout brackets snap cleanly around it without clicking.',
    watch: 'Watch: Move across the window to feel 60fps spring cursor tracking.',
    dry: 'Dry: Click controls below to mark steps 1 → 2 → 3, then click Run 3 Steps.',
  };

  function sizeCanvas(): void {
    if (!trailCanvas || !win) return;
    trailCanvas.width = win.clientWidth || 640;
    trailCanvas.height = win.clientHeight || 274;
  }
  sizeCanvas();
  window.addEventListener('resize', sizeCanvas, { passive: true });

  function resetVisuals(): void {
    timers.forEach(id => clearTimeout(id));
    timers.clear();
    trail.length = 0;
    if (trailCanvas) trailCtx?.clearRect(0, 0, trailCanvas.width, trailCanvas.height);
    cancelAnimationFrame(springFrame);
    springFrame = 0;
    contextMenu?.classList.add('hidden');
    filesWrap?.querySelectorAll('.sb-file').forEach((f) => f.classList.remove('selected'));
    if (winTitle) winTitle.textContent = 'Files — Project Deliverables';
    tracker?.classList.remove('visible');
    if (cursor) cursor.style.opacity = '0';
  }

  function setMode(next: SbMode): void {
    mode = next;
    document.querySelectorAll<HTMLButtonElement>('[data-sb-mode]').forEach((b) => {
      b.classList.toggle('active', b.dataset.sbMode === next);
      b.setAttribute('aria-selected', String(b.dataset.sbMode === next));
    });
    if (hint) hint.textContent = HINTS[next];
    driveCtrl?.classList.toggle('hidden', next !== 'drive');
    watchCtrl?.classList.toggle('hidden', next !== 'watch');
    dryCtrl?.classList.toggle('hidden', next !== 'dry');

    resetVisuals();
    if (next === 'watch') {
      tracker?.classList.add('visible');
      stepSpring();
      if (trackerTag) trackerTag.textContent = 'Watch';
    }
    if (next !== 'dry') {
      dryPoints = [];
      if (dryMarkersWrap) dryMarkersWrap.innerHTML = '';
    } else if (dryLabel) {
      dryLabel.textContent = `Click items below to drop markers (${dryPoints.length}/3)`;
    }
    if (coords) coords.textContent = next.toUpperCase();
  }

  document.querySelectorAll<HTMLButtonElement>('[data-sb-mode]').forEach((b) => {
    b.addEventListener('click', () => {
      const m = b.dataset.sbMode as SbMode | undefined;
      if (m) setMode(m);
    });
  });

  document.querySelectorAll<HTMLButtonElement>('[data-sb-task]').forEach((btn) => {
    btn.addEventListener('click', () => {
      if (mode !== 'drive') setMode('drive');
      resetVisuals();
      const task = btn.dataset.sbTask;
      if (!win || !cursor) return;
      const wr = win.getBoundingClientRect();
      cursor.style.opacity = '1';

      if (task === 'rightclick') {
        const row = filesWrap?.querySelector<HTMLElement>('[data-file-idx="0"]');
        if (row) {
          const rr = row.getBoundingClientRect();
          cursor.style.transform = `translate3d(${(rr.left - wr.left + rr.width * 0.65).toFixed(0)}px, ${(rr.top - wr.top + 16).toFixed(0)}px, 0)`;
          row.classList.add('selected');
        }
        schedule(() => {
          contextMenu?.classList.remove('hidden');
          if (coords) coords.textContent = 'Right-Click Menu Open';
        }, 320);
      } else if (task === 'multiselect') {
        const rows = [...(filesWrap?.querySelectorAll<HTMLElement>('.sb-file') ?? [])];
        rows.forEach((row, idx) => {
          schedule(() => {
            row.classList.add('selected');
            const rr = row.getBoundingClientRect();
            cursor.style.transform = `translate3d(${(rr.left - wr.left + 120).toFixed(0)}px, ${(rr.top - wr.top + 14).toFixed(0)}px, 0)`;
            if (coords) coords.textContent = `Ctrl+Click (${idx + 1}/3 selected)`;
          }, idx * 240);
        });
      } else if (task === 'switch') {
        if (winTitle) winTitle.textContent = 'Notes — Focused Active Window';
        if (coords) coords.textContent = 'Window Switched cleanly';
        cursor.style.transform = 'translate3d(220px, 18px, 0)';
      }
    });
  });

  document.querySelectorAll<HTMLButtonElement>('[data-sb-watch]').forEach((b) => {
    b.addEventListener('click', () => {
      document.querySelectorAll('[data-sb-watch]').forEach((x) => x.classList.toggle('active', x === b));
      if (tracker && b.dataset.sbWatch) {
        tracker.dataset.style = b.dataset.sbWatch;
      }
    });
  });

  let tx = 200;
  let ty = 130;
  let sx = 200;
  let sy = 130;
  let vx = 0;
  let vy = 0;
  const trail: { x: number; y: number }[] = [];

  win?.addEventListener('pointermove', (ev) => {
    const r = win.getBoundingClientRect();
    if (mode === 'guide') {
      const uiTarget = (ev.target as HTMLElement).closest<HTMLElement>('.sb-ui-btn, .sb-file');
      if (uiTarget && tracker && trackerTag) {
        const br = uiTarget.getBoundingClientRect();
        tx = br.left - r.left + br.width / 2;
        ty = br.top - r.top + br.height / 2;
        tracker.style.width = `${Math.round(br.width + 10)}px`;
        tracker.style.height = `${Math.round(br.height + 8)}px`;
        // Ensure Guide callout badge never overlaps titlebar or button text
        tracker.classList.toggle('flip-below', ty - br.height / 2 < 68);
        tracker.classList.add('visible');
        trackerTag.textContent = uiTarget.dataset.uiName || 'Target';
        if (coords) coords.textContent = `Guide Lock: ${trackerTag.textContent}`;
      }
    } else if (mode === 'watch') {
      tx = Math.max(46, Math.min(r.width - 46, ev.clientX - r.left));
      ty = Math.max(48, Math.min(r.height - 28, ev.clientY - r.top));
      if (tracker) {
        tracker.style.width = '112px';
        tracker.style.height = '40px';
        tracker.classList.toggle('flip-below', ty < 72);
      }
      if (trackerTag) trackerTag.textContent = `X ${Math.round(tx)}, Y ${Math.round(ty)}`;
      if (coords) coords.textContent = `Tracking ${Math.round(tx)}, ${Math.round(ty)}`;
    }
    if (!springFrame) stepSpring();
  });

  function stepSpring(): void {
    springFrame = 0;
    if (mode === 'watch' || mode === 'guide') {
      vx = (vx + (tx - sx) * 0.16) * 0.74;
      vy = (vy + (ty - sy) * 0.16) * 0.74;
      const moving = !paused() && Math.abs(tx - sx) + Math.abs(ty - sy) + Math.abs(vx) + Math.abs(vy) > .2;
      sx = moving ? sx + vx : tx;
      sy = moving ? sy + vy : ty;
      if (moving) springFrame = requestAnimationFrame(stepSpring);
      else { vx = vy = 0; trail.length = 0; }
      if (tracker) {
        tracker.style.left = `${sx.toFixed(1)}px`;
        tracker.style.top = `${sy.toFixed(1)}px`;
      }
      if (trailCtx && trailCanvas) {
        trailCtx.clearRect(0, 0, trailCanvas.width, trailCanvas.height);
        if (mode === 'watch') {
          trail.push({ x: sx, y: sy });
          if (trail.length > 16) trail.shift();
          for (let i = 1; i < trail.length; i++) {
            const a = i / trail.length;
            trailCtx.strokeStyle = `rgba(247, 246, 242, ${(a * 0.38).toFixed(3)})`;
            trailCtx.lineWidth = a * 1.6;
            trailCtx.beginPath();
            trailCtx.moveTo(trail[i - 1].x, trail[i - 1].y);
            trailCtx.lineTo(trail[i].x, trail[i].y);
            trailCtx.stroke();
          }
        }
      }
    }
  }

  win?.addEventListener('click', (ev) => {
    if (mode !== 'dry' || dryPoints.length >= 3 || !dryMarkersWrap) return;
    const r = win.getBoundingClientRect();
    const x = ev.clientX - r.left;
    const y = ev.clientY - r.top;
    dryPoints.push({ x, y });
    const pin = document.createElement('span');
    pin.className = 'dry-pin';
    pin.style.left = `${x.toFixed(1)}px`;
    pin.style.top = `${y.toFixed(1)}px`;
    pin.textContent = String(dryPoints.length);
    dryMarkersWrap.appendChild(pin);
    if (dryLabel) dryLabel.textContent = `Click items below to drop markers (${dryPoints.length}/3)`;
  });

  document.getElementById('sb-run-dry')?.addEventListener('click', () => {
    if (!dryMarkersWrap || !cursor || dryPoints.length === 0) return;
    const pins = [...dryMarkersWrap.querySelectorAll<HTMLElement>('.dry-pin')];
    cursor.style.opacity = '1';
    dryPoints.forEach((pt, idx) => {
      schedule(() => {
        pins[idx]?.classList.add('running');
        cursor.style.transform = `translate3d(${pt.x.toFixed(0)}px, ${pt.y.toFixed(0)}px, 0)`;
        if (coords) coords.textContent = `Running step ${idx + 1}/${dryPoints.length}`;
      }, idx * 450);
    });
  });

  if (stage) setMode('drive');
}
