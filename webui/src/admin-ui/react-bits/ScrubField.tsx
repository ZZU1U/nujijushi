import { useEffect, useId, useRef, useState, type PointerEvent } from 'react'
import { animate, motion, useMotionTemplate, useMotionValue, useTransform } from 'motion/react'
import './ScrubField.css'

interface ScrubFieldProps {
  label: string
  name: string
  value: string
  min: number
  max: number
  disabled?: boolean
  onChange: (value: string) => void
}

interface Drag {
  pointer: number
  x: number
  initial: number
  draft: string
  moved: boolean
}

// Keep the upstream elastic track and drag feedback around a native number input.
export default function ScrubField({ label, name, value, min, max, disabled, onChange }: ScrubFieldProps) {
  const id = useId()
  const drag = useRef<Drag>(null)
  const suppressClick = useRef(false)
  const [dragging, setDragging] = useState(false)
  const bounded = (number: number) => Math.min(max, Math.max(min, number))
  const numeric = value !== '' && Number.isFinite(Number(value)) ? Number(value) : min
  const display = useMotionValue(bounded(numeric))
  const fill = useTransform(display, (number) => (bounded(number) - min) / (max - min))
  const lean = useTransform(display, (number) => Math.sign(number - bounded(number)) *
    Math.min(4, Math.abs(number - bounded(number)) / 2))
  const fillTransform = useMotionTemplate`scaleX(${fill})`
  const chipTransform = useMotionTemplate`translateX(${lean}px)`

  useEffect(() => {
    if (!drag.current && !display.isAnimating()) display.jump(Math.min(max, Math.max(min, numeric)))
  }, [display, numeric, min, max])

  function start(event: PointerEvent<HTMLLabelElement>) {
    if (disabled || event.button !== 0 || drag.current) return
    event.preventDefault()
    display.stop()
    suppressClick.current = false
    drag.current = {
      pointer: event.pointerId, x: event.clientX, initial: bounded(Math.round(numeric)), draft: value, moved: false,
    }
    event.currentTarget.setPointerCapture(event.pointerId)
  }

  function move(event: PointerEvent<HTMLLabelElement>) {
    const current = drag.current
    if (!current || current.pointer !== event.pointerId) return
    const distance = event.clientX - current.x
    if (!current.moved && Math.abs(distance) < 4) return
    if (!current.moved) {
      current.moved = true
      suppressClick.current = true
      setDragging(true)
    }
    const target = current.initial + Math.round(distance / 2)
    const next = bounded(target)
    const excess = target - next
    display.set(next + Math.sign(excess) * 8 * Math.log1p(Math.abs(excess) / 8))
    onChange(String(next))
  }

  function finish(event: PointerEvent<HTMLLabelElement>, cancelled = false) {
    const current = drag.current
    if (!current || current.pointer !== event.pointerId) return
    drag.current = null
    if (!current.moved) return
    if (cancelled) onChange(current.draft)
    setDragging(false)
    const target = cancelled ? current.initial : bounded(display.get())
    if (target !== display.get()) animate(display, target, { type: 'spring', duration: 0.3, bounce: 0 })
  }

  return <motion.div className="scrub-field" data-dragging={dragging} data-disabled={Boolean(disabled)}
    style={{ transform: chipTransform }}>
    <span className="scrub-field__track" aria-hidden="true">
      <motion.span className="scrub-field__fill" style={{ transform: fillTransform }} />
    </span>
    <label htmlFor={id} className="scrub-field__handle" title="Drag to adjust JPEG quality"
      onPointerDown={start} onPointerMove={move} onPointerUp={finish}
      onPointerCancel={(event) => finish(event, true)} onLostPointerCapture={finish}
      onClick={(event) => { if (suppressClick.current) event.preventDefault() }}>{label}</label>
    <input id={id} name={name} className="scrub-field__input" type="number" min={min} max={max} step={1}
      required={!disabled} disabled={disabled} value={value} onChange={(event) => {
        display.stop()
        onChange(event.target.value)
      }} />
  </motion.div>
}
