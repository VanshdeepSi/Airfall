type ScenarioKey = 'ppt' | 'teach' | 'guide' | 'hinglish';

const SCENARIO_ORDER: ScenarioKey[] = ['ppt', 'teach', 'guide', 'hinglish'];
const CYCLE_MS = 6400;

export function initHeroDesktop(): void {
  const reduced = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ?? false;
  const monitor = document.getElementById('win-monitor');
  const wallpaper = monitor?.querySelector<HTMLElement>('[data-depth="wallpaper"]') ?? null;
  const capsule = monitor?.querySelector<HTMLElement>('[data-depth="capsule"]') ?? null;
  const workspace = monitor?.querySelector<HTMLElement>('[data-depth="windows"]') ?? null;

  const formEl = document.getElementById('hero-command-form');
  const promptInput = document.getElementById('hero-prompt-input') as HTMLInputElement | null;
  const eqEl = document.getElementById('hero-eq');
  const micEl = document.getElementById('hero-mic');
  const phasePill = document.getElementById('hero-phase-pill');
  const modesWrap = document.getElementById('hero-modes');
  const appMain = document.getElementById('app-main');
  const mainTitle = document.getElementById('app-main-title');
  const mainDot = document.getElementById('app-main-dot');
  const addressEl = document.getElementById('hero-address');
  const exportBtn = document.getElementById('hero-export-btn');
  const listArea = document.getElementById('hero-list-area');
  const appNotes = document.getElementById('app-notes');
  const notesTitle = document.getElementById('app-notes-title');
  const notesBody = document.getElementById('hero-notes-body');
  const guideSvg = document.getElementById('hero-guide-svg');
  const guideRect = document.getElementById('guide-rect');
  const guideArrow = document.getElementById('guide-arrow');
  const guidePill = document.getElementById('hero-guide-pill');
  const statusChip = document.getElementById('hero-status-chip');
  const ripple = document.getElementById('hero-ripple');
  const cursorWrap = document.getElementById('hero-cursor');
  const cursorChip = document.getElementById('hero-cursor-chip');
  const trailSvg = document.getElementById('hero-trail-svg');
  const trailPath = document.getElementById('hero-trail-path');
  const tb1 = document.getElementById('tb-app-1');
  const tb2 = document.getElementById('tb-app-2');
  const tb3 = document.getElementById('tb-app-3');

  let curX = 120;
  let curY = 120;
  let flightRaf: number | null = null;
  let stepTimers: number[] = [];
  let typeTimer: number | null = null;
  let cycleTimer: number | null = null;
  let activeKey: ScenarioKey = 'ppt';

  const clearSteps = () => {
    for (const id of stepTimers) window.clearTimeout(id);
    stepTimers = [];
    if (typeTimer !== null) {
      window.clearInterval(typeTimer);
      typeTimer = null;
    }
    if (flightRaf !== null) {
      cancelAnimationFrame(flightRaf);
      flightRaf = null;
    }
  };

  const after = (ms: number, fn: () => void) => {
    const id = window.setTimeout(fn, ms);
    stepTimers.push(id);
  };

  // Subtle parallax depth on monitor hover
  if (!reduced && monitor && workspace && capsule && wallpaper) {
    monitor.addEventListener(
      'pointermove',
      (ev) => {
        const r = monitor.getBoundingClientRect();
        const nx = (ev.clientX - (r.left + r.width / 2)) / (r.width / 2);
        const ny = (ev.clientY - (r.top + r.height / 2)) / (r.height / 2);
        wallpaper.style.transform = `translate3d(${(-nx * 7).toFixed(1)}px, ${(-ny * 5).toFixed(1)}px, 0)`;
        workspace.style.transform = `translate3d(${(nx * 3.5).toFixed(1)}px, ${(ny * 2.5).toFixed(1)}px, 0)`;
        capsule.style.transform = `translate3d(${(nx * 7).toFixed(1)}px, ${(ny * 4).toFixed(1)}px, 0)`;
      },
      { passive: true },
    );
    monitor.addEventListener('pointerleave', () => {
      wallpaper.style.transform = 'translate3d(0,0,0)';
      workspace.style.transform = 'translate3d(0,0,0)';
      capsule.style.transform = 'translate3d(0,0,0)';
    });
  }

  const syncSvgBoxes = () => {
    if (!workspace) return;
    const wr = workspace.getBoundingClientRect();
    const vw = Math.max(1, Math.round(wr.width));
    const vh = Math.max(1, Math.round(wr.height));
    guideSvg?.setAttribute('viewBox', `0 0 ${vw} ${vh}`);
    trailSvg?.setAttribute('viewBox', `0 0 ${vw} ${vh}`);
  };

  const popRipple = (x: number, y: number, tone: 'emerald' | 'amber' | 'white' = 'emerald') => {
    if (!ripple) return;
    ripple.dataset.tone = tone;
    ripple.style.left = `${x.toFixed(1)}px`;
    ripple.style.top = `${y.toFixed(1)}px`;
    ripple.classList.remove('pop');
    void ripple.offsetWidth;
    ripple.classList.add('pop');
  };

  workspace?.addEventListener('click', (ev) => {
    if (!workspace) return;
    const r = workspace.getBoundingClientRect();
    popRipple(ev.clientX - r.left, ev.clientY - r.top, 'white');
  });

  const setCursorInstant = (x: number, y: number, chipLabel?: string, chipTone?: string) => {
    curX = x;
    curY = y;
    if (cursorWrap) {
      cursorWrap.style.transform = `translate3d(${x.toFixed(1)}px, ${y.toFixed(1)}px, 0)`;
    }
    if (cursorChip) {
      if (chipLabel) {
        cursorChip.textContent = chipLabel;
        cursorChip.dataset.tone = chipTone || 'default';
        cursorChip.classList.add('visible');
      } else {
        cursorChip.classList.remove('visible');
      }
    }
  };

  const flyCursor = (
    toX: number,
    toY: number,
    opts?: { duration?: number; click?: boolean; chip?: string; tone?: 'emerald' | 'amber' | 'white'; onArrive?: () => void },
  ) => {
    const duration = reduced ? 0 : (opts?.duration ?? 460);
    const sx = curX;
    const sy = curY;
    const cx = (sx + toX) * 0.5 + (toY >= sy ? 26 : -26);
    const cy = Math.min(sy, toY) - 24;

    if (opts?.chip && cursorChip) {
      cursorChip.textContent = opts.chip;
      cursorChip.dataset.tone = opts.tone || 'default';
      cursorChip.classList.add('visible');
    }

    if (flightRaf !== null) cancelAnimationFrame(flightRaf);

    if (duration <= 0) {
      setCursorInstant(toX, toY, opts?.chip, opts?.tone);
      if (opts?.click) popRipple(toX, toY, opts.tone || 'emerald');
      opts?.onArrive?.();
      return;
    }

    const start = performance.now();
    if (trailPath) trailPath.style.opacity = '1';

    const tick = (now: number) => {
      const t = Math.min(1, (now - start) / duration);
      // Cubic ease-out
      const e = 1 - Math.pow(1 - t, 3);
      const inv = 1 - e;
      const x = inv * inv * sx + 2 * inv * e * cx + e * e * toX;
      const y = inv * inv * sy + 2 * inv * e * cy + e * e * toY;
      curX = x;
      curY = y;
      if (cursorWrap) {
        cursorWrap.style.transform = `translate3d(${x.toFixed(1)}px, ${y.toFixed(1)}px, 0)`;
      }
      if (trailPath) {
        const tailT = Math.max(0, e - 0.36);
        const ti = 1 - tailT;
        const tx = ti * ti * sx + 2 * ti * tailT * cx + tailT * tailT * toX;
        const ty = ti * ti * sy + 2 * ti * tailT * cy + tailT * tailT * toY;
        const mx = (tx + x) * 0.5;
        const my = (ty + y) * 0.5 - 6 * (1 - t);
        trailPath.setAttribute('d', `M${tx.toFixed(1)} ${ty.toFixed(1)} Q${mx.toFixed(1)} ${my.toFixed(1)} ${x.toFixed(1)} ${y.toFixed(1)}`);
        trailPath.style.opacity = `${(1 - t * 0.55).toFixed(2)}`;
      }
      if (t < 1) {
        flightRaf = requestAnimationFrame(tick);
      } else {
        flightRaf = null;
        if (trailPath) {
          after(180, () => {
            if (trailPath) trailPath.style.opacity = '0';
          });
        }
        if (opts?.click) popRipple(toX, toY, opts.tone || 'emerald');
        opts?.onArrive?.();
      }
    };
    flightRaf = requestAnimationFrame(tick);
  };

  const relCenter = (el: Element | null, fx = 0.5, fy = 0.5): [number, number] => {
    if (!workspace || !el) return [240, 120];
    const wr = workspace.getBoundingClientRect();
    const r = el.getBoundingClientRect();
    return [r.left - wr.left + r.width * fx, r.top - wr.top + r.height * fy];
  };

  const setPhase = (label: string, tone: 'idle' | 'listening' | 'recording' | 'verified' | 'guide' = 'listening') => {
    if (phasePill) {
      phasePill.textContent = label;
      phasePill.dataset.tone = tone;
    }
    capsule?.classList.toggle('listening', tone === 'listening' || tone === 'verified');
    capsule?.classList.toggle('recording', tone === 'recording');
    capsule?.classList.toggle('guide-mode', tone === 'guide');
  };

  const setStatus = (text: string, tone: 'emerald' | 'amber' | 'neutral' = 'emerald') => {
    if (!statusChip) return;
    statusChip.textContent = text;
    statusChip.dataset.tone = tone;
    statusChip.classList.add('visible');
  };

  const setMode = (mode: string) => {
    modesWrap?.querySelectorAll<HTMLElement>('span').forEach((m) => {
      m.classList.toggle('active', m.dataset.m === mode);
    });
  };

  const setTaskbar = (activeIdx: 1 | 2 | 3) => {
    tb1?.classList.toggle('active', activeIdx === 1);
    tb2?.classList.toggle('active', activeIdx === 2);
    tb3?.classList.toggle('active', activeIdx === 3);
  };

  const typeIntoPrompt = (text: string, custom = false) => {
    if (!promptInput || document.activeElement === promptInput) return;
    if (custom || reduced) {
      promptInput.value = text;
      return;
    }
    promptInput.value = '';
    let idx = 0;
    typeTimer = window.setInterval(() => {
      idx += 2;
      if (promptInput && document.activeElement !== promptInput) {
        promptInput.value = text.slice(0, idx);
      }
      if (idx >= text.length && typeTimer !== null) {
        window.clearInterval(typeTimer);
        typeTimer = null;
      }
    }, 26);
  };

  const hideGuide = () => {
    guideSvg?.classList.remove('visible');
    guidePill?.classList.remove('visible');
  };

  const resetWindowPosition = (instant = true) => {
    if (appMain) {
      appMain.classList.remove('moved', 'is-ppt');
      if (instant) {
        const prev = appMain.style.transition;
        appMain.style.transition = 'none';
        appMain.style.transform = 'translate3d(0,0,0)';
        void appMain.offsetWidth;
        appMain.style.transition = prev;
      } else {
        appMain.style.transform = 'translate3d(0,0,0)';
      }
    }
    appNotes?.classList.remove('focused', 'slide-in');
  };

  // Scenario 1: Jump to Slide 30 (PowerPoint)
  const playPpt = (customLabel?: string) => {
    setMode('drive');
    setTaskbar(1);
    eqEl?.classList.add('live');
    micEl?.classList.add('on');
    hideGuide();
    resetWindowPosition();
    appMain?.classList.add('is-ppt');
    if (mainDot) mainDot.dataset.tone = 'ppt';
    if (mainTitle) mainTitle.textContent = 'PowerPoint — Q4_Launch_Deck.pptx';
    if (addressEl) addressEl.textContent = 'Slide 1 of 45 · Native COM Ready';
    if (notesTitle) notesTitle.textContent = 'Navigation Telemetry';

    typeIntoPrompt(customLabel || 'Go to slide 30 in PowerPoint', Boolean(customLabel));
    setPhase('Listening', 'listening');
    setStatus('Listening · PowerPoint active', 'neutral');

    if (listArea) {
      listArea.innerHTML = `
        <div class="ppt-shell">
          <div class="ppt-rail">
            <div class="ppt-thumb active" id="ppt-t1"><span>01</span><i></i></div>
            <div class="ppt-thumb" id="ppt-t2"><span>02</span><i></i></div>
            <div class="ppt-dots">&middot;&middot;&middot;</div>
            <div class="ppt-thumb" id="ppt-t30"><span>30</span><i></i></div>
            <div class="ppt-thumb" id="ppt-t31"><span>31</span><i></i></div>
          </div>
          <div class="ppt-canvas" id="ppt-canvas">
            <span class="ppt-slide-num" id="ppt-slide-num">SLIDE 01 / 45</span>
            <h4 id="ppt-slide-title">Q4 Product Launch Overview</h4>
            <div class="ppt-bars">
              <span style="width:78%"></span>
              <span style="width:52%"></span>
            </div>
            <div class="ppt-chart" id="ppt-chart">
              <i style="height:34%"></i><i style="height:48%"></i><i style="height:64%"></i><i style="height:90%"></i>
            </div>
          </div>
        </div>`;
    }

    if (notesBody) {
      notesBody.innerHTML = `
        <div class="note-line done">Process: POWERPNT.EXE</div>
        <div class="note-line" id="ppt-log-route">Waiting for target slide...</div>
        <div class="note-line" id="ppt-log-time">Zero wheel-scrolling</div>`;
    }

    after(240, () => {
      setPhase('Grounding', 'listening');
      const [tx, ty] = relCenter(document.getElementById('ppt-t30'), 0.55, 0.5);
      flyCursor(tx, ty, { duration: 420, chip: 'Jump', tone: 'emerald' });
    });

    after(780, () => {
      setPhase('Acting', 'listening');
      document.getElementById('ppt-t1')?.classList.remove('active');
      document.getElementById('ppt-t30')?.classList.add('active');
      const canvas = document.getElementById('ppt-canvas');
      canvas?.classList.remove('snap');
      void canvas?.offsetWidth;
      canvas?.classList.add('snap');
      const num = document.getElementById('ppt-slide-num');
      const title = document.getElementById('ppt-slide-title');
      const route = document.getElementById('ppt-log-route');
      const time = document.getElementById('ppt-log-time');
      if (num) num.textContent = 'SLIDE 30 / 45';
      if (title) title.textContent = 'Revenue Mix & Regional Metrics';
      if (addressEl) addressEl.textContent = 'Slide 30 of 45 · GotoSlide(30)';
      if (route) {
        route.textContent = 'Tier A COM · ActiveWindow.View.GotoSlide(30)';
        route.classList.add('done');
      }
      if (time) {
        time.textContent = 'Latency: 38ms · Verified';
        time.classList.add('done');
      }
      const [cx, cy] = relCenter(canvas, 0.52, 0.52);
      popRipple(cx, cy, 'emerald');
      setPhase('Verified', 'verified');
      setStatus('<50ms Native Jump · Slide 30 / 45', 'emerald');
    });
  };

  // Scenario 2: Watch Me Do It (.airfall) — Record 3 clicks, move window, replay on moved coords
  const playTeach = (customLabel?: string) => {
    setMode('drive');
    setTaskbar(2);
    eqEl?.classList.remove('live');
    micEl?.classList.remove('on');
    hideGuide();
    resetWindowPosition();
    if (mainDot) mainDot.dataset.tone = 'teach';
    if (mainTitle) mainTitle.textContent = 'Documents — Export Workflow';
    if (addressEl) addressEl.textContent = 'Files > Reports > Quarterly_Export';
    if (notesTitle) notesTitle.textContent = 'Skill Recorder (.airfall)';

    typeIntoPrompt(customLabel || 'Watch how I export this report', Boolean(customLabel));
    setPhase('Recording · 0 steps', 'recording');
    setStatus('Recording · Click through once', 'amber');

    if (listArea) {
      listArea.innerHTML = `
        <div class="teach-menubar">
          <button type="button" class="teach-btn" id="teach-file">File</button>
          <button type="button" class="teach-btn" id="teach-export">Export</button>
          <button type="button" class="teach-btn primary" id="teach-save">Save PDF</button>
        </div>
        <div class="app-list-item"><span>Q4_Board_Deck.pptx</span><span class="badge-muted" id="teach-row-badge">UIA anchored</span></div>
        <div class="app-list-item"><span>Relative anchor: (rel_x, rel_y)</span><span class="badge-muted" id="teach-anchor">Ready</span></div>`;
    }
    if (notesBody) {
      notesBody.innerHTML = `
        <div class="note-line" id="teach-s1">1. Waiting for File click...</div>
        <div class="note-line" id="teach-s2">2. Waiting for Export click...</div>
        <div class="note-line" id="teach-s3">3. Waiting for Save PDF...</div>`;
    }

    after(260, () => {
      const [x1, y1] = relCenter(document.getElementById('teach-file'));
      flyCursor(x1, y1, {
        duration: 360,
        click: true,
        chip: 'Record',
        tone: 'amber',
        onArrive: () => {
          document.getElementById('teach-file')?.classList.add('lit-amber');
          const s1 = document.getElementById('teach-s1');
          if (s1) {
            s1.textContent = '1. Captured: Click "File"';
            s1.classList.add('done-amber');
          }
          setPhase('Recording · 1 step', 'recording');
        },
      });
    });

    after(880, () => {
      const [x2, y2] = relCenter(document.getElementById('teach-export'));
      flyCursor(x2, y2, {
        duration: 340,
        click: true,
        chip: 'Record',
        tone: 'amber',
        onArrive: () => {
          document.getElementById('teach-export')?.classList.add('lit-amber');
          const s2 = document.getElementById('teach-s2');
          if (s2) {
            s2.textContent = '2. Captured: Click "Export"';
            s2.classList.add('done-amber');
          }
          setPhase('Recording · 2 steps', 'recording');
        },
      });
    });

    after(1500, () => {
      const [x3, y3] = relCenter(document.getElementById('teach-save'));
      flyCursor(x3, y3, {
        duration: 340,
        click: true,
        chip: 'Record',
        tone: 'amber',
        onArrive: () => {
          document.getElementById('teach-save')?.classList.add('lit-amber');
          const s3 = document.getElementById('teach-s3');
          if (s3) {
            s3.textContent = '3. Saved: export-pdf.airfall';
            s3.classList.add('done-amber');
          }
          setPhase('Recording · 3 steps', 'recording');
          setStatus('Saved export-pdf.airfall · Moving window…', 'amber');
        },
      });
    });

    // Window visibly moves to a new position on screen
    after(2350, () => {
      document.querySelectorAll('.teach-btn').forEach((b) => b.classList.remove('lit-amber'));
      if (appMain) {
        appMain.classList.add('moved');
        appMain.style.transform = 'translate3d(8px, 14px, 0)';
      }
      const anc = document.getElementById('teach-anchor');
      if (anc) anc.textContent = 'Window moved +8, +14';
      setPhase('Replaying .airfall', 'listening');
    });

    // Replay accurately onto the moved Save PDF button!
    after(3150, () => {
      const [rx, ry] = relCenter(document.getElementById('teach-save'));
      flyCursor(rx, ry, {
        duration: 460,
        click: true,
        chip: 'Replay',
        tone: 'emerald',
        onArrive: () => {
          document.getElementById('teach-save')?.classList.add('lit-green');
          const badge = document.getElementById('teach-row-badge');
          if (badge) badge.textContent = 'Replayed 1:1';
          setPhase('Verified', 'verified');
          setStatus('Skill Replayed · .airfall lock', 'emerald');
        },
      });
    });
  };

  // Scenario 3: Highlight Export (Guide Mode) — Click-through vector bracket + label strictly above
  const playGuide = (customLabel?: string) => {
    setMode('guide');
    setTaskbar(1);
    eqEl?.classList.remove('live');
    micEl?.classList.remove('on');
    resetWindowPosition();
    if (mainDot) mainDot.dataset.tone = 'guide';
    if (mainTitle) mainTitle.textContent = 'Analytics Studio — Monthly Report';
    if (addressEl) addressEl.textContent = 'analytics.local / monthly-report';
    if (notesTitle) notesTitle.textContent = 'Guide Mode (Read-Only)';

    typeIntoPrompt(customLabel || 'Highlight Export PDF button', Boolean(customLabel));
    setPhase('Guide', 'guide');
    setStatus('Guide active — cursor stays yours', 'emerald');

    if (listArea) {
      listArea.innerHTML = `
        <div class="app-list-item"><span>Quarterly Revenue Totals.xlsx</span><span class="badge-muted">Verified</span></div>
        <div class="app-list-item"><span>Customer Retention Breakdown</span><span class="badge-muted">Ready</span></div>
        <div class="app-list-item"><span>Regional Summary.csv</span><span class="badge-muted">Synced</span></div>`;
    }
    if (notesBody) {
      notesBody.innerHTML = `
        <div class="note-line done">Click-through overlay active</div>
        <div class="note-line">Pointer control stays 100% yours</div>
        <div class="note-line">Zero clicks sent by Airfall</div>`;
    }

    // Park cursor neatly away while bracket & arrow animate onto Export PDF
    after(160, () => {
      syncSvgBoxes();
      if (!workspace || !exportBtn) return;
      const wr = workspace.getBoundingClientRect();
      const br = exportBtn.getBoundingClientRect();
      const bx = br.left - wr.left;
      const by = br.top - wr.top;
      const bw = br.width;
      const bh = br.height;

      if (guideRect) {
        guideRect.setAttribute('x', (bx - 5).toFixed(1));
        guideRect.setAttribute('y', (by - 4).toFixed(1));
        guideRect.setAttribute('width', (bw + 10).toFixed(1));
        guideRect.setAttribute('height', (bh + 8).toFixed(1));
      }
      if (guideArrow) {
        const ax1 = bx - 38;
        const ay1 = by + bh + 18;
        const ax2 = bx - 8;
        const ay2 = by + bh * 0.55;
        guideArrow.setAttribute('d', `M${ax1.toFixed(1)} ${ay1.toFixed(1)} L${ax2.toFixed(1)} ${ay2.toFixed(1)}`);
      }
      if (guidePill) {
        guidePill.style.left = `${Math.max(8, bx + bw / 2 - 38).toFixed(1)}px`;
        guidePill.style.top = `${Math.max(2, by - 32).toFixed(1)}px`;
      }
      guideSvg?.classList.add('visible');
      guidePill?.classList.add('visible');
      flyCursor(92, Math.max(150, wr.height - 52), { duration: 420, chip: 'Parked', tone: 'white' });
    });
  };

  // Scenario 4: Hinglish: Naya note banao — live character-by-character typing
  const playHinglish = (customLabel?: string) => {
    setMode('drive');
    setTaskbar(3);
    eqEl?.classList.add('live');
    micEl?.classList.add('on');
    hideGuide();
    resetWindowPosition();
    if (mainDot) mainDot.dataset.tone = 'hinglish';
    if (mainTitle) mainTitle.textContent = 'Edge — Sprint Planning Board';
    if (addressEl) addressEl.textContent = 'workspace.local / sprint-notes';
    if (notesTitle) notesTitle.textContent = 'Windows Notes · Active';
    appNotes?.classList.add('focused', 'slide-in');

    typeIntoPrompt(customLabel || 'Naya note banao aur tasks likho', Boolean(customLabel));
    setPhase('Listening', 'listening');
    setStatus('Hinglish voice active', 'neutral');

    if (listArea) {
      listArea.innerHTML = `
        <div class="app-list-item"><span>Design Polish Checklist</span><span class="badge-muted">Open</span></div>
        <div class="app-list-item"><span>v1.1.0 Release Packaging Notes</span><span class="badge-muted">Open</span></div>
        <div class="app-list-item"><span>Voice &amp; .airfall Verification</span><span class="badge-muted">Done</span></div>`;
    }
    if (notesBody) {
      notesBody.innerHTML = `
        <div class="note-line done" id="hn-l1"></div>
        <div class="note-line" id="hn-l2"></div>
        <div class="note-line" id="hn-l3"></div>`;
    }

    after(240, () => {
      const [nx, ny] = relCenter(appNotes, 0.45, 0.42);
      flyCursor(nx, ny, {
        duration: 420,
        click: true,
        chip: 'Type',
        tone: 'emerald',
        onArrive: () => {
          setPhase('Acting', 'listening');
          const lines = [
            { id: 'hn-l1', text: '• Publish v1.1.0 installer release' },
            { id: 'hn-l2', text: '• Test Hindi & Hinglish voice commands' },
            { id: 'hn-l3', text: '• Save Export workflow as .airfall skill' },
          ];
          let li = 0;
          let ci = 0;
          typeTimer = window.setInterval(() => {
            const cur = lines[li];
            if (!cur) {
              if (typeTimer !== null) {
                window.clearInterval(typeTimer);
                typeTimer = null;
              }
              setPhase('Verified', 'verified');
              setStatus('Hinglish voice typed to Notes', 'emerald');
              return;
            }
            ci += 2;
            const el = document.getElementById(cur.id);
            if (el) el.textContent = cur.text.slice(0, ci);
            if (ci >= cur.text.length) {
              if (el) el.classList.add('done');
              li += 1;
              ci = 0;
            }
          }, 34);
        },
      });
    });
  };

  function applyScenario(key: ScenarioKey, customLabel?: string): void {
    activeKey = key;
    clearSteps();

    document.querySelectorAll<HTMLButtonElement>('.dock-chip').forEach((c) => {
      const active = c.dataset.scenario === key;
      c.classList.toggle('active', active);
      c.setAttribute('aria-selected', String(active));
      const bar = c.querySelector<HTMLElement>('.dock-bar');
      if (bar && active) {
        bar.style.animation = 'none';
        void bar.offsetWidth;
        bar.style.animation = '';
      }
    });

    syncSvgBoxes();
    if (key === 'ppt') playPpt(customLabel);
    else if (key === 'teach') playTeach(customLabel);
    else if (key === 'guide') playGuide(customLabel);
    else playHinglish(customLabel);
  }

  const restartCycle = () => {
    if (cycleTimer !== null) window.clearInterval(cycleTimer);
    if (reduced) return;
    cycleTimer = window.setInterval(() => {
      if (document.activeElement === promptInput) return;
      const next = SCENARIO_ORDER[(SCENARIO_ORDER.indexOf(activeKey) + 1) % SCENARIO_ORDER.length];
      applyScenario(next);
    }, CYCLE_MS);
  };

  document.querySelectorAll<HTMLButtonElement>('.dock-chip').forEach((chip) => {
    chip.addEventListener('click', () => {
      const k = chip.dataset.scenario as ScenarioKey | undefined;
      if (!k || !SCENARIO_ORDER.includes(k)) return;
      applyScenario(k);
      restartCycle();
    });
  });

  formEl?.addEventListener('submit', (ev) => {
    ev.preventDefault();
    const raw = (promptInput?.value || '').trim();
    const q = raw.toLowerCase();
    let matched: ScenarioKey = 'ppt';
    if (q.includes('watch') || q.includes('teach') || q.includes('record') || q.includes('skill') || q.includes('.airfall')) matched = 'teach';
    else if (q.includes('export') || q.includes('guide') || q.includes('highlight')) matched = 'guide';
    else if (q.includes('note') || q.includes('naya') || q.includes('likho') || q.includes('hinglish')) matched = 'hinglish';
    else if (q.includes('slide') || q.includes('ppt') || q.includes('powerpoint') || q.includes('jump')) matched = 'ppt';
    promptInput?.blur();
    applyScenario(matched, raw || undefined);
    restartCycle();
  });

  window.addEventListener('resize', syncSvgBoxes, { passive: true });
  setCursorInstant(90, 118);
  applyScenario('ppt');
  restartCycle();
}
