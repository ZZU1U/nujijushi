import { useState } from 'react'
import { SelectField, TextField } from '../components/FormFields'
import ScrubField from './react-bits/ScrubField'
import { useDesktopMotion } from './useDesktopMotion'

export function CompressionOptions({ merge = false }: { merge?: boolean }) {
  const [mode, setMode] = useState(merge ? 'lossless' : 'fit')
  const [quality, setQuality] = useState('85')
  const desktopMotion = useDesktopMotion()
  const exactQuality = mode === 'quality'
  return <div>
    <label>{merge ? 'Output' : 'Mode'}
      <SelectField name="output" value={mode} onChange={(event) => setMode(event.target.value)}>
        {merge && <option value="lossless">Lossless PNG</option>}
        <option value="fit">Fit to Telegram</option>
        <option value="quality">Use exact JPEG quality</option>
      </SelectField>
    </label>
    <div data-jpeg-quality="" hidden={!exactQuality}>
      {desktopMotion
        ? <ScrubField label="JPEG quality" name="quality" value={quality} onChange={setQuality} min={1} max={100}
          disabled={!exactQuality} />
        : <label>JPEG quality
          <TextField name="quality" type="number" value={quality} onChange={(event) => setQuality(event.target.value)}
            min="1" max="100" disabled={!exactQuality} required={exactQuality} />
        </label>}
    </div>
    <p className="hint">Fit to Telegram adjusts quality or size automatically and may add borders. JPEG fills transparency with white.</p>
  </div>
}
