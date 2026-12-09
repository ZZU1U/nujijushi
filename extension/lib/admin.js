/* Admin connection validation and source URL rules shared by the panel and worker. */
(function (root) {
  "use strict";

  const DEFAULT_SERVER = "http://127.0.0.1:8788";
  const { canonicalize } = root.NJS.canonical;
  const postHosts = {
    x: /^(?:[\w-]+\.)*(?:x|twitter)\.com$/,
    pixiv: /^(?:www\.)?pixiv\.net$/,
    rednote: /^(?:www\.)?(?:rednote|xiaohongshu)\.com$/,
    fanbox: /^(?:[a-z0-9_-]+\.)?fanbox\.cc$/,
    patreon: /^(?:www\.)?patreon\.com$/,
  };

  // Patreon reserves these path segments for pages that are not creators.
  const PATREON_RESERVED = new Set([
    "api", "about", "auth", "c", "cw", "collection", "create", "explore", "home",
    "join", "login", "logout", "messages", "posts", "privacy", "profile", "search",
    "settings", "signup", "terms", "user",
  ]);

  function parseUrl(raw) {
    if (typeof raw !== "string" || raw.length > 8192) return null;
    try {
      const url = new URL(raw);
      return /^https?:$/.test(url.protocol) && !url.username && !url.password ? url : null;
    } catch {
      return null;
    }
  }

  function serverAddress(raw) {
    if (typeof raw !== "string") return null;
    const address = raw.trim();
    // Allow the host and path as copied from the browser address bar.
    const bare = /^[a-z0-9-]+(?:\.[a-z0-9-]+)+(?::\d+)?(?:\/|$)/i.test(address);
    const url = parseUrl(bare ? "https://" + address : address);
    if (!url || url.search || url.hash ||
      (url.protocol === "http:" && !["127.0.0.1", "localhost", "[::1]"].includes(url.hostname))) {
      return null;
    }
    return {
      base: url.origin + url.pathname.replace(/\/+$/, ""),
      permission: `${url.protocol}//${url.hostname}/*`,
    };
  }

  function postPage(raw) {
    const url = parseUrl(raw);
    return !!url && !url.port && Object.values(postHosts).some((hosts) => hosts.test(url.hostname));
  }

  function pagePost(raw, page) {
    const url = parseUrl(raw);
    if (!url || url.port || !postPage(page)) return null;
    const link = canonicalize(url.href);
    if (!link || !postHosts[link.source]?.test(url.hostname)
      || !postHosts[link.source].test(new URL(page).hostname)) return null;
    return link;
  }

  /** A positive Patreon u64 id, normalised the way the server stores it. */
  function patreonId(raw) {
    if (typeof raw !== "string" || !/^\d+$/.test(raw)) return null;
    const id = raw.replace(/^0+(?=\d)/, "");
    if (id === "0" || id.length > 20) return null;
    try {
      const value = BigInt(id);
      return value <= 0n || value > 18446744073709551615n ? null : id;
    } catch {
      return null;
    }
  }

  function patreonCreator(raw) {
    if (typeof raw !== "string") return null;
    const slug = raw.toLowerCase();
    if (!/^[a-z0-9_-]{1,100}$/.test(slug) || PATREON_RESERVED.has(slug)) return null;
    return { slug, name: raw };
  }

  /**
   * A Patreon watch is a creator feed. Creator pages name it directly; a
   * creator-scoped post URL (`/<creator>/posts/<id>`) still carries it, and the
   * standard `/posts/<slug>-<id>` permalink borrows the page's canonical link.
   */
  function patreonWatch(url, displayedPost) {
    const path = url.pathname.replace(/\/+$/, "");
    const candidate = (creator) => creator && {
      url: `https://www.patreon.com/c/${creator.slug}/posts`,
      name: creator.name,
    };

    if (path === "/user" || path === "/user/posts" || path === "/profile/creators") {
      const ids = url.searchParams.getAll("u");
      const id = ids.length === 1 ? patreonId(ids[0]) : null;
      return id ? { url: `https://www.patreon.com/user?u=${id}`, name: `Patreon user ${id}` } : null;
    }

    let m = path.match(/^\/(?:c|cw)\/([^/]+)(?:\/(?:posts|home))?$/);
    if (m) return candidate(patreonCreator(m[1]));

    m = path.match(/^\/(?:c|cw)\/([^/]+)\/posts\/[^/]+$/)
      || path.match(/^\/([^/]+)\/posts\/[^/]+$/);
    if (m) return candidate(patreonCreator(m[1]));

    if (/^\/posts\/[^/]+$/.test(path)) {
      const canonical = parseUrl(displayedPost);
      if (!canonical || !postHosts.patreon.test(canonical.hostname)) return null;
      const post = canonicalize(url.href);
      const shown = canonicalize(canonical.href);
      if (!post || post.source !== "patreon" || !shown || shown.key !== post.key) return null;
      const scoped = canonical.pathname.replace(/\/+$/, "")
        .match(/^\/(?:c|cw\/)?([^/]+)\/posts\/[^/]+$/);
      return candidate(scoped && patreonCreator(scoped[1]));
    }

    // Legacy creator page: /<creator> or /<creator>/posts|home.
    m = path.match(/^\/([^/]+)(?:\/(?:posts|home))?$/);
    return m ? candidate(patreonCreator(m[1])) : null;
  }

  function watchCandidate(raw, displayedPost) {
    const url = parseUrl(raw);
    if (!url || url.port) return null;
    const host = url.hostname;
    const path = url.pathname.replace(/\/+$/, "");
    if (postHosts.x.test(host)) {
      const page = canonicalize(url.href);
      const permalink = canonicalize(displayedPost);
      const post = page?.source === "x" ? page : null;
      const named = post?.label === "@i" && permalink?.key === post.key ? permalink : post;
      const handle = post ? named.label.replace(/^@/, "") : path.match(/^\/([\w]+)(?:\/media)?$/)?.[1];
      if (!handle || !/^\w+$/.test(handle) || /^(i|web|home|search|explore|settings|intent|notifications|messages|compose|login|account)$/i.test(handle)) {
        return null;
      }
      return { url: `https://x.com/${handle}/media`, name: `@${handle}` };
    }
    if (postHosts.pixiv.test(host)) {
      const artist = path.match(/^\/(?:en\/)?users\/(\d+)(?:\/artworks)?$/)?.[1];
      if (artist) return { url: `https://www.pixiv.net/users/${artist}/artworks`, name: `Pixiv ${artist}` };
      const post = canonicalize(url.href);
      if (post?.source === "pixiv") return { url: post.url, name: "" };
    }
    if (postHosts.fanbox.test(host)) {
      const creator = host === "fanbox.cc" || host === "www.fanbox.cc"
        ? path.match(/^\/@([\w-]+)(?:\/posts(?:\/\d+)?)?$/)?.[1]
        : /^\/(?:posts(?:\/\d+)?)?$|^$/.test(path) ? host.split(".")[0] : null;
      if (creator && creator.toLowerCase() !== "www") {
        return { url: `https://${creator.toLowerCase()}.fanbox.cc/posts`, name: creator };
      }
    }
    if (postHosts.patreon.test(host)) return patreonWatch(url, displayedPost);
    if (host === "bsky.app") {
      const actor = path.match(/^\/profile\/([\w.:-]+)(?:\/media|\/post\/[A-Za-z0-9]+)?$/)?.[1];
      if (actor && (actor.includes(".") || actor.startsWith("did:"))) {
        return { url: `https://bsky.app/profile/${actor}/media`, name: actor };
      }
    }
    return null;
  }

  root.NJS.admin = { DEFAULT_SERVER, serverAddress, pagePost, postPage, watchCandidate };
  if (typeof module !== "undefined" && module.exports) module.exports = root.NJS.admin;
})(globalThis);
