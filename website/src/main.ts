import '@fontsource-variable/instrument-sans'
import '@fontsource/instrument-serif/latin-italic.css'
import './styles/studio.css'
import './styles/airfall.css'
import { initModeSandbox } from './modules/modeSandbox'
import { initVoiceAndClosing } from './modules/voiceAndClosing'
import { initFeatures } from './modules/features'
import { renderSilk } from './modules/silk'
import { initFilm } from './modules/film'
import { initStarters } from './modules/starters'
import { initMotion } from './modules/motion'

initFilm()
initStarters()
initModeSandbox()
initVoiceAndClosing()
initFeatures()
renderSilk(document.querySelector<HTMLCanvasElement>('#silk')!)
initMotion()
