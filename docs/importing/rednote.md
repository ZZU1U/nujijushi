# RedNote

Paste an individual note URL from `rednote.com` or `xiaohongshu.com`, or copy a share link from the app. RedNote imports run natively and support image galleries and direct MP4 videos.

If the site asks you to sign in, export your authorized browser session in Netscape format to `cookies/rednote.txt`. Export cookies for the domain where you can open the note. Each cookie stays within its own domain. Run `nujijushi doctor --offline` to check whether the file contains usable RedNote cookies, or import without the file to use guest access.

Keep the full link when you submit an import, including the share query. The archive and job views display the note URL without the access token. If a share link expires, copy a fresh link from the app.
