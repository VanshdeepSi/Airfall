import { CREATOR_CONFIG } from '../config/creator';

const VOICE_PARAMS: Record<string, { freq: number; amp: number; speed: number }> = {
  puck: { freq: 0.036, amp: 24, speed: 0.095 },
  kore: { freq: 0.024, amp: 27, speed: 0.064 },
  fenrir: { freq: 0.017, amp: 33, speed: 0.048 },
  aoede: { freq: 0.028, amp: 25, speed: 0.072 },
  zephyr: { freq: 0.032, amp: 20, speed: 0.086 },
};

const LANG_LINES: Record<string, string> = {
  en: '“Open browser and compare laptop prices”',
  hi: '“स्क्रीन पर डाउनलोड बटन हाईलाइट करो”',
  hinglish: '“Chrome kholo aur aaj ka weather dikhao”',
};

export function initVoiceAndClosing(): void {
  const reduced = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ?? false;

  document.querySelectorAll<HTMLAnchorElement>('[data-creator]').forEach((a) => {
    const key = a.dataset.creator as keyof typeof CREATOR_CONFIG | undefined;
    if (key && CREATOR_CONFIG[key]) a.href = CREATOR_CONFIG[key];
  });
  document.querySelectorAll<HTMLElement>('[data-creator-text]').forEach((el) => {
    const k = el.dataset.creatorText;
    if (k === 'handle') el.textContent = CREATOR_CONFIG.handle;
    else if (k === 'name') el.textContent = CREATOR_CONFIG.name;
    else if (k === 'builtBy') el.textContent = `Built by ${CREATOR_CONFIG.name}`;
  });

  // Living 3-Ribbon Layered Acoustic Voice Canvas
  const canvas = document.getElementById('ribbon-canvas') as HTMLCanvasElement | null;
  const ctx = canvas?.getContext('2d') ?? null;
  const sampleEl = document.getElementById('vc-sample');
  let curVoice = 'kore';
  let phase = 0;
  let pointerBoost = 1;

  if (canvas && ctx) {
    const resize = () => {
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      const w = canvas.clientWidth || 460;
      const h = canvas.clientHeight || 116;
      canvas.width = Math.floor(w * dpr);
      canvas.height = Math.floor(h * dpr);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    };
    resize();
    window.addEventListener('resize', resize, { passive: true });

    canvas.addEventListener('pointerenter', () => {
      pointerBoost = 1.35;
    });
    canvas.addEventListener('pointerleave', () => {
      pointerBoost = 1;
    });

    const draw = () => {
      const w = canvas.clientWidth || 460;
      const h = canvas.clientHeight || 116;
      const mid = h / 2;
      const p = VOICE_PARAMS[curVoice] || VOICE_PARAMS.kore;
      if (!reduced) phase += p.speed;

      ctx.clearRect(0, 0, w, h);
      const strands = [
        { alpha: 0.92, mult: 1.0, off: 0, width: 1.9, freqMult: 1.0 },
        { alpha: 0.48, mult: 0.78, off: 1.3, width: 1.4, freqMult: 1.18 },
        { alpha: 0.24, mult: 0.56, off: 2.6, width: 1.1, freqMult: 0.85 },
      ];
      for (const s of strands) {
        ctx.strokeStyle = `rgba(247, 246, 242, ${s.alpha})`;
        ctx.lineWidth = s.width;
        ctx.beginPath();
        for (let x = 0; x <= w; x += 3) {
          const env = Math.sin((x / w) * Math.PI);
          const harmonic = Math.cos(x * 0.012 - phase * 0.55) * 0.22 + 0.78;
          const y =
            mid +
            Math.sin(x * p.freq * s.freqMult + phase + s.off) *
              p.amp *
              s.mult *
              pointerBoost *
              env *
              harmonic;
          if (x === 0) ctx.moveTo(x, y);
          else ctx.lineTo(x, y);
        }
        ctx.stroke();
      }
      if (!reduced) requestAnimationFrame(draw);
    };
    draw();
  }

  document.querySelectorAll<HTMLButtonElement>('[data-vname]').forEach((b) => {
    b.addEventListener('click', () => {
      if (!b.dataset.vname) return;
      curVoice = b.dataset.vname;
      document.querySelectorAll('[data-vname]').forEach((x) => x.classList.toggle('active', x === b));
    });
  });

  document.querySelectorAll<HTMLButtonElement>('[data-vlang]').forEach((b) => {
    b.addEventListener('click', () => {
      const lang = b.dataset.vlang;
      if (!lang) return;
      document.querySelectorAll('[data-vlang]').forEach((x) => x.classList.toggle('active', x === b));
      if (sampleEl && LANG_LINES[lang]) sampleEl.textContent = LANG_LINES[lang];
    });
  });

  // Mini-Toolbar Simulate Correction Visualizer
  document.getElementById('sim-fix-btn')?.addEventListener('click', () => {
    const wrong = document.getElementById('ld-wrong');
    const right = document.getElementById('ld-right');
    const badBadge = document.getElementById('ld-badge-bad');
    const goodBadge = document.getElementById('ld-badge-good');
    const ltPath = document.getElementById('lt-path');
    const status = document.getElementById('ld-status');
    const steps = [1, 2, 3].map((i) => document.getElementById(`lstep-${i}`));

    steps.forEach((s) => s?.classList.remove('active'));
    wrong?.classList.remove('missed');
    right?.classList.remove('locked');
    badBadge?.classList.remove('visible');
    goodBadge?.classList.remove('visible');
    ltPath?.classList.remove('animate');

    steps[0]?.classList.add('active');
    wrong?.classList.add('missed');
    badBadge?.classList.add('visible');
    if (status) status.textContent = 'Blocked missed button in local memory.';

    window.setTimeout(() => {
      steps[1]?.classList.add('active');
      ltPath?.classList.add('animate');
      if (status) status.textContent = 'Rerouting cleanly onto verified button...';
    }, 320);

    window.setTimeout(() => {
      steps[2]?.classList.add('active');
      right?.classList.add('locked');
      goodBadge?.classList.add('visible');
      if (status) status.textContent = 'Saved locally — 1st-try accuracy next time.';
    }, 760);
  });

  // 60s Free API Key Tabs
  document.querySelectorAll<HTMLButtonElement>('[data-gtab]').forEach((tab) => {
    tab.addEventListener('click', () => {
      const k = tab.dataset.gtab;
      if (!k) return;
      document.querySelectorAll('[data-gtab]').forEach((b) => b.classList.toggle('active', b === tab));
      document.querySelectorAll('.guide-panel').forEach((p) => p.classList.toggle('active', p.id === `gpanel-${k}`));
    });
  });

  // Tactile Keycaps + Real Esc
  const toastEl = document.getElementById('sc-toast');
  const escRow = document.getElementById('sc-esc-row');
  const triggerRow = (row: HTMLElement) => {
    row.classList.add('pressed');
    window.setTimeout(() => row.classList.remove('pressed'), 180);
    if (toastEl && row.dataset.scToast) toastEl.textContent = row.dataset.scToast;
  };
  document.querySelectorAll<HTMLElement>('.sc-key-row').forEach((row) => {
    row.addEventListener('click', () => triggerRow(row));
  });
  window.addEventListener('keydown', (ev) => {
    if (ev.key === 'Escape' && escRow) triggerRow(escRow);
  });

  // FAQ Accordion
  document.querySelectorAll<HTMLElement>('.faq-item .faq-q').forEach((btn) => {
    btn.addEventListener('click', () => {
      const item = btn.closest('.faq-item');
      if (!item) return;
      const opening = !item.classList.contains('open');
      document.querySelectorAll('.faq-item').forEach((x) => x.classList.remove('open'));
      if (opening) item.classList.add('open');
    });
  });

  // Download Tabs & Copy
  document.querySelectorAll<HTMLButtonElement>('[data-dl]').forEach((tab) => {
    tab.addEventListener('click', () => {
      const k = tab.dataset.dl;
      if (!k) return;
      document.querySelectorAll('[data-dl]').forEach((b) => b.classList.toggle('active', b === tab));
      document.querySelectorAll('.dl-pane').forEach((p) => p.classList.toggle('active', p.id === `dl-${k}`));
    });
  });

  const copyBtn = document.getElementById('copy-src');
  const srcBox = document.getElementById('src-box');
  if (copyBtn && srcBox) {
    copyBtn.addEventListener('click', async () => {
      try {
        await navigator.clipboard.writeText(srcBox.textContent || '');
      } catch {
        // Ignore restricted clipboard contexts
      }
      copyBtn.textContent = 'Copied ✓';
      window.setTimeout(() => {
        copyBtn.textContent = 'Copy';
      }, 1800);
    });
  }

  // Magnetic CTA Pull
  if (!reduced) {
    document.querySelectorAll<HTMLElement>('.magnetic-btn').forEach((btn) => {
      btn.addEventListener('pointermove', (ev) => {
        const r = btn.getBoundingClientRect();
        const dx = (ev.clientX - (r.left + r.width / 2)) * 0.14;
        const dy = (ev.clientY - (r.top + r.height / 2)) * 0.18;
        btn.style.transform = `translate3d(${dx.toFixed(1)}px, ${dy.toFixed(1)}px, 0)`;
      });
      btn.addEventListener('pointerleave', () => {
        btn.style.transform = 'translate3d(0, 0, 0)';
      });
    });
  }
}
