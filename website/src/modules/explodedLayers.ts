import gsap from 'gsap';

export function initExplodedLayers(): void {
  const reduced = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ?? false;
  const layer1 = document.getElementById('iso-layer-1');
  const layer2 = document.getElementById('iso-layer-2');
  const layer3 = document.getElementById('iso-layer-3');
  const dpiTag = document.getElementById('iso-dpi-tag');
  const notes = [...document.querySelectorAll<HTMLElement>('.layer-note')];

  if (!reduced && layer1 && layer2 && layer3) {
    const mm = gsap.matchMedia();
    mm.add('(min-width: 900px)', () => {
      const tl = gsap.timeline({
        scrollTrigger: {
          trigger: '#how-it-works',
          start: 'top 68%',
          end: 'bottom 45%',
          scrub: 0.7,
          onUpdate: (self) => {
            const p = self.progress;
            const active = p < 0.34 ? '1' : p < 0.67 ? '2' : '3';
            notes.forEach((n) => n.classList.toggle('active', n.dataset.layerNote === active));
          },
        },
      });
      tl.to(layer1, { y: 46, ease: 'none' }, 0)
        .to(layer2, { y: -8, z: 54, ease: 'none' }, 0)
        .to(layer3, { y: -62, z: 112, ease: 'none' }, 0);
      return () => tl.kill();
    });
  }

  document.querySelectorAll<HTMLButtonElement>('[data-iso-dpi]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const scale = btn.dataset.isoDpi;
      if (!scale) return;
      document.querySelectorAll('[data-iso-dpi]').forEach((b) => b.classList.toggle('active', b === btn));
      if (dpiTag) dpiTag.textContent = `${scale} DPI`;
    });
  });
}
