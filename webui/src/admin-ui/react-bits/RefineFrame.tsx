import { useEffectEvent, useLayoutEffect, useRef, type ReactNode, type RefObject } from 'react'
import './RefineFrame.css'

interface Sim {
  key: string
  w: number
  h: number
  levels: HTMLCanvasElement[]
  glint: CanvasGradient | null
}

const LEVELS = [48, 32, 20, 12, 8, 5, 3, 2, 1];
const EDGE = 28;
const STRIPS = 14;

const build = (s: Sim, canvas: HTMLCanvasElement, img: HTMLImageElement, dpr: number) => {
  const rect = canvas.getBoundingClientRect();
  const W = Math.max(1, Math.round(rect.width * dpr));
  const H = Math.max(1, Math.round(rect.height * dpr));
  const key = `${img.currentSrc}|${W}x${H}`;
  if (s.key === key) return;
  s.key = key;
  s.w = W;
  s.h = H;
  canvas.width = W;
  canvas.height = H;
  const iw = img.naturalWidth;
  const ih = img.naturalHeight;
  const cover = Math.max(W / iw, H / ih);
  const sw = W / cover;
  const sh = H / cover;
  const sx = (iw - sw) / 2;
  const sy = (ih - sh) / 2;
  const glint = canvas.getContext('2d')?.createLinearGradient(0, 0, W, 0) ?? null;
  if (glint) {
    for (const [at, a] of [
      [0, 0],
      [0.08, 0.1],
      [0.2, 0.7],
      [0.32, 1],
      [0.68, 1],
      [0.8, 0.7],
      [0.92, 0.1],
      [1, 0]
    ]) {
      glint.addColorStop(at, `rgba(255, 255, 255, ${a})`);
    }
  }
  s.glint = glint;
  s.levels = LEVELS.map(block => {
    const b = block === 1 ? 1 : Math.max(2, Math.round(block * dpr));
    const full = document.createElement('canvas');
    full.width = W;
    full.height = H;
    const fc = full.getContext('2d');
    if (!fc) return full;
    if (b === 1) {
      fc.imageSmoothingEnabled = true;
      fc.imageSmoothingQuality = 'high';
      fc.drawImage(img, sx, sy, sw, sh, 0, 0, W, H);
      return full;
    }
    const small = document.createElement('canvas');
    small.width = Math.max(1, Math.round(W / b));
    small.height = Math.max(1, Math.round(H / b));
    const sc = small.getContext('2d');
    if (sc) {
      sc.imageSmoothingEnabled = true;
      sc.imageSmoothingQuality = 'high';
      sc.drawImage(img, sx, sy, sw, sh, 0, 0, small.width, small.height);
    }
    fc.imageSmoothingEnabled = false;
    fc.drawImage(small, 0, 0, W, H);
    return full;
  });
};

interface RefineFrameProps {
  image: RefObject<HTMLImageElement | null>
  onSettled: () => void
}

// Use the artwork already loaded by the gallery as the source for the upstream mosaic.
export default function RefineFrame({ image, onSettled }: RefineFrameProps): ReactNode {
  const canvasRef = useRef<HTMLCanvasElement>(null)
  const settled = useEffectEvent(onSettled)
  useLayoutEffect(() => {
    const source = image.current
    const canvas = canvasRef.current
    const context = canvas?.getContext('2d')
    if (!source || !canvas || !context) {
      settled()
      return
    }

    const sim: Sim = { key: '', w: 0, h: 0, levels: [], glint: null }
    let frame = 0
    let started: number | undefined

    function draw(now: number) {
      if (!source || !canvas || !context) return
      started ??= now
      const progress = Math.min(1, (now - started) / 520)
      const { width, height } = canvas.getBoundingClientRect()
      if (!width || !height || !source.naturalWidth || progress === 1) {
        settled()
        return
      }
      const resolution = Math.min(2, window.devicePixelRatio || 1, 1024 / Math.max(width, height))
      build(sim, canvas, source, resolution)
      const level = progress * (sim.levels.length - 1)
      const index = Math.floor(level)
      const fraction = level - index
      const next = sim.levels[index + 1]
      const edge = EDGE * resolution
      const front = fraction * (sim.h + edge) - edge / 2
      const top = Math.max(0, Math.floor(front - edge / 2))

      context.globalAlpha = 1
      context.drawImage(sim.levels[index], 0, 0)
      if (top > 0) context.drawImage(next, 0, 0, sim.w, top, 0, 0, sim.w, top)
      const stripHeight = edge / STRIPS
      for (let strip = 0; strip < STRIPS; strip += 1) {
        const y = front - edge / 2 + strip * stripHeight
        if (y + stripHeight <= 0 || y >= sim.h) continue
        const opacity = 1 - (strip + 0.5) / STRIPS
        context.globalAlpha = opacity * opacity * (3 - 2 * opacity)
        const from = Math.max(0, y)
        const height = Math.min(sim.h, y + stripHeight) - from
        if (height > 0) context.drawImage(next, 0, from, sim.w, height, 0, from, sim.w, height)
      }
      if (sim.glint && front > 0 && front < sim.h) {
        context.fillStyle = sim.glint
        context.globalAlpha = 0.12
        context.fillRect(0, front - 2 * resolution, sim.w, 4 * resolution)
      }
      canvas.dataset.painting ??= ''
      frame = requestAnimationFrame(draw)
    }

    const play = () => { frame = requestAnimationFrame(draw) }
    const abandon = () => settled()
    if (source.complete && source.naturalWidth) play()
    else if (source.complete && source.currentSrc) abandon()
    else {
      source.addEventListener('load', play, { once: true })
      source.addEventListener('error', abandon, { once: true })
    }
    return () => {
      cancelAnimationFrame(frame)
      source.removeEventListener('load', play)
      source.removeEventListener('error', abandon)
    }
  }, [image])

  return <canvas ref={canvasRef} className="refine-frame" aria-hidden="true" />
}
