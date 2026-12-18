import { CREATOR_CONFIG } from '../config/creator';

interface VoiceSpec {
  freq: number;
  amp: number;
  speed: number;
  rate: number;
  pitch: number;
}

const VOICE_PARAMS: Record<string, VoiceSpec> = {
  puck: { freq: 0.036, amp: 24, speed: 0.092, rate: 1.06, pitch: 1.08 },
  kore: { freq: 0.024, amp: 27, speed: 0.062, rate: 0.98, pitch: 1.02 },
  fenrir: { freq: 0.017, amp: 32, speed: 0.048, rate: 0.9, pitch: 0.8 },
  aoede: { freq: 0.028, amp: 25, speed: 0.072, rate: 1.0, pitch: 1.04 },
  zephyr: { freq: 0.032, amp: 21, speed: 0.084, rate: 0.92, pitch: 0.96 },
};

const LANG_PHRASES: Record<string, { display: string; speak: string; langTag: string }> = {
  en: {
    display: '“Open browser and compare laptop prices”',
    speak: 'Open browser and compare laptop prices.',
    langTag: 'en-US',
  },
  hi: {
    display: '“स्क्रीन पर डाउनलोड बटन हाईलाइट करो”',
    speak: 'स्क्रीन पर डाउनलोड बटन हाईलाइट करो।',
    langTag: 'hi-IN',
  },
  hinglish: {
    display: '“Chrome kholo aur aaj ka weather dikhao”',
    speak: 'Chrome kholo aur aaj ka weather dikhao.',
    langTag: 'en-IN',
  },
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

  // 1. Voice Preview Player (Static MP3 + Web Audio AnalyserNode + speechSynthesis Fallback)
  const canvas = document.getElementById('ribbon-canvas') as HTMLCanvasElement | null;
  const ctx = canvas?.getContext('2d') ?? null;
  const sampleEl = document.getElementById('vc-sample');
  const playBtn = document.getElementById('voice-play-btn') as HTMLButtonElement | null;
  const playLabel = document.getElementById('voice-play-label');

  let curVoice = 'kore';
  let curLang = 'en';
  let phase = 0;
  let pointerBoost = 1;

  let isPlaying = false;
  let speechSimActive = false;
  let liveEnergy = 0.22; // gentle idle drift baseline

  let audioCtx: AudioContext | null = null;
  let analyser: AnalyserNode | null = null;
  let analyserBuf: Uint8Array<ArrayBuffer> | null = null;
  let currentAudio: HTMLAudioElement | null = null;
  let currentSource: MediaElementAudioSourceNode | null = null;

  function setPlayUi(playing: boolean): void {
    isPlaying = playing;
    playBtn?.classList.toggle('playing', playing);
    if (playLabel) playLabel.textContent = playing ? 'Stop' : 'Play Preview';
  }

  function stopVoicePreview(): void {
    speechSimActive = false;
    if ('speechSynthesis' in window) {
      try {
        window.speechSynthesis.cancel();
      } catch {
        // Ignore unavailable TTS engines
      }
    }
    if (currentAudio) {
      try {
        currentAudio.pause();
        currentAudio.currentTime = 0;
      } catch {
        // Ignore audio cleanup issues
      }
      currentAudio = null;
    }
    if (currentSource) {
      try {
        currentSource.disconnect();
      } catch {
        // Ignore disconnect errors
      }
      currentSource = null;
    }
    setPlayUi(false);
  }

  function fallbackSpeak(): void {
    const line = LANG_PHRASES[curLang] || LANG_PHRASES.en;
    const spec = VOICE_PARAMS[curVoice] || VOICE_PARAMS.kore;
    if (!('speechSynthesis' in window)) {
      speechSimActive = true;
      setPlayUi(true);
      globalThis.setTimeout(() => {
        if (speechSimActive) stopVoicePreview();
      }, 1600);
      return;
    }
    try {
      window.speechSynthesis.cancel();
      const utt = new SpeechSynthesisUtterance(line.speak);
      utt.lang = line.langTag;
      utt.rate = spec.rate;
      utt.pitch = spec.pitch;
      const voices = window.speechSynthesis.getVoices();
      const picked =
        voices.find((v) => v.lang.toLowerCase() === line.langTag.toLowerCase()) ||
        voices.find((v) => v.lang.toLowerCase().startsWith(line.langTag.slice(0, 2)));
      if (picked) utt.voice = picked;
      utt.onstart = () => {
        speechSimActive = true;
        setPlayUi(true);
      };
      utt.onend = () => stopVoicePreview();
      utt.onerror = () => stopVoicePreview();
      speechSimActive = true;
      setPlayUi(true);
      window.speechSynthesis.speak(utt);
    } catch {
      stopVoicePreview();
    }
  }

  async function playVoicePreview(): Promise<void> {
    stopVoicePreview();
    const src = `./audio/voices/${curVoice}-${curLang}.mp3`;
    const audio = new Audio(src);
    audio.crossOrigin = 'anonymous';
    currentAudio = audio;
    setPlayUi(true);

    audio.addEventListener('ended', () => {
      if (currentAudio === audio) stopVoicePreview();
    });
    audio.addEventListener('error', () => {
      if (currentAudio === audio) {
        currentAudio = null;
        fallbackSpeak();
      }
    });

    try {
      const AudioCtx = window.AudioContext || (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
      if (AudioCtx) {
        if (!audioCtx) {
          audioCtx = new AudioCtx();
        }
        if (audioCtx.state === 'suspended') {
          await audioCtx.resume();
        }
        if (!analyser) {
          analyser = audioCtx.createAnalyser();
          analyser.fftSize = 128;
          analyser.smoothingTimeConstant = 0.78;
          analyserBuf = new Uint8Array(new ArrayBuffer(analyser.frequencyBinCount));
        }
        currentSource = audioCtx.createMediaElementSource(audio);
        currentSource.connect(analyser);
        analyser.connect(audioCtx.destination);
      }
    } catch {
      // If Web Audio graph cannot attach, still allow HTMLAudioElement playback + envelope
      speechSimActive = true;
    }

    try {
      await audio.play();
    } catch {
      if (currentAudio === audio) {
        currentAudio = null;
        fallbackSpeak();
      }
    }
  }

  playBtn?.addEventListener('click', () => {
    if (isPlaying) stopVoicePreview();
    else void playVoicePreview();
  });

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
      pointerBoost = 1.25;
    });
    canvas.addEventListener('pointerleave', () => {
      pointerBoost = 1;
    });

    const draw = () => {
      const w = canvas.clientWidth || 460;
      const h = canvas.clientHeight || 116;
      const mid = h / 2;
      const p = VOICE_PARAMS[curVoice] || VOICE_PARAMS.kore;

      // Sample real Web Audio energy or smooth speech envelope
      let targetEnergy = 0.22; // calm gentle idle drift
      if (isPlaying && analyser && analyserBuf && currentAudio && !currentAudio.paused) {
        analyser.getByteFrequencyData(analyserBuf);
        let sum = 0;
        const bins = Math.min(28, analyserBuf.length);
        for (let i = 0; i < bins; i++) sum += analyserBuf[i];
        const norm = sum / (bins * 255);
        targetEnergy = 0.35 + norm * 1.45;
      } else if (isPlaying && speechSimActive) {
        targetEnergy = 0.72 + Math.abs(Math.sin(phase * 1.9)) * 0.65;
      }
      liveEnergy += (targetEnergy - liveEnergy) * 0.16;

      if (!reduced) {
        const speedBoost = isPlaying ? 1.45 : 0.72;
        phase += p.speed * speedBoost;
      }

      ctx.clearRect(0, 0, w, h);
      const strands = [
        { alpha: isPlaying ? 0.96 : 0.74, mult: 1.0, off: 0, width: 1.9, freqMult: 1.0 },
        { alpha: isPlaying ? 0.56 : 0.36, mult: 0.78, off: 1.3, width: 1.4, freqMult: 1.18 },
        { alpha: isPlaying ? 0.28 : 0.18, mult: 0.56, off: 2.6, width: 1.1, freqMult: 0.85 },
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
              liveEnergy *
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
      void playVoicePreview();
    });
  });

  document.querySelectorAll<HTMLButtonElement>('[data-vlang]').forEach((b) => {
    b.addEventListener('click', () => {
      const lang = b.dataset.vlang;
      if (!lang) return;
      curLang = lang;
      document.querySelectorAll('[data-vlang]').forEach((x) => x.classList.toggle('active', x === b));
      if (sampleEl && LANG_PHRASES[lang]) sampleEl.textContent = LANG_PHRASES[lang].display;
      void playVoicePreview();
    });
  });

  // 2. Calm, Deliberate ~2.0s-per-Step Simulation (Mistake Firewall | Teach Once .airfall)
  type LearnMode = 'firewall' | 'teach';
  const LEARN_COPY: Record<
    LearnMode,
    {
      btn: string;
      leftBtn: string;
      rightBtn: string;
      badBadge: string;
      goodBadge: string;
      idleCaption: string;
      stepCaptions: [string, string, string];
      steps: { title: string; desc: string }[];
    }
  > = {
    firewall: {
      btn: 'Simulate Correction',
      leftBtn: 'Video',
      rightBtn: 'Export',
      badBadge: 'Blocked in SQLite',
      goodBadge: 'Locked for next time',
      idleCaption: 'Code-Level Mistake Firewall blocks rejected clicks in local SQLite before execution.',
      stepCaptions: [
        'Blocked in local SQLite before click execution',
        'Rule scoped to app & task intent',
        'Rerouted cleanly on try one',
      ],
      steps: [
        {
          title: 'You reject a click once.',
          desc: 'Code-Level Mistake Firewall blocks that exact control before execution.',
        },
        {
          title: 'Rule saves deterministically in local SQLite.',
          desc: 'Scoped to app & task intent — not just a prompt suggestion.',
        },
        {
          title: 'Next time, Airfall reroutes on try one.',
          desc: 'Never repeats the same rejected click across future sessions.',
        },
      ],
    },
    teach: {
      btn: 'Simulate Demo',
      leftBtn: 'Record',
      rightBtn: '.airfall',
      badBadge: '3 clicks captured',
      goodBadge: 'Replays anywhere',
      idleCaption: 'Tell Airfall "watch how I do this", click once, and save a portable .airfall skill.',
      stepCaptions: [
        'Watch Me Do It · capturing UIA anchors & relative coords',
        'Saved as portable .airfall skill in SQLite',
        'Replayed accurately on moved or resized window',
      ],
      steps: [
        {
          title: 'Watch Me Do It.',
          desc: 'Click through a workflow once while Airfall captures UIA controls and relative anchors.',
        },
        {
          title: 'Save a portable .airfall skill.',
          desc: 'Auto-cleans accidental double-clicks and stores variable inputs as parameters.',
        },
        {
          title: 'Replay anywhere — even moved windows.',
          desc: 'UIA selectors with relative-coordinate fallback hit the right button after resize.',
        },
      ],
    },
  };

  let curLearnMode: LearnMode = 'firewall';
  const simBtn = document.getElementById('sim-fix-btn') as HTMLButtonElement | null;
  let simTimers: number[] = [];

  function clearSimTimers(): void {
    for (const id of simTimers) window.clearTimeout(id);
    simTimers = [];
  }

  function resetLearnCard(mode: LearnMode): void {
    clearSimTimers();
    const copy = LEARN_COPY[mode];
    const wrong = document.getElementById('ld-wrong');
    const right = document.getElementById('ld-right');
    const badBadge = document.getElementById('ld-badge-bad');
    const goodBadge = document.getElementById('ld-badge-good');
    const ltPath = document.getElementById('lt-path');
    const status = document.getElementById('ld-status');
    const steps = [1, 2, 3].map((i) => document.getElementById(`lstep-${i}`));

    if (wrong) wrong.textContent = copy.leftBtn;
    if (right) right.textContent = copy.rightBtn;
    if (badBadge) badBadge.textContent = copy.badBadge;
    if (goodBadge) goodBadge.textContent = copy.goodBadge;
    if (status) status.textContent = copy.idleCaption;
    if (simBtn) {
      simBtn.textContent = copy.btn;
      simBtn.classList.remove('busy');
    }

    copy.steps.forEach((st, idx) => {
      const t = document.getElementById(`lstep-${idx + 1}-title`);
      const d = document.getElementById(`lstep-${idx + 1}-desc`);
      if (t) t.textContent = st.title;
      if (d) d.textContent = st.desc;
    });

    steps.forEach((s, idx) => {
      s?.classList.remove('is-active', 'is-done', 'is-final');
      const num = s?.querySelector<HTMLElement>('.step-num');
      if (num) num.textContent = String(idx + 1);
      const bar = s?.querySelector<HTMLElement>('.step-progress');
      if (bar) void bar.offsetWidth;
    });
    wrong?.classList.remove('missed');
    right?.classList.remove('locked');
    badBadge?.classList.remove('visible');
    goodBadge?.classList.remove('visible');
    ltPath?.classList.remove('animate');
  }

  document.querySelectorAll<HTMLButtonElement>('[data-learn-tab]').forEach((tab) => {
    tab.addEventListener('click', () => {
      const mode = tab.dataset.learnTab as LearnMode | undefined;
      if (!mode || !(mode in LEARN_COPY)) return;
      curLearnMode = mode;
      document.querySelectorAll<HTMLButtonElement>('[data-learn-tab]').forEach((b) => {
        const active = b === tab;
        b.classList.toggle('active', active);
        b.setAttribute('aria-selected', String(active));
      });
      resetLearnCard(mode);
    });
  });

  simBtn?.addEventListener('click', () => {
    resetLearnCard(curLearnMode);
    const copy = LEARN_COPY[curLearnMode];
    const wrong = document.getElementById('ld-wrong');
    const right = document.getElementById('ld-right');
    const badBadge = document.getElementById('ld-badge-bad');
    const goodBadge = document.getElementById('ld-badge-good');
    const ltPath = document.getElementById('lt-path');
    const status = document.getElementById('ld-status');
    const steps = [1, 2, 3].map((i) => document.getElementById(`lstep-${i}`));

    simBtn.textContent = 'Simulating...';
    simBtn.classList.add('busy');

    // Step 1 (0 - 2.0s)
    steps[0]?.classList.add('is-active');
    if (curLearnMode === 'firewall') wrong?.classList.add('missed');
    badBadge?.classList.add('visible');
    if (status) status.textContent = copy.stepCaptions[0];

    // Step 2 (2.0s - 4.0s)
    simTimers.push(
      window.setTimeout(() => {
        steps[0]?.classList.remove('is-active');
        steps[0]?.classList.add('is-done');
        const n1 = steps[0]?.querySelector<HTMLElement>('.step-num');
        if (n1) n1.textContent = '✓';

        steps[1]?.classList.add('is-active');
        ltPath?.classList.add('animate');
        if (status) status.textContent = copy.stepCaptions[1];
      }, 2000),
    );

    // Step 3 (4.0s - 6.2s)
    simTimers.push(
      window.setTimeout(() => {
        steps[1]?.classList.remove('is-active');
        steps[1]?.classList.add('is-done');
        const n2 = steps[1]?.querySelector<HTMLElement>('.step-num');
        if (n2) n2.textContent = '✓';

        steps[2]?.classList.add('is-active', 'is-final');
        right?.classList.add('locked');
        goodBadge?.classList.add('visible');
        if (status) status.textContent = copy.stepCaptions[2];
      }, 4000),
    );

    // Complete (~6.2s)
    simTimers.push(
      window.setTimeout(() => {
        steps[2]?.classList.remove('is-active', 'is-final');
        steps[2]?.classList.add('is-done');
        const n3 = steps[2]?.querySelector<HTMLElement>('.step-num');
        if (n3) n3.textContent = '✓';
        simBtn.textContent = 'Replay';
        simBtn.classList.remove('busy');
      }, 6200),
    );
  });

  // 3. 60s Free API Key Tabs
  document.querySelectorAll<HTMLButtonElement>('[data-gtab]').forEach((tab) => {
    tab.addEventListener('click', () => {
      const k = tab.dataset.gtab;
      if (!k) return;
      document.querySelectorAll('[data-gtab]').forEach((b) => b.classList.toggle('active', b === tab));
      document.querySelectorAll('.guide-panel').forEach((p) => p.classList.toggle('active', p.id === `gpanel-${k}`));
    });
  });

  // 4. Tactile Keycaps + Real Esc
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

  // 5. FAQ Accordion
  document.querySelectorAll<HTMLElement>('.faq-item .faq-q').forEach((btn) => {
    btn.addEventListener('click', () => {
      const item = btn.closest('.faq-item');
      if (!item) return;
      const opening = !item.classList.contains('open');
      document.querySelectorAll('.faq-item').forEach((x) => x.classList.remove('open'));
      if (opening) item.classList.add('open');
    });
  });

  // 6. Download Tabs & Copy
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

  // 7. Magnetic CTA Pull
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
