type Preview = {
  title: string
  steps: string[]
  render: (step: number) => string
}
const row = (id: string, text: string, selected = false) =>
  '<div class="row' + (selected ? ' selected' : '') + '"><b>' + id + '</b>' + text + '</div>'
const status = (message: string, done = false) =>
  '<small class="' + (done ? 'done' : '') + '">' + message + '</small>'

// All preview states are local. No screen, microphone or filesystem access.
const demos: Preview[] = [
  {
    title: 'Point, Lasso & Speak',
    steps: ['Lasso the date', 'Point to Calendar', 'Add event'],
    render: n => row('A', 'Design review · Fri 10:30', n === 1 || n === 2)
      + row('B', n === 3 ? 'Calendar · Design review added' : 'Calendar · Friday', n >= 2)
      + status(['Select the date in your notes.', 'Now choose where it goes.', '“Put this on my calendar.”', 'Event added to Friday at 10:30.'][n], n === 3)
  },
  {
    title: 'Memory / Weekly report',
    steps: ['Replay skill'],
    render: n => row(n ? '✓' : '01', 'Focus report window') + row(n ? '✓' : '02', 'Insert the week number')
      + row(n ? '✓' : '03', 'Select Export') + status(n ? 'Compiled skill · 0 tokens' : 'Saved locally · 3 steps', !!n)
  },
  {
    title: 'Rewind / 2 changes',
    steps: ['Rewind one step', 'Rewind one more'],
    render: n => row('01', n === 2 ? 'Draft.txt' : 'Review.txt', n === 2)
      + row('02', n ? 'Notes.txt' : 'Archive / Notes.txt', n === 1)
      + status(['Renamed a draft and moved a note.', 'Move undone. One change remains.', 'Both files restored.'][n], n > 0)
  },
  {
    title: 'X-Ray / Guide',
    steps: ['Translate to English', 'Click Export', 'Click Save'],
    render: n => row('01', n ? 'Export' : 'Exporter', n === 1) + row('02', n ? 'Save' : 'Enregistrer', n === 2)
      + status(['Two French controls detected.', '1/2 · Click Export', '2/2 · Click Save', 'Guide complete.'][n], n > 0)
  },
  {
    title: 'Ghost / Background window',
    steps: ['Start Ghost', 'Stop Ghost'],
    render: n => row('↖', 'Your window · Writing notes') + row('▣', n === 1 ? 'Ghost · Filling row 4 of 12' : 'Background · Expenses', n === 1)
      + status(['The pointer stays in your notes.', 'Preview running. You can keep typing.', 'Ghost stopped. Completed edits remain.'][n], n > 0)
  },
]
export function initFeatures() {
  const buttons = document.querySelectorAll<HTMLButtonElement>('[data-demo]')
  const display = document.getElementById('example')!
  const run = document.getElementById('run-demo')!
  const title = document.getElementById('demo-title')!
  let index = 0
  let step = 0
  function render() {
    const demo = demos[index]
    title.textContent = demo.title
    document.getElementById('demo-number')!.textContent = '0' + (index + 1) + ' / 05'
    display.innerHTML = demo.render(step)
    run.textContent = demo.steps[step] || 'Replay preview'
    buttons.forEach((btn, i) => btn.setAttribute('aria-pressed',String(i === index)))
  }
  buttons.forEach((button,i) => button.onclick = () => {
    index = i
    step = 0
    render()
  })
  run.onclick = () => {
    step = (step + 1) % (demos[index].steps.length + 1)
    render()
  }
  document.getElementById('reset-demo')!.onclick = () => {
    step = 0
    render()
  }
  render()
}
