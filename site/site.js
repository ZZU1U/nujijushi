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
