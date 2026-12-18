type ScenarioKey = 'arrange' | 'guide' | 'teach' | 'hinglish';

const SCENARIO_ORDER: ScenarioKey[] = ['arrange', 'guide', 'teach', 'hinglish'];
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
  let activeKey: ScenarioKey = 'arrange';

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

  if (!reduced && monitor && workspace && capsule && wallpaper) {
    monitor.addEventListener(
      'pointermove',
      (ev) => {
        const r = monitor.getBoundingClientRect();
        const nx = (ev.clientX - (r.left + r.width / 2)) / (r.width / 2);
        const ny = (ev.clientY - (r.top + r.height / 2)) / (r.height / 2);
        wallpaper.style.transform = `translate3d(${(-nx * 6).toFixed(1)}px, ${(-ny * 4).toFixed(1)}px, 0)`;
        workspace.style.transform = `translate3d(${(nx * 3).toFixed(1)}px, ${(ny * 2).toFixed(1)}px, 0)`;
        capsule.style.transform = `translate3d(${(nx * 6).toFixed(1)}px, ${(ny * 3.5).toFixed(1)}px, 0)`;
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
    const duration = reduced ? 0 : (opts?.duration ?? 480);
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
      appMain.classList.remove('moved', 'snap-left');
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

  // Tab 1: Arrange & research (Browser + Notes snapped neatly side by side)
  const playArrange = (customLabel?: string) => {
    setMode('drive');
    setTaskbar(1);
    eqEl?.classList.add('live');
    micEl?.classList.add('on');
    hideGuide();
    resetWindowPosition();
    if (mainDot) mainDot.dataset.tone = 'browser';
    if (mainTitle) mainTitle.textContent = 'Edge — Weekend Trip & Weather';
    if (addressEl) addressEl.textContent = 'weather.local / weekend-forecast';
    if (notesTitle) notesTitle.textContent = 'Windows Notes';

    typeIntoPrompt(customLabel || 'Arrange my browser and notes side by side', Boolean(customLabel));
    setPhase('Listening', 'listening');
    setStatus('Snapping Browser & Notes…', 'neutral');

    if (listArea) {
      listArea.innerHTML = `
        <div class="app-list-item" id="arr-row-0"><span>Saturday — Clear skies, 24°C</span><span class="badge-muted">High</span></div>
        <div class="app-list-item" id="arr-row-1"><span>Sunday — Light breeze, 22°C</span><span class="badge-muted">Mild</span></div>
        <div class="app-list-item" id="arr-row-2"><span>Hilltop Cafe — Open 9 AM–8 PM</span><span class="badge-muted">Saved</span></div>`;
    }
    if (notesBody) {
      notesBody.innerHTML = `
        <div class="note-line" id="arr-n1">Packing list waiting…</div>
        <div class="note-line" id="arr-n2"></div>`;
    }

    if (appMain) {
      appMain.style.transform = 'translate3d(18px, 6px, 0)';
    }

    after(240, () => {
      setPhase('Acting', 'listening');
      const [bx, by] = relCenter(appMain, 0.42, 0.08);
      flyCursor(bx, by, {
        duration: 420,
        click: true,
        chip: 'Snap',
        tone: 'emerald',
        onArrive: () => {
          if (appMain) {
            appMain.classList.add('snap-left');
            appMain.style.transform = 'translate3d(0, 0, 0)';
          }
          appNotes?.classList.add('focused');
        },
      });
    });

    after(880, () => {
      const [nx, ny] = relCenter(document.getElementById('arr-row-0'), 0.55, 0.5);
      flyCursor(nx, ny, {
        duration: 400,
        click: true,
        chip: 'Copy',
        tone: 'emerald',
        onArrive: () => {
          document.getElementById('arr-row-0')?.classList.add('selected');
          const n1 = document.getElementById('arr-n1');
          const n2 = document.getElementById('arr-n2');
          if (n1) {
            n1.textContent = '• Sat 24°C, Sun 22°C — clear weekend';
            n1.classList.add('done');
          }
          if (n2) {
            n2.textContent = '• Light jacket + sunglasses';
            n2.classList.add('done');
          }
          setPhase('Done', 'verified');
          setStatus('Side-by-side & notes updated', 'emerald');
        },
      });
    });
  };

  // Tab 2: Highlight without clicking (Guide Mode)
  const playGuide = (customLabel?: string) => {
    setMode('guide');
    setTaskbar(1);
    eqEl?.classList.remove('live');
    micEl?.classList.remove('on');
    resetWindowPosition();
    if (mainDot) mainDot.dataset.tone = 'guide';
    if (mainTitle) mainTitle.textContent = 'Documents — Quarterly Report';
    if (addressEl) addressEl.textContent = 'documents.local / monthly-overview';
    if (notesTitle) notesTitle.textContent = 'Windows Notes';

    typeIntoPrompt(customLabel || 'Show me where Export PDF is', Boolean(customLabel));
    setPhase('Guide', 'guide');
    setStatus('Guide active — cursor stays yours', 'emerald');

    if (listArea) {
      listArea.innerHTML = `
        <div class="app-list-item"><span>Quarterly Summary.xlsx</span><span class="badge-muted">Ready</span></div>
        <div class="app-list-item"><span>Customer Highlights</span><span class="badge-muted">Ready</span></div>
        <div class="app-list-item"><span>Regional Overview.csv</span><span class="badge-muted">Synced</span></div>`;
    }
    if (notesBody) {
      notesBody.innerHTML = `
        <div class="note-line done">Click-through highlight only</div>
        <div class="note-line">Pointer control stays yours</div>`;
    }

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
      flyCursor(88, Math.max(150, wr.height - 52), { duration: 420, chip: 'Parked', tone: 'white' });
    });
  };

  // Tab 3: Teach once, replay anywhere
  const playTeach = (customLabel?: string) => {
    setMode('drive');
    setTaskbar(2);
    eqEl?.classList.remove('live');
    micEl?.classList.remove('on');
    hideGuide();
    resetWindowPosition();
    if (mainDot) mainDot.dataset.tone = 'teach';
    if (mainTitle) mainTitle.textContent = 'Files — Report Export';
    if (addressEl) addressEl.textContent = 'Documents > Reports > Export';
    if (notesTitle) notesTitle.textContent = 'Saved Steps';

    typeIntoPrompt(customLabel || 'Watch how I save this as PDF', Boolean(customLabel));
    setPhase('Recording', 'recording');
    setStatus('Click through once to teach', 'neutral');

    if (listArea) {
      listArea.innerHTML = `
        <div class="teach-menubar">
          <button type="button" class="teach-btn" id="teach-file">File</button>
          <button type="button" class="teach-btn" id="teach-export">Export</button>
          <button type="button" class="teach-btn primary" id="teach-save">Save</button>
        </div>
        <div class="app-list-item"><span>Project_Overview.docx</span><span class="badge-muted" id="teach-row-badge">Ready</span></div>
        <div class="app-list-item"><span>Window position</span><span class="badge-muted" id="teach-anchor">Original</span></div>`;
    }
    if (notesBody) {
      notesBody.innerHTML = `
        <div class="note-line" id="teach-s1">1. File</div>
        <div class="note-line" id="teach-s2">2. Export</div>
        <div class="note-line" id="teach-s3">3. Save</div>`;
    }

    after(240, () => {
      const [x1, y1] = relCenter(document.getElementById('teach-file'));
      flyCursor(x1, y1, {
        duration: 360,
        click: true,
        chip: 'Step 1',
        tone: 'white',
        onArrive: () => {
          document.getElementById('teach-file')?.classList.add('lit-active');
          document.getElementById('teach-s1')?.classList.add('done');
        },
      });
    });

    after(860, () => {
      const [x2, y2] = relCenter(document.getElementById('teach-export'));
      flyCursor(x2, y2, {
        duration: 340,
        click: true,
        chip: 'Step 2',
        tone: 'white',
        onArrive: () => {
          document.getElementById('teach-export')?.classList.add('lit-active');
          document.getElementById('teach-s2')?.classList.add('done');
        },
      });
    });

    after(1480, () => {
      const [x3, y3] = relCenter(document.getElementById('teach-save'));
      flyCursor(x3, y3, {
        duration: 340,
        click: true,
        chip: 'Saved',
        tone: 'emerald',
        onArrive: () => {
          document.getElementById('teach-save')?.classList.add('lit-active');
          document.getElementById('teach-s3')?.classList.add('done');
          setStatus('Saved routine — moving window…', 'neutral');
        },
      });
    });

    after(2320, () => {
      document.querySelectorAll('.teach-btn').forEach((b) => b.classList.remove('lit-active'));
      if (appMain) {
        appMain.classList.add('moved');
        appMain.style.transform = 'translate3d(10px, 14px, 0)';
      }
      const anc = document.getElementById('teach-anchor');
      if (anc) anc.textContent = 'Moved';
      setPhase('Replaying', 'listening');
    });

    after(3120, () => {
      const [rx, ry] = relCenter(document.getElementById('teach-save'));
      flyCursor(rx, ry, {
        duration: 460,
        click: true,
        chip: 'Replay',
        tone: 'emerald',
        onArrive: () => {
          document.getElementById('teach-save')?.classList.add('lit-green');
          const badge = document.getElementById('teach-row-badge');
          if (badge) badge.textContent = 'Replayed';
          setPhase('Done', 'verified');
          setStatus('Replayed on moved window', 'emerald');
        },
      });
    });
  };

  // Tab 4: Speak in Hinglish
  const playHinglish = (customLabel?: string) => {
    setMode('drive');
    setTaskbar(3);
    eqEl?.classList.add('live');
    micEl?.classList.add('on');
    hideGuide();
    resetWindowPosition();
    if (mainDot) mainDot.dataset.tone = 'hinglish';
    if (mainTitle) mainTitle.textContent = 'Edge — Reading List';
    if (addressEl) addressEl.textContent = 'workspace.local / sprint-plan';
    if (notesTitle) notesTitle.textContent = 'Windows Notes';
    appNotes?.classList.add('focused', 'slide-in');

    typeIntoPrompt(customLabel || 'Browser kholo aur naya note banao', Boolean(customLabel));
    setPhase('Listening', 'listening');
    setStatus('Hinglish voice active', 'neutral');

    if (listArea) {
      listArea.innerHTML = `
        <div class="app-list-item"><span>Design Review Checklist</span><span class="badge-muted">Open</span></div>
        <div class="app-list-item"><span>Weekly Goals Summary</span><span class="badge-muted">Open</span></div>
        <div class="app-list-item"><span>Reference Reading PDF</span><span class="badge-muted">Saved</span></div>`;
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
          setPhase('Typing', 'listening');
          const lines = [
            { id: 'hn-l1', text: '• Review design updates by 5 PM' },
            { id: 'hn-l2', text: '• Export report PDF for tomorrow' },
            { id: 'hn-l3', text: '• Reply to team feedback notes' },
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
              setPhase('Done', 'verified');
              setStatus('Typed to Notes in Hinglish', 'emerald');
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
    if (key === 'arrange') playArrange(customLabel);
    else if (key === 'guide') playGuide(customLabel);
    else if (key === 'teach') playTeach(customLabel);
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
    let matched: ScenarioKey = 'arrange';
    if (q.includes('export') || q.includes('guide') || q.includes('highlight') || q.includes('show')) matched = 'guide';
    else if (q.includes('watch') || q.includes('teach') || q.includes('record') || q.includes('save') || q.includes('replay')) matched = 'teach';
    else if (q.includes('note') || q.includes('naya') || q.includes('banao') || q.includes('hinglish') || q.includes('kholo')) matched = 'hinglish';
    else matched = 'arrange';
    promptInput?.blur();
    applyScenario(matched, raw || undefined);
    restartCycle();
  });

  window.addEventListener('resize', syncSvgBoxes, { passive: true });
  setCursorInstant(90, 118);
  applyScenario('arrange');
  restartCycle();
}
