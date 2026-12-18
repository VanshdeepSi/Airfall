import { CREATOR_CONFIG } from '../config/creator';

const VOICE_PARAMS: Record<string, { freq: number; amp: number; speed: number }> = {
  puck: { freq: 0.036, amp: 22, speed: 0.092 },
  kore: { freq: 0.024, amp: 26, speed: 0.064 },
  fenrir: { freq: 0.017, amp: 32, speed: 0.048 },
  aoede: { freq: 0.028, amp: 24, speed: 0.072 },
  zephyr: { freq: 0.032, amp: 19, speed: 0.085 },
};

const LANG_LINES: Record<string, string> = {
  en: '“Open browser and compare laptop prices”',
  hi: '“स्क्रीन पर डाउनलोड बटन हाईलाइट करो”',
  hinglish: '“Chrome kholo aur aaj ka weather dikhao”',
};

export function initVoiceAndClosing(): void {
  const reduced = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ?? false;

  // 1. Bind single-source CREATOR_CONFIG
  document.querySelectorAll<HTMLAnchorElement>('[data-creator]').forEach((a) => {
    const key = a.dataset.creator as keyof typeof CREATOR_CONFIG | undefined;
    if (key && CREATOR_CONFIG[key]) a.href = CREATOR_CONFIG[key];
  });
  document.querySelectorAll<HTMLElement>('[data-creator-text]').forEach((el) => {
    const k = el.dataset.creatorText;
    if (k === 'handle') el.textContent = CREATOR_CONFIG.handle;
    else if (k === 'builtBy') el.textContent = `Built by ${CREATOR_CONFIG.name}`;
  });

  // 2. Living Multi-Strand Voice Canvas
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
      const h = canvas.clientHeight || 110;
      canvas.width = Math.floor(w * dpr);
      canvas.height = Math.floor(h * dpr);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    };
    resize();
    window.addEventListener('resize', resize, { passive: true });

    canvas.addEventListener('pointerenter', () => {
      pointerBoost = 1.38;
    });
    canvas.addEventListener('pointerleave', () => {
      pointerBoost = 1;
    });

    const draw = () => {
      const w = canvas.clientWidth || 460;
      const h = canvas.clientHeight || 110;
      const mid = h / 2;
      const p = VOICE_PARAMS[curVoice] || VOICE_PARAMS.kore;
      if (!reduced) phase += p.speed;

      ctx.clearRect(0, 0, w, h);
      const strands = [
        { alpha: 0.92, mult: 1.0, off: 0, width: 1.7 },
        { alpha: 0.42, mult: 0.72, off: 1.5, width: 1.2 },
        { alpha: 0.2, mult: 0.45, off: 2.9, width: 1.0 },
      ];
      for (const s of strands) {
        ctx.strokeStyle = `rgba(247, 246, 242, ${s.alpha})`;
        ctx.lineWidth = s.width;
        ctx.beginPath();
        for (let x = 0; x <= w; x += 4) {
          const env = Math.sin((x / w) * Math.PI);
          const y =
            mid +
            Math.sin(x * p.freq + phase + s.off) * p.amp * s.mult * pointerBoost * env;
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

  // 3. Simulate Correction Interactive Flow
  document.getElementById('sim-fix-btn')?.addEventListener('click', () => {
    const wrong = document.getElementById('ld-wrong');
    const right = document.getElementById('ld-right');
    const status = document.getElementById('ld-status');
    const steps = [1, 2, 3].map((i) => document.getElementById(`lstep-${i}`));

    steps.forEach((s) => s?.classList.remove('active'));
    wrong?.classList.remove('blocked');
    right?.classList.remove('locked');

    steps[0]?.classList.add('active');
    wrong?.classList.add('blocked');
    if (status) status.textContent = 'Step 1: Wrong target blocked';

    window.setTimeout(() => {
      steps[1]?.classList.add('active');
      if (status) status.textContent = 'Step 2: Saved fix locally on PC';
    }, 360);

    window.setTimeout(() => {
      steps[2]?.classList.add('active');
      right?.classList.add('locked');
      if (status) status.textContent = 'Step 3: Exact button locked for next time';
    }, 760);
  });

  // 4. 60-Second Free API Key Tabs
  document.querySelectorAll<HTMLButtonElement>('[data-gtab]').forEach((tab) => {
    tab.addEventListener('click', () => {
      const k = tab.dataset.gtab;
      if (!k) return;
      document.querySelectorAll('[data-gtab]').forEach((b) => b.classList.toggle('active', b === tab));
      document.querySelectorAll('.guide-panel').forEach((p) => p.classList.toggle('active', p.id === `gpanel-${k}`));
    });
  });

  // 5. Tactile Keycaps + Real Esc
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

  // 6. FAQ Accordion
  document.querySelectorAll<HTMLElement>('.faq-item .faq-q').forEach((btn) => {
    btn.addEventListener('click', () => {
      const item = btn.closest('.faq-item');
      if (!item) return;
      const opening = !item.classList.contains('open');
      document.querySelectorAll('.faq-item').forEach((x) => x.classList.remove('open'));
      if (opening) item.classList.add('open');
    });
  });

  // 7. Download Tabs & Copy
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
        // Fallback silently
      }
      copyBtn.textContent = 'Copied ✓';
      window.setTimeout(() => {
        copyBtn.textContent = 'Copy';
      }, 1800);
    });
  }

  // 8. Magnetic CTA Pull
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
