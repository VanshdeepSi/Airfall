interface ScenarioSpec {
  cmd: string;
  mode: string;
  mic: boolean;
  appTitle: string;
  url: string;
  rows: { text: string; tag: string; selected?: boolean }[];
  notesFocused: boolean;
  notes: string[];
  targetType: 'address' | 'export' | 'multi' | 'notes';
  statusText: string;
}

const SCENARIOS: Record<string, ScenarioSpec> = {
  weather: {
    cmd: 'Check weather & take notes',
    mode: 'drive',
    mic: true,
    appTitle: 'Edge — Regional Weather Forecast',
    url: 'forecast.weather / regional-trends',
    rows: [
      { text: 'Morning Outlook — 24°C Clear', tag: 'Loaded' },
      { text: 'Weekly Wind Pattern Sheet.csv', tag: 'Synced' },
      { text: 'Q4_Summary_Highlights.pdf', tag: 'PDF' },
      { text: 'Regional_Rainfall_Totals.xlsx', tag: 'Sheet' },
    ],
    notesFocused: true,
    notes: [
      'Weekend weather: Clear skies, 24°C',
      'Carry umbrella if evening humidity rises',
    ],
    targetType: 'address',
    statusText: 'Weather checked & Notes updated',
  },
  guide: {
    cmd: 'Highlight Export (Guide)',
    mode: 'guide',
    mic: false,
    appTitle: 'Analytics Studio — Monthly Overview',
    url: 'analytics.local / monthly-report',
    rows: [
      { text: 'Quarterly Revenue Totals.xlsx', tag: 'Verified' },
      { text: 'Customer Retention Breakdown', tag: 'Ready' },
      { text: 'Exportable PDF Deck', tag: 'Prepared' },
      { text: 'Regional Summary.csv', tag: 'Synced' },
    ],
    notesFocused: false,
    notes: [
      'Guide active — pointer remains yours',
      'Click Export PDF when ready',
    ],
    targetType: 'export',
    statusText: 'Guide locked — zero click taken',
  },
  select: {
    cmd: 'Jump to Q4 & select 3 files',
    mode: 'drive',
    mic: false,
    appTitle: 'Files — Work / Deliverables',
    url: 'Files > Documents > Quarterly Deliverables',
    rows: [
      { text: 'Q4_Summary_Executive.pdf', tag: 'Selected', selected: true },
      { text: 'Q4_Metrics_Workbook.xlsx', tag: 'Selected', selected: true },
      { text: 'Q4_Board_Slides_Final.pptx', tag: 'Selected', selected: true },
      { text: 'Archive_Notes_Draft.txt', tag: 'Item' },
    ],
    notesFocused: false,
    notes: [
      'Scrolled smoothly to Q4 Summary',
      'Ctrl+Click held cleanly across 3 items',
    ],
    targetType: 'multi',
    statusText: 'Ctrl+Click: 3 selected',
  },
  hinglish: {
    cmd: 'Naya note banao aur tasks likho',
    mode: 'drive',
    mic: true,
    appTitle: 'Browser — Sprint Planning',
    url: 'workspace.local / sprint-board',
    rows: [
      { text: 'Design System Polish Checklist', tag: 'Open' },
      { text: 'Release Packaging Build Notes', tag: 'Open' },
      { text: 'Keyboard Shortcut Verification', tag: 'Done' },
    ],
    notesFocused: true,
    notes: [
      '• Publish installer release build',
      '• Verify Hindi & Hinglish voice',
    ],
    targetType: 'notes',
    statusText: 'Hinglish voice typed to Notes',
  },
};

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
  const modesWrap = document.getElementById('hero-modes');
  const mainTitle = document.getElementById('app-main-title');
  const addressEl = document.getElementById('hero-address');
  const exportBtn = document.getElementById('hero-export-btn');
  const listArea = document.getElementById('hero-list-area');
  const appNotes = document.getElementById('app-notes');
  const notesBody = document.getElementById('hero-notes-body');
  const guideSvg = document.getElementById('hero-guide-svg');
  const guideCircle = document.getElementById('guide-circle');
  const guideArrow = document.getElementById('guide-arrow');
  const guidePill = document.getElementById('hero-guide-pill');
  const statusChip = document.getElementById('hero-status-chip');
  const ripple = document.getElementById('hero-ripple');
  const cursor = document.getElementById('hero-cursor');
  const trailPath = document.getElementById('hero-trail-path');

  if (!reduced && monitor && workspace && capsule && wallpaper) {
    monitor.addEventListener(
      'pointermove',
      (ev) => {
        const r = monitor.getBoundingClientRect();
        const nx = (ev.clientX - (r.left + r.width / 2)) / (r.width / 2);
        const ny = (ev.clientY - (r.top + r.height / 2)) / (r.height / 2);
        wallpaper.style.transform = `translate3d(${(-nx * 8).toFixed(1)}px, ${(-ny * 6).toFixed(1)}px, 0)`;
        workspace.style.transform = `translate3d(${(nx * 4).toFixed(1)}px, ${(ny * 3).toFixed(1)}px, 0)`;
        capsule.style.transform = `translate3d(${(nx * 9).toFixed(1)}px, ${(ny * 5).toFixed(1)}px, 0)`;
      },
      { passive: true },
    );
    monitor.addEventListener('pointerleave', () => {
      wallpaper.style.transform = 'translate3d(0,0,0)';
      workspace.style.transform = 'translate3d(0,0,0)';
      capsule.style.transform = 'translate3d(0,0,0)';
    });
  }

  workspace?.addEventListener('click', (ev) => {
    if (!ripple) return;
    const r = workspace.getBoundingClientRect();
    ripple.style.left = `${(ev.clientX - r.left).toFixed(1)}px`;
    ripple.style.top = `${(ev.clientY - r.top).toFixed(1)}px`;
    ripple.classList.remove('pop');
    void ripple.offsetWidth;
    ripple.classList.add('pop');
  });

  function moveCursor(toX: number, toY: number, doClick: boolean): void {
    if (!cursor) return;
    cursor.style.transform = `translate3d(${toX.toFixed(1)}px, ${toY.toFixed(1)}px, 0)`;
    if (trailPath) {
      const sx = Math.max(24, toX - 130);
      const sy = Math.max(24, toY - 46);
      const cx = (sx + toX) * 0.5 + 26;
      const cy = Math.min(sy, toY) - 22;
      trailPath.setAttribute('d', `M${sx.toFixed(0)} ${sy.toFixed(0)} Q${cx.toFixed(0)} ${cy.toFixed(0)} ${toX.toFixed(0)} ${toY.toFixed(0)}`);
    }
    if (doClick && ripple) {
      ripple.style.left = `${toX.toFixed(1)}px`;
      ripple.style.top = `${toY.toFixed(1)}px`;
      ripple.classList.remove('pop');
      void ripple.offsetWidth;
      ripple.classList.add('pop');
    }
  }

  function applyScenario(key: string, customLabel?: string): void {
    const s = SCENARIOS[key];
    if (!s) return;

    document.querySelectorAll<HTMLButtonElement>('.dock-chip').forEach((c) => {
      const active = c.dataset.scenario === key;
      c.classList.toggle('active', active);
      c.setAttribute('aria-selected', String(active));
    });

    if (promptInput && document.activeElement !== promptInput) {
      promptInput.value = customLabel || s.cmd;
    }
    if (eqEl) eqEl.classList.toggle('live', s.mic);
    if (micEl) micEl.classList.toggle('on', s.mic);
    if (modesWrap) {
      modesWrap.querySelectorAll<HTMLElement>('span').forEach((m) => {
        m.classList.toggle('active', m.dataset.m === s.mode);
      });
    }
    if (mainTitle) mainTitle.textContent = s.appTitle;
    if (addressEl) addressEl.textContent = s.url;
    if (appNotes) appNotes.classList.toggle('focused', s.notesFocused);

    if (listArea) {
      listArea.innerHTML = s.rows
        .map(
          (r, idx) =>
            `<div class="app-list-item ${r.selected ? 'selected' : ''}" data-item="${idx}"><span>${r.text}</span><span class="badge-muted">${r.tag}</span></div>`,
        )
        .join('');
    }
    if (notesBody) {
      notesBody.innerHTML = s.notes
        .map((n, idx) => `<div class="note-line ${idx === 0 ? 'done' : ''}">${n}</div>`)
        .join('');
    }

    if (statusChip) {
      statusChip.textContent = customLabel ? `Executed: "${customLabel}"` : s.statusText;
      statusChip.classList.add('visible');
    }

    requestAnimationFrame(() => {
      if (!workspace) return;
      const wr = workspace.getBoundingClientRect();
      const vw = Math.max(1, Math.round(wr.width));
      const vh = Math.max(1, Math.round(wr.height));
      guideSvg?.setAttribute('viewBox', `0 0 ${vw} ${vh}`);
      document.getElementById('hero-trail-svg')?.setAttribute('viewBox', `0 0 ${vw} ${vh}`);

      const isGuide = s.targetType === 'export' || key === 'guide';
      guideSvg?.classList.toggle('visible', isGuide);
      guidePill?.classList.toggle('visible', isGuide);

      if (isGuide && exportBtn) {
        const br = exportBtn.getBoundingClientRect();
        const cx = br.left - wr.left + br.width / 2;
        const cy = br.top - wr.top + br.height / 2;
        if (guideCircle) {
          guideCircle.setAttribute('cx', cx.toFixed(1));
          guideCircle.setAttribute('cy', cy.toFixed(1));
        }
        if (guideArrow) {
          guideArrow.setAttribute('d', `M${(cx - 54).toFixed(1)} ${(cy + 34).toFixed(1)} L${(cx - 22).toFixed(1)} ${(cy + 14).toFixed(1)}`);
        }
        if (guidePill) {
          guidePill.style.left = `${Math.max(12, cx - 104).toFixed(1)}px`;
          guidePill.style.top = `${(cy + 32).toFixed(1)}px`;
        }
        moveCursor(210, 214, false);
      } else if (key === 'select') {
        const target = listArea?.querySelector<HTMLElement>('[data-item="2"]');
        if (target) {
          const tr = target.getBoundingClientRect();
          moveCursor(tr.left - wr.left + tr.width * 0.6, tr.top - wr.top + tr.height / 2, true);
        }
      } else if (key === 'hinglish' && appNotes) {
        const nr = appNotes.getBoundingClientRect();
        moveCursor(nr.left - wr.left + nr.width * 0.55, nr.top - wr.top + 86, true);
      } else if (addressEl) {
        const ar = addressEl.getBoundingClientRect();
        moveCursor(ar.left - wr.left + ar.width * 0.45, ar.top - wr.top + ar.height / 2, true);
      }
    });
  }

  const keys = Object.keys(SCENARIOS);
  let cur = 'weather';
  let timer: number | null = null;

  const restart = () => {
    if (timer) window.clearInterval(timer);
    if (reduced) return;
    timer = window.setInterval(() => {
      if (document.activeElement === promptInput) return;
      const next = keys[(keys.indexOf(cur) + 1) % keys.length];
      cur = next;
      applyScenario(next);
    }, 6200);
  };

  document.querySelectorAll<HTMLButtonElement>('.dock-chip').forEach((chip) => {
    chip.addEventListener('click', () => {
      if (chip.dataset.scenario) {
        cur = chip.dataset.scenario;
        applyScenario(cur);
        restart();
      }
    });
  });

  // Live Custom Prompt Typing Inside Hero Pill
  formEl?.addEventListener('submit', (ev) => {
    ev.preventDefault();
    const raw = (promptInput?.value || '').trim();
    const q = raw.toLowerCase();
    let matched: string = 'weather';
    if (q.includes('export') || q.includes('guide') || q.includes('highlight')) matched = 'guide';
    else if (q.includes('select') || q.includes('file') || q.includes('q4') || q.includes('scroll')) matched = 'select';
    else if (q.includes('note') || q.includes('naya') || q.includes('likho') || q.includes('hinglish')) matched = 'hinglish';
    cur = matched;
    promptInput?.blur();
    applyScenario(matched, raw || undefined);
    restart();
  });

  window.addEventListener('resize', () => applyScenario(cur), { passive: true });
  applyScenario('weather');
  restart();
}
