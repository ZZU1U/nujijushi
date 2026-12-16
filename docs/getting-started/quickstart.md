# Your first import

Start with a small folder containing a JPG or PNG you own. You'll see it in **Posts** without connecting Telegram, signing in to an artwork site or installing any extra tools.

If you followed the [Docker](../operating/docker.md) or [agent](agent-setup.md) guide, keep your SSH tunnel open and [skip to the import](#import-a-folder). Don't initialize another archive on your computer.

## Open a new local archive

1. In a **private terminal** in the [extracted program folder](installation.md#binary), run:

   ```sh
   ./nujijushi init
   ```

   Save the value next to `ui token` in a password manager. It grants full control of the archive. Don't share this output with an assistant. Ignore the suggested bot and cookie steps for now.

2. Start the web interface in the same terminal:

   ```sh
   ./nujijushi serve
   ```

3. Leave the terminal open. Visit [http://127.0.0.1:8788/](http://127.0.0.1:8788/) in your browser and sign in with the UI token. You should see **Dashboard**. **First run setup** is for publishing. The message **Nothing is publishing on a schedule** is expected here.

`init` creates the archive in `~/.nujijushi`, separate from the program. To choose another location, set [NUJIJUSHI_HOME](configuration.md#data-layout) before the first command and use it every time.

## Import a folder

1. Choose **Import**. Paste the folder’s full path on one line, without quotation marks, not the name of an individual file. On a Mac, select the folder in Finder and press `Option+Command+C` to copy its path.
2. Leave **After import** set to **Do not queue**. Click **Start import**.
3. Watch **Jobs** on that page. Once the job finishes, open **Posts**. Click the post **number** to open the artwork; clicking the card selects it for a group action.

The app has copied the file into your archive. **Approved** means you could add the post to a channel. It doesn't mean the artwork has been sent.

> **On a server?** The folder must be readable by the running app. A path on your laptop won't upload anything. For the standard Docker setup you can place a small test folder in `data/inbox` on the server, readable by user `10001`, and enter `/data/inbox` in **Import**. Alternatively, paste a [supported post link](../importing/cookies.md) instead of a folder.

For a private collection, you're done. Try [searching by tag](../using/admin-ui.md#posts-grid), [watching an artist](../importing/watches.md) or opening the [mobile app](../using/mobile-app.md). Only archive or share work you have permission to use.

## Stop and return

For a local install, press `Ctrl+C` in the terminal to stop the app. Next time, open the program folder and run `./nujijushi serve` again. Closing a browser tab doesn't stop the program. For Docker, closing the SSH tunnel leaves the server running.

If sign-in fails, check that you used the **UI** token, not a Telegram bot token. The default UI token is under `[web]` in your private `config.toml`. If an import fails, check the job message, then [troubleshoot](../operating/troubleshooting.md).

## Publish to Telegram

This is optional. Start with a channel you control, ideally a private test channel. `serve` runs the web interface and background jobs **without scheduled posts**. Manual publish actions can still send once Telegram is connected.

1. Create a Telegram bot with **@BotFather** and make it an administrator of the channel with permission to post. Keep the bot token private.
2. Set `bot_token` under the existing `[telegram]` section in your [configuration](configuration.md) or set `TG_BOT_TOKEN`. Restart in `serve` mode to load it.
3. On **Dashboard → First run setup**, choose **Add a channel**. Enter the channel's `@` name or its numeric `-100…` ID for a private channel. Check the destination, posting hours and time zone.
4. Return to the dashboard. Use **Choose artwork**, select one post and the channel, then **Hold for preview**. Review the artwork and caption. Use this guided route rather than the ordinary **Add to queue** action if you want the hold.

   For a folder import, the default source link can contain your **local folder path**. To keep it private, set the channel’s **attribution** to **None** and check the [caption](../using/captions.md) again. Credit the artist in the text.

5. **Only when ready to publish**, confirm the preview. Stop `serve` with `Ctrl+C`, then run `./nujijushi run` instead. For the [Docker setup](../operating/docker.md), change `serve` to `run` in `compose.override.yaml`, then run `docker compose up -d`. Don't start a second instance.

The scheduler can send as soon as a slot is due. Check the next slot and recent sends on **Dashboard**. See [scheduling](../using/scheduling.md) for timing, [Telegram bot](../operating/bot.md) for managing access with `/whoami` and `[access] admins`, and [queue controls](../using/admin-ui.md#flush-a-channel-queue) for manual sends.

## Command-line alternative

Prefer the terminal? On a fresh archive with the bot configured, use these commands **instead of** the guided queue steps. Keep the scheduler stopped. Replace `@yourchannel` and `./artwork` with your own channel and folder.

```sh
./nujijushi channel add art @yourchannel --interval 180 --nsfw spoil --attribution none
./nujijushi import ./artwork
./nujijushi ls --state approved
```

Replace `1` below with the ID you want from the list. This adds a **real queue entry**. The preview and dry run don't send it, but a running scheduler could. Review the result before starting `./nujijushi run`.

```sh
./nujijushi show 1 --channel art
./nujijushi queue add 1 --channel art
./nujijushi preview art
./nujijushi push --channel art --dry-run
```

[All commands](../using/commands.md) · [Caption templates](../using/captions.md) · [Content rules](../using/nsfw.md)
