import gsap from 'gsap';
import { ScrollTrigger } from 'gsap/ScrollTrigger';
import './styles/airfall.css';
import { initWaveformCrown } from './modules/waveformCrown';
import { initHeroBackdrop } from './modules/heroBackdrop';
import { initHeroDesktop } from './modules/heroDesktop';
import { initExplodedLayers } from './modules/explodedLayers';
import { initModeSandbox } from './modules/modeSandbox';
import { initVoiceAndClosing } from './modules/voiceAndClosing';

gsap.registerPlugin(ScrollTrigger);

initWaveformCrown();
initHeroBackdrop();
initHeroDesktop();
initExplodedLayers();
initModeSandbox();
initVoiceAndClosing();

window.addEventListener('load', () => {
  ScrollTrigger.refresh();
});
