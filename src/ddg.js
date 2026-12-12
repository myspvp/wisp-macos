// Hides DuckDuckGo's "get our browser" boxes and feedback button. Runs on every page, acts only on theirs.
if (location.hostname === 'duckduckgo.com') addEventListener('DOMContentLoaded', () => {
  // By their names. A constructed stylesheet is not blocked by the page's CSP.
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('[data-testid=serp-popover-promo], .js-side-menu-promo, [data-testid=floating-feedback-prompt] { display: none !important }');
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];

  // By what they say, for when the names change.
  // shortcut: a redesign that also changes this wording gets through; add the new words here.
  const words = /Tarayıcımız|Tarayıcıyı indir|Geri Bildirim Paylaş|Try our browser|Download (our )?browser|Share Feedback/i;
  const sweep = () => {
    for (const button of document.querySelectorAll('button, a')) {
      if (!words.test(button.textContent)) continue;
      // Only a small floating box is hidden: never results in the page flow, the search bar or a whole menu.
      let box = null;
      for (let e = button; e && e !== document.body; e = e.parentElement) {
        if (e.querySelector('input, textarea') || e.querySelectorAll('a, button').length > 4) break;
        const { position } = getComputedStyle(e);
        if ((position === 'fixed' || position === 'absolute') && e.offsetWidth * e.offsetHeight < innerWidth * innerHeight / 2) box = e;
      }
      box?.style.setProperty('display', 'none', 'important');
    }
  };
  let due = 0;
  new MutationObserver(() => due ||= setTimeout(() => { due = 0; sweep(); }, 200)).observe(document.body, { childList: true, subtree: true });
  sweep();
});
