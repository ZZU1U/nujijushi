import { useSyncExternalStore } from 'react'

const thumbnailsOnlyKey = 'nujijushi.thumbnails-only'
const gridDensityKey = 'nujijushi.grid-density'
const preferenceEvent = 'nujijushi-preferences-changed'

export type GridDensity = 'compact' | 'standard' | 'large'
const defaultGridDensity: GridDensity = 'standard'

function readThumbnailsOnly() {
  return localStorage.getItem(thumbnailsOnlyKey) === 'true'
}

function readGridDensity(): GridDensity {
  const value = localStorage.getItem(gridDensityKey)
  return value === 'compact' || value === 'standard' || value === 'large' ? value : defaultGridDensity
}

function subscribe(listener: () => void) {
  const notify = () => listener()
  window.addEventListener('storage', notify)
  window.addEventListener(preferenceEvent, notify)
  return () => {
    window.removeEventListener('storage', notify)
    window.removeEventListener(preferenceEvent, notify)
  }
}

export function useThumbnailsOnly() {
  const enabled = useSyncExternalStore(subscribe, readThumbnailsOnly, () => false)
  function setEnabled(next: boolean) {
    localStorage.setItem(thumbnailsOnlyKey, String(next))
    window.dispatchEvent(new Event(preferenceEvent))
  }
  return [enabled, setEnabled] as const
}

export function useGridDensity() {
  const density = useSyncExternalStore(subscribe, readGridDensity, () => defaultGridDensity)
  function setDensity(next: GridDensity) {
    localStorage.setItem(gridDensityKey, next)
    window.dispatchEvent(new Event(preferenceEvent))
  }
  return [density, setDensity] as const
}
