// Draw the large folds once per resize. Scroll only changes the canvas transform.
export function renderSilk(canvas: HTMLCanvasElement) {
  const ctx = canvas.getContext('2d')
  if (!ctx) return
  const draw = () => {
    const scale = Math.min(window.devicePixelRatio, 2)
    const w = canvas.clientWidth
    const h = canvas.clientHeight
    canvas.width = w * scale
    canvas.height = h * scale
    ctx.scale(scale, scale)
    const mobile = w < 750
    const fold = (flip: boolean, offset: number, depth: number, hue: number) => {
      ctx.save()
      if (flip) {
        ctx.translate(w, 0)
        ctx.scale(-1, 1)
      }
      const rise = mobile ? .16 : 0
      const gradient = ctx.createLinearGradient(0, h * .38, w * .73, h * .98)
      gradient.addColorStop(0, 'hsl(' + hue + ', 46%, 43%)')
      gradient.addColorStop(.19, '#b7f2dd')
      gradient.addColorStop(.47, '#4fa9a1')
      gradient.addColorStop(.84, '#1c465a')
      gradient.addColorStop(1, '#10252e00')
      ctx.globalCompositeOperation = 'screen'
      ctx.strokeStyle = gradient
      const n = 400
      ctx.lineWidth = h * .0016
      for (let i=0; i<n; i++) {
        const t=i/n
        const ridge = Math.pow(Math.sin(Math.PI * t),3)
        const shimmer = .85 + .15*Math.cos(173*t)
        ctx.globalAlpha = depth*shimmer*(.07 + .34*ridge + .34*Math.exp(-80*(t-.83)**2))
        ctx.beginPath()
        ctx.moveTo(-w*.13, h*(offset + rise + t*.65))
        ctx.bezierCurveTo(
          w*(.21 - t*.07), h*(offset + rise - .31 + t*.85),
          w*(.08 + t*.34), h*(1.08 - t*.52),
          w*(.55 + t*.19), h*(.84 + t*.07 + .12*Math.sin(t*5.4))
        )
        ctx.bezierCurveTo(w*.8,h*(.81+t*.25),w*.83,h*.99,w*1.2,h*.88)
        ctx.stroke()
      }
      ctx.restore()
    }
    fold(false,.22,.25,190)
    fold(true,.16,.31,215)
    fold(false,.36,.8,193)
    fold(true,.29,.74,170)
    fold(false,.51,.66,164)
    let seed=317
    const next=()=> (seed=seed*16807%2147483647)/2147483647
    for(let i=0;i<w*h/570;i++) {
      ctx.fillStyle='rgba(201,241,236,'+(next()**4*.43)+')'
      ctx.fillRect(next()*w,next()*h,next()*1.4+.3,1)
    }
  }
  let frame = 0
  new ResizeObserver(() => {
    cancelAnimationFrame(frame)
    frame = requestAnimationFrame(draw)
  }).observe(canvas)
}
