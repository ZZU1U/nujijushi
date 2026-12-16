# nujijushi clip

Collect artwork links as you browse, then copy them into nujijushi in one batch.
The list stays in your browser. **No server or token is needed to clip and copy.**

## Install and copy your first link

1. Get the nujijushi source folder. If you only have the app, download **Source code
   (zip)** from [Releases](https://github.com/ZZU1U/nujijushi/releases) and unzip it
   somewhere permanent. There is nothing to build.
2. Open `chrome://extensions` in Chrome 116+ or `edge://extensions` in Edge with
   side panel support. Turn on **Developer mode**, choose **Load unpacked** and
   select the `extension` folder containing [manifest.json](manifest.json), not
   the whole project.
3. Open an individual artwork post and click **+** or press `Alt+Shift+L`.
   Choose **nujijushi clip** in the extensions menu or press `Alt+Shift+A`
   to open the side panel.
4. You should see one row. Click **copy 1** and paste into a text editor to
   check that you get one URL. Clipping it again with `Alt+Shift+L` won't add a duplicate.
   The crossed-out row means *copied*, not *imported*.

To import it, sign in to the [nujijushi admin UI](../docs/using/admin-ui.md),
open **Import** and paste the list, one URL per line. Leave **After import** set
to **Do not queue** if shown, then click **Start import**. Check **Jobs** on that
page for the result. With the default settings, the artwork appears in **Posts**.
For the command line, pass each URL as a separate argument to `nujijushi import`.

## Collect more links

| Where you are | What to do |
|---|---|
| X, Pixiv, RedNote or Xiaohongshu | Click **+** on a post or thumbnail. Click **✓** to remove it. On X, open a quoted post separately to clip it. |
| FANBOX or Patreon | Open the individual post and click the floating button. Creator feeds are for watches. |
| A post with no button | Press `Alt+Shift+L` or right-click and choose **Clip this page to nujijushi**. |
| A link or selected text | Right-click → **Clip link to nujijushi** or **Clip selected links**. |
| A list you already have | In the panel, open **paste links**, paste the list and click **add**. Newlines and `%0A` both work. |

**copy N** copies new links in the order you added them. If all links are already
crossed out, it copies the whole list again. When you have both old and new links,
**copy all N** includes both. Use **✕** to remove one row or **clear** to remove
all. **Settings → Clear the list after copying** is off by default. A blocked
clipboard never clears the list.

The extension recognizes alternate links to the same post, including X photo
links, pages of a Pixiv artwork and Patreon links with different titles. RedNote
links keep `xsec_token` and `xsec_source` when copied. Paste a fresh full link to
update an expired one. App short links stay separate until import.

## Optional: send posts directly or watch an artist

1. Click the panel gear (**Settings**). Enter the **Server URL** (default
   `http://127.0.0.1:8788`) and the **Admin token** you use to sign in. The default
   works through the [SSH tunnel](../docs/operating/docker.md#start-and-check-the-ui) too.
   For a remote connection without a tunnel, use HTTPS and include any path prefix, e.g. `https://archive.example.org/art`.
   Don't append `/import`. The token grants full admin access and is saved in
   this browser profile. Enter it yourself; don't share it with an installer.
2. Click **Test connection** and allow access to your server when prompted.
   Look for `Connected to nujijushi.` Then click **Save connection**. Testing
   alone doesn't save the settings.

**Direct import:** Turn on **Send directly to nujijushi**. Clicking an on-page
button now requests an import instead of adding or removing a link. The page
shows a job number and the panel marks the link as copied once the server accepts
it. Check **Import → Jobs** for completion. Shortcuts, right-clicks and pasted
links still only add to the list.

**Watch artist:** Direct import can stay off. On a profile or post, choose
**Watch artist → Use current tab**. Check the proposed profile URL and name,
or enter them yourself. **Initial posts** limits the first check (default 10,
range 1–3000). **Add watch** starts automatic checks. Manage the feed under
[Artists](../docs/importing/watches.md). If the panel can't read the tab, reopen
it from the toolbar on that tab or paste the artist's profile URL.

## If something doesn't work

- **No buttons:** Reload tabs that were open during installation. Check
  **Settings → On-page buttons**. After updating the extension files, click
  **Reload** on the extensions page, then reload the artwork tab.
- **Shortcut taken:** Change it at `chrome://extensions/shortcuts` or
  `edge://extensions/shortcuts`.
- **Import failed:** Clipping saves a URL, not your browser login. Check the job
  message and the server's [cookie files](../docs/importing/cookies.md). For
  [Patreon](../docs/importing/patreon.md), public posts need no login; supporter
  posts require an authorized session in `cookies/patreon.txt`.

## For contributors

Add [URL rules](lib/canonical.js) and [tests](lib/canonical.test.mjs).
For on-page buttons, include the host in
[the manifest](manifest.json) and [the worker's allowed sites](lib/admin.js).
A [site adapter](content/sites/pixiv.js) registers `match` and `scan` with `NJS.register`.
Return `{url, el, slot}` for each post: `el` is the highlighted row and `slot`
holds the button. [The page script](content/clip.js) handles rescans and clicks;
[the worker](background.js) handles writes and server requests.

From the project root, run `node --test extension/lib/*.test.mjs` (no dependencies).
Use the [browser checklist](TESTING.md) to check buttons and the panel.
