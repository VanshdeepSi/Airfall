// Suggested first requests for a connected model, separate from the recorded routines.
export function initStarters() {
  const topics = document.querySelector<HTMLElement>('.topics')!
  const buttons = topics.querySelectorAll('button')
  const text = document.getElementById('request-text')!
  const context = document.getElementById('request-context')!
  const copy = document.querySelector<HTMLButtonElement>('#copy-request')!
  const requests = [
    [text.textContent!, context.textContent!],
    ['Quiz me on these notes, one question at a time.', 'Open your class notes and choose a model that can read your screen.'],
    ['Which train gets me there before noon for the lowest fare?', 'Open the results page with departure times, arrival times and prices visible.'],
    ['Turn these meeting notes into a checklist with names and due dates.', 'Open your notes and check the assignments before you share the list.'],
  ]

  topics.hidden = false
  buttons.forEach((button, i) => {
    button.onclick = () => {
      buttons.forEach(b => b.setAttribute('aria-pressed', String(b === button)))
      text.textContent = requests[i][0]
      context.textContent = requests[i][1]
      copy.textContent = 'Copy request'
    }
  })

  if (!navigator.clipboard?.writeText) return
  copy.hidden = false
  copy.setAttribute('aria-live', 'polite')
  copy.onclick = async () => {
    const request = text.textContent!
    try {
      await navigator.clipboard.writeText(request)
      if (text.textContent === request) copy.textContent = 'Copied'
    } catch {
      if (text.textContent !== request) return
      const range = document.createRange()
      range.selectNodeContents(text)
      const selection = window.getSelection()
      selection?.removeAllRanges()
      selection?.addRange(range)
      copy.textContent = 'Select and copy the text above'
    }
  }
}
