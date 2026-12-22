# nujijushi

Keep a searchable archive of artwork on your computer or server, and schedule selected posts to your Telegram channels. Import links or folders, browse the saved files by artist and tag, then connect your own bot and review each post before it goes out.

## Start here

- **On a Mac or Linux computer:** [Choose a download](getting-started/installation.md#binary) and [import your first folder](getting-started/quickstart.md). No Telegram account or separate database needed.
- **On a Linux server:** [Set up Docker and sign in over SSH](operating/docker.md). The web interface stays off the public internet.
- **With an AI assistant:** [Copy a setup prompt and review the plan](getting-started/agent-setup.md). You handle tokens and sign-in yourself.

[![Channel settings with posting schedule, caption preview and queue controls](https://zx.ugo.si/nuji/screenshots/channel.png)](https://zx.ugo.si/nuji/#screenshots)

*Telegram channel settings and caption preview in the web interface.* [See all five screenshots](https://zx.ugo.si/nuji/#screenshots)

## How it works

**An import makes a copy.** A saved post can contain several images or videos. The files live in your [archive folder](getting-started/configuration.md#data-layout), with artist, tag and other details in a [database](operating/database.md). Identical files share disk space. Back up the folder and any external database.

**A queue is a list of posts for one channel.** Saving a post and putting it in a queue are separate choices. The web interface, command line and bot all see the same queue. With scheduled publishing enabled, the next eligible post goes out when the channel has a slot.

## What would you like to do?

| Task | Guide |
| --- | --- |
| Save links from Pixiv, X, FANBOX, Patreon and more | [Sources and cookies](importing/cookies.md) · [Browser extension](https://github.com/ZZU1U/nujijushi/tree/main/extension) |
| Collect new work from an artist automatically | [Artist sources](importing/watches.md) |
| Find and organize saved posts | [Web interface](using/admin-ui.md) · [Tag suggestions](using/tag-suggestions.md) · [Rating suggestions](using/rating-suggestions.md) · [Semantic search](using/semantic-search.md) · [Mobile app](using/mobile-app.md) |
| Publish to Telegram | [First preview](getting-started/quickstart.md#publish-to-telegram) · [Captions](using/captions.md) · [Schedules, balanced queue and auto cover](using/scheduling.md) · [Bot commands](operating/bot.md) |
| Share the admin with other people | [Named admins and scoped permissions](operating/access.md) |
| Keep another copy of the media | [Storage mirrors](operating/storage.md) |
| Diagnose a problem | [Troubleshooting](operating/troubleshooting.md) · [Health checks](operating/monitoring.md) |
| Automate an existing installation | [Commands](using/commands.md) · [Admin API](using/admin-api.md) · [Plain-text guide index](https://zx.ugo.si/nuji/llms.txt) |

## Get the code

[Source on GitHub](https://github.com/ZZU1U/nujijushi) · [Releases](https://github.com/ZZU1U/nujijushi/releases) · [Development](development/index.md) · [WTFPL v2](https://github.com/ZZU1U/nujijushi/blob/main/LICENSE)

Only archive and share work you have permission to use. The software license doesn't cover the artwork.
