// Keep real links to every full-size capture, even without JavaScript.
const tour = document.querySelector('.tour');
const slides = [...tour.querySelectorAll('figure')];
const tabs = [...tour.querySelectorAll('.tour-tabs button')];
const tabbar = tour.querySelector('.tour-tabs');
let current = 0;

function advance(index, focusTab = false) {
  current = (index + slides.length) % slides.length;
  slides.forEach((slide, i) => { slide.hidden = i !== current; });
  tabs.forEach((tab, i) => {
    const active = i === current;
    tab.setAttribute('aria-pressed', String(active));
    tab.tabIndex = active ? 0 : -1;
  });
  if (focusTab) tabs[current].focus();
}

tabbar.hidden = false;
tabs.forEach((tab, index) => {
  tab.addEventListener('click', () => advance(index));
  tab.addEventListener('keydown', event => {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    let next;
    if (event.key === 'ArrowRight') next = index + 1;
    else if (event.key === 'ArrowLeft') next = index - 1;
    else if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = slides.length - 1;
    else return;
    event.preventDefault();
    advance(next, true);
  });
});
advance(0);

// Open the requested path before the browser scrolls to it.
function reveal(hash, ensureVisible = false) {
  const target = document.getElementById(hash.slice(1));
  if (!target?.matches('details')) return;
  const wasClosed = !target.open;
  target.open = true;
  if (ensureVisible && wasClosed) {
    requestAnimationFrame(() => target.scrollIntoView({ block: 'start' }));
  }
}
for (const link of document.querySelectorAll('a[href^="#"]')) {
  link.addEventListener('click', () => reveal(link.hash));
}
window.addEventListener('hashchange', () => reveal(location.hash, true));
reveal(location.hash, true);

const copy = document.getElementById('copy');
const promptText = document.getElementById('prompt');
const feedback = document.getElementById('copy-status');
copy.hidden = false;
copy.addEventListener('click', async () => {
  try {
    await navigator.clipboard.writeText(promptText.textContent.trim());
    feedback.textContent = 'Prompt copied.';
  } catch {
    window.getSelection().selectAllChildren(promptText);
    feedback.textContent = 'Copy the selected text with your browser’s Copy command.';
  }
});

const themeToggle = document.getElementById('theme-toggle');
const darkQuery = window.matchMedia('(prefers-color-scheme: dark)');
const themeColor = document.querySelector('meta[name="theme-color"]');
const currentTheme = () => document.documentElement.dataset.theme
  || (darkQuery.matches ? 'dark' : 'light');

// Each figure keeps a light-app capture for the dark site and a dark-app
// capture for the light site. The <picture> media query handles no-JS page
// views; here we let an explicit theme choice win and keep the full-size link
// pointing at the capture on screen.
const screenshots = [...document.querySelectorAll('.prints figure')].map(figure => {
  const source = figure.querySelector('picture source');
  const link = figure.querySelector('a');
  const image = figure.querySelector('picture img');
  if (!source || !link || !image) return null;
  return {
    source,
    link,
    image,
    forDarkSite: image.dataset.darkSrcset || source.getAttribute('srcset'),
    forLightSite: image.dataset.lightSrcset || image.getAttribute('src'),
    linkDark: link.dataset.darkHref || link.getAttribute('href'),
    linkLight: link.dataset.lightHref || link.getAttribute('href'),
  };
}).filter(Boolean);

function applyScreenshotTheme(theme) {
  const dark = theme === 'dark';
  for (const shot of screenshots) {
    const file = dark ? shot.forDarkSite : shot.forLightSite;
    const href = dark ? shot.linkDark : shot.linkLight;
    if (!file) continue;
    shot.source.media = 'all';
    if (shot.source.getAttribute('srcset') !== file) shot.source.setAttribute('srcset', file);
    if (href && shot.link.getAttribute('href') !== href) shot.link.setAttribute('href', href);
  }
}

function describeTheme() {
  const dark = currentTheme() === 'dark';
  if (themeToggle) {
    themeToggle.textContent = dark ? 'Light' : 'Dark';
    themeToggle.setAttribute('aria-label', dark ? 'Switch to light theme' : 'Switch to dark theme');
  }
  themeColor?.setAttribute('content', dark ? '#1b1712' : '#f7f1e6');
  applyScreenshotTheme(dark ? 'dark' : 'light');
}

if (themeToggle) {
  themeToggle.hidden = false;
  themeToggle.addEventListener('click', () => {
    const next = currentTheme() === 'dark' ? 'light' : 'dark';
    document.documentElement.dataset.theme = next;
    try { localStorage.setItem('nujijushi-theme', next); } catch {}
    describeTheme();
  });
}
describeTheme();
darkQuery.addEventListener('change', describeTheme);

// On wide screens the split hero becomes a short pinned scene: while the
// page scrolls, the gallery on the right grows into the content width and
// slides down, taking over from the copy. Without JS, or with reduced motion,
// the same hero remains a normal, static two-column layout.
const heroStage = document.querySelector('.hero-stage');
if (heroStage) {
  const heroInner = heroStage.querySelector('.hero-stage-inner');
  const heroCopy = heroStage.querySelector('.hero-copy');
  const heroTour = heroStage.querySelector('.tour');
  const heroHint = heroStage.querySelector('.hero-hint');
  const wideHero = window.matchMedia('(min-width: 60.0625rem)');
  const calmHero = window.matchMedia('(prefers-reduced-motion: reduce)');
  const clamp = (value, min, max) => Math.min(max, Math.max(min, value));
  const mix = (from, to, amount) => from + (to - from) * amount;
  let heroState = null;
  let heroDocTop = null;
  let heroFrame = 0;
  let resizeFrame = 0;

  function clearHeroStyles() {
    heroStage.classList.remove('hero-stage--motion');
    heroStage.style.removeProperty('height');
    heroTour.style.removeProperty('width');
    heroTour.style.removeProperty('top');
    heroTour.style.removeProperty('right');
    heroCopy.style.removeProperty('left');
    heroCopy.style.removeProperty('top');
    heroCopy.style.removeProperty('width');
    heroCopy.style.removeProperty('transform');
    heroCopy.style.removeProperty('opacity');
    heroCopy.style.removeProperty('pointer-events');
    heroCopy.inert = false;
    heroHint?.style.removeProperty('opacity');
    document.documentElement.style.removeProperty('--header-h');
    heroState = null;
  }

  function paintHero() {
    heroFrame = 0;
    if (!heroState) return;
    const progress = clamp(
      (window.scrollY - (heroDocTop - heroState.headerH)) / heroState.travel,
      0,
      1,
    );
    const eased = progress * progress * (3 - 2 * progress);
    heroTour.style.width = mix(heroState.startW, heroState.targetW, eased).toFixed(2) + 'px';
    heroTour.style.top = mix(heroState.startTop, heroState.finalTop, eased).toFixed(2) + 'px';
    heroTour.style.right = mix(0, heroState.rightEnd, eased).toFixed(2) + 'px';

    const copyShift = Math.min(heroState.pinH * 0.12, 120) * eased;
    heroCopy.style.transform = `translate3d(0, ${(-copyShift).toFixed(2)}px, 0)`;
    heroCopy.style.opacity = clamp(1 - progress * 5, 0, 1).toFixed(3);
    const hiddenCopy = progress >= 0.2;
    if (hiddenCopy !== heroState.copyInert) {
      heroCopy.inert = hiddenCopy;
      heroState.copyInert = hiddenCopy;
    }
    heroCopy.style.pointerEvents = hiddenCopy ? 'none' : '';
    if (heroHint) heroHint.style.opacity = clamp(1 - progress * 8, 0, 1).toFixed(3);
  }

  function applyHeroGeometry() {
    const header = document.querySelector('.top');
    const headerH = header ? header.getBoundingClientRect().height : 0;
    const pinH = window.innerHeight - headerH;
    const wrapW = heroInner.clientWidth;
    const gap = parseFloat(getComputedStyle(heroInner).columnGap) || 0;
    const startW = Math.max(1, (wrapW - gap) * 0.53);
    const copyW = Math.max(1, (wrapW - gap) * 0.47);
    const startTop = clamp(pinH * 0.05, 20, 56);
    const travel = clamp(pinH * 0.74, 320, 820);

    heroStage.classList.add('hero-stage--motion');
    document.documentElement.style.setProperty('--header-h', headerH + 'px');
    heroStage.style.height = (pinH + travel) + 'px';
    heroTour.style.width = startW + 'px';
    heroTour.style.top = startTop + 'px';
    heroTour.style.right = '0px';
    heroCopy.style.left = '0px';
    heroCopy.style.width = copyW + 'px';
    heroCopy.style.top = '0px';
    heroCopy.style.transform = 'translate3d(0, 0, 0)';
    heroCopy.style.opacity = '1';
    heroCopy.inert = false;

    const startTourH = heroTour.offsetHeight;
    const copyH = heroCopy.offsetHeight;
    const copyTop = startTop + Math.max(0, (startTourH - copyH) / 2);
    heroCopy.style.top = copyTop + 'px';
    const visibleImage = heroTour.querySelector('figure:not([hidden]) img')
      || heroTour.querySelector('.prints img');
    const slope = visibleImage && visibleImage.offsetWidth
      ? visibleImage.offsetHeight / visibleImage.offsetWidth
      : 0.625;
    const shiftDown = clamp(pinH * 0.075, 28, 72);
    const finalTop = startTop + shiftDown;
    const targetW = clamp(
      startW + Math.max(0, pinH - finalTop - 18 - startTourH) / slope,
      startW,
      wrapW,
    );
    heroState = {
      headerH,
      pinH,
      travel,
      startTop,
      finalTop,
      startW,
      targetW,
      rightEnd: (wrapW - targetW) / 2,
      copyInert: false,
    };
    paintHero();
  }

  function setupHero() {
    if (heroFrame) {
      cancelAnimationFrame(heroFrame);
      heroFrame = 0;
    }
    const header = document.querySelector('.top');
    const headerH = header ? header.getBoundingClientRect().height : 0;
    const canPin = wideHero.matches && !calmHero.matches && (window.innerHeight - headerH) >= 640;
    if (!canPin) {
      clearHeroStyles();
      return;
    }
    if (heroDocTop === null) {
      if (heroStage.classList.contains('hero-stage--motion')) clearHeroStyles();
      heroDocTop = heroStage.getBoundingClientRect().top + window.scrollY;
    }
    applyHeroGeometry();
  }

  window.addEventListener('scroll', () => {
    if (!heroState || heroFrame) return;
    heroFrame = requestAnimationFrame(paintHero);
  }, { passive: true });
  window.addEventListener('resize', () => {
    if (resizeFrame) return;
    resizeFrame = requestAnimationFrame(() => {
      resizeFrame = 0;
      setupHero();
    });
  });
  wideHero.addEventListener('change', setupHero);
  calmHero.addEventListener('change', setupHero);
  setupHero();
  if (document.fonts) document.fonts.ready.then(setupHero);
}
