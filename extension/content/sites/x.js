/* X / Twitter adapter — legacy and the rebuilt (XDS) web app.
 *
 * Legacy timelines render posts as `article[data-testid="tweet"]`; the post's
 * own permalink is the anchor wrapping <time>. Quoted and retweeted posts also
 * expose /status/ anchors further down, so a plain `querySelector` would clip
 * the wrong post.
 *
 * The rebuilt web app (rolled out November 2026, <html data-app-version=…>) has
 * no data-testid hooks. Posts are still <article>, but:
 *   - a timeline row is `div[role="link"][data-href="/<handle>/status/<id>"]`
 *     wrapped around the article, and that wrapper is the post's own link;
 *   - the focal post on a status page has no wrapper and no <time>; its
 *     permalink is a plain anchor with the timestamp as its text;
 *   - quoted posts are nested <article> elements, and a card link to another
 *     status can appear before the timestamp, so "first /status/ anchor" is
 *     wrong for the focal post. Match the page's own status id instead;
 *   - the action bar is still [role="group"], but video posts put a seek-bar
 *     group first; the engagement group has [data-engagement-action] children.
 *
 * The toggle goes into the action bar because that is the one container X
 * reliably keeps per post. When a row is recycled the engine's observer
 * re-injects and repaints from storage, which is why clipped state is keyed by
 * status id and never stored on the DOM.
 */
(function () {
  "use strict";

  const X_HOSTS =
    /(^|\.)(x|twitter)\.com$|(^|\.)(fxtwitter|vxtwitter|fixupx|fixvx)\.com$|(^|\.)nitter\.[a-z.]+$|(^|\.)xcancel\.com$/;
  const QUOTE = '[data-testid="quoteTweet"], [data-slot="embedded-tweet-frame"]';
  const ENGAGEMENT =
    "[data-engagement-action], [data-testid='like'], [data-testid='reply'], [data-testid='retweet']";

  window.NJS = window.NJS || {};
  window.NJS.register({
    id: "x",
    match: (location) => X_HOSTS.test(location.hostname),
    scan(root, here) {
      const page = pageStatus(here);
      const items = [];
      for (const article of topLevelArticles(root)) {
        const located = locate(article, page);
        if (!located) continue;
        const slot = actionBar(article);
        items.push({
          key: located.link.key,
          url: located.link.url,
          source: "x",
          label: located.link.label,
          el: located.row,
          slot: slot || article,
          actionRow: !!slot,
        });
      }
      return items;
    },
  });

  window.NJS.displayedXStatus = function () {
    const here = pageStatus(location.href);
    if (!here) return null;
    for (const article of topLevelArticles(document)) {
      const located = locate(article, here);
      // The page can be /i/web/status/<id>; that has no handle for a watch.
      if (located?.link.key === here.key && located.link.label !== "@i") {
        return located.link.url;
      }
    }
    return null;
  };

  // ------------------------------------------------------------------ helpers

  function topLevelArticles(root) {
    return [...root.querySelectorAll("article")].filter(
      (article) => !article.parentElement?.closest("article"),
    );
  }

  function pageStatus(href) {
    const canonical = window.NJS.canonical;
    if (!canonical || !href) return null;
    const raw = typeof href === "string" ? href : href.href;
    const link = raw ? canonical.canonicalize(raw) : null;
    return link?.source === "x" ? link : null;
  }

  /** Map a relative or absolute href to the canonical X post link, if it is one. */
  function describe(raw) {
    if (typeof raw !== "string" || !/\/status(?:es)?\//.test(raw)) return null;
    let absolute;
    try {
      absolute = new URL(raw, location.href).href;
    } catch {
      return null;
    }
    return pageStatus(absolute);
  }

  /** Status anchors that belong to this article, not to a quoted post inside it. */
  function statusAnchors(article) {
    const anchors = [];
    for (const anchor of article.querySelectorAll('a[href*="/status/"]')) {
      if (anchor.closest("article") !== article) continue;
      if (anchor.closest(QUOTE)) continue;
      anchors.push(anchor);
    }
    return anchors;
  }

  /**
   * The action bar to append the toggle to. Legacy uses data-testid buttons;
   * the rebuilt app uses [data-engagement-action]. Compact layouts can render
   * the engagement row without a [role="group"], so the actions' closest common
   * ancestor is the last fallback. Never pick a media seek bar just because it
   * is a group, and return null when no engagement row was identified.
   */
  function actionBar(article) {
    for (const group of article.querySelectorAll('[role="group"]')) {
      if (group.closest("article") !== article) continue;
      if (group.closest(QUOTE)) continue;
      if (group.querySelector(ENGAGEMENT)) return group;
    }
    const actions = [];
    for (const action of article.querySelectorAll(ENGAGEMENT)) {
      if (action.closest("article") !== article) continue;
      if (action.closest(QUOTE)) continue;
      actions.push(action);
    }
    // Actions can sit at different depths (reply/like in the row, bookmark and
    // share in a nested group), so the row is their closest common ancestor.
    let row = actions[0]?.parentElement || null;
    while (row && row !== article) {
      if (actions.every((action) => row.contains(action))) return row;
      row = row.parentElement;
    }
    return null;
  }

  /**
   * Resolve { link, row } for one article.
   *
   * `row` is the element that should carry the clipped edge: the clickable
   * data-href wrapper on the rebuilt app, the article itself elsewhere.
   */
  function locate(article, page) {
    const wrapper = article.closest("[data-href]");
    const wrapped = wrapper ? describe(wrapper.getAttribute("data-href")) : null;
    const row = wrapped ? wrapper : article;

    // Legacy: the anchor that wraps <time> is the article's own permalink.
    for (const anchor of statusAnchors(article)) {
      if (!anchor.querySelector("time")) continue;
      const found = describe(anchor.getAttribute("href"));
      if (found) return { link: found, row };
    }

    // Rebuilt app timeline: the wrapper carries the post id.
    if (wrapped) return { link: wrapped, row };

    // Focal post on a status page: it has no wrapper and X may put a card link
    // to another status before the timestamp. Match the page's own id.
    if (page) {
      for (const anchor of statusAnchors(article)) {
        const found = describe(anchor.getAttribute("href"));
        if (found?.key === page.key) return { link: found, row };
      }
      // Never guess a different status for the displayed post.
      return null;
    }

    // Other layouts: fall back to the first anchor that names a post.
    for (const anchor of statusAnchors(article)) {
      const found = describe(anchor.getAttribute("href"));
      if (found) return { link: found, row };
    }
    return null;
  }
})();
