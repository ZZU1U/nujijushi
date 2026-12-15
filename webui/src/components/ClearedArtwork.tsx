import './ClearedArtwork.css'

/**
 * Replacement art for a rejected post whose media was cleared. It fills the
 * thumbnail or gallery slot on purpose instead of looking like a missing image.
 */
export function ClearedArtwork({ detail = false }: { detail?: boolean }) {
  return <div className={'cleared-artwork' + (detail ? ' cleared-artwork-detail' : '')} data-cleared-artwork="">
    <svg className="cleared-artwork-art" viewBox="0 0 160 120" fill="none" aria-hidden="true" focusable="false">
      <rect x="18" y="18" width="124" height="84" rx="14"
        stroke="var(--line)" strokeWidth="1.5" strokeDasharray="4 6" />
      <path d="M40 33.5l1.6 3.9 3.9 1.6-3.9 1.6-1.6 3.9-1.6-3.9-3.9-1.6 3.9-1.6Z"
        fill="var(--accent)" opacity=".65" />
      <path d="M124 76l1.2 2.8 2.8 1.2-2.8 1.2-1.2 2.8-1.2-2.8-2.8-1.2 2.8-1.2Z"
        fill="var(--accent)" opacity=".45" />
      <ellipse cx="80" cy="98" rx="28" ry="4.5" fill="var(--line)" opacity=".55" />
      <path d="M58 92V58c0-14 10-26 22-26s22 12 22 26v34l-11-5-11 5-11-5-11 5Z"
        fill="var(--panel-2)" stroke="var(--accent)" strokeWidth="2.2" strokeLinejoin="round" />
      <path d="M68.5 57c2.2-2.6 5.3-2.6 7.5 0M84 57c2.2-2.6 5.3-2.6 7.5 0"
        stroke="var(--text)" strokeWidth="1.8" strokeLinecap="round" />
      <path d="M77 64c1.8 1.7 4.2 1.7 6 0"
        stroke="var(--text)" strokeWidth="1.6" strokeLinecap="round" />
      <circle cx="66" cy="63" r="2.7" fill="var(--accent)" opacity=".25" />
      <circle cx="94" cy="63" r="2.7" fill="var(--accent)" opacity=".25" />
    </svg>
    <strong>{detail ? 'This artwork was cleared' : 'Artwork cleared'}</strong>
    {detail && <p>This post was rejected and its artwork is no longer kept in the archive. Re-import it from the source if you need it again.</p>}
  </div>
}
