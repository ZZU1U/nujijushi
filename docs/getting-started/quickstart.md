# Quick start

For guided web setup, run `nujijushi init`, then `nujijushi run` and open the [admin UI](http://127.0.0.1:8788/). The dashboard walks you through configuring Telegram, importing artwork, and holding the first post for preview. Confirm the preview when you are ready to let the scheduler publish it.

1. **Initialize your archive.**

   ```bash
   nujijushi init
   ```

   Save the admin UI token printed by `init`. The default data directory is `~/.nujijushi`. Set `NUJIJUSHI_HOME` before starting if you want to use another directory.

2. **Connect a Telegram channel.** Create a bot with @BotFather and set `[telegram] bot_token` in the generated `config.toml`, or set the `TG_BOT_TOKEN` environment variable. Give the bot permission to post as an administrator of the target channel.

   ```bash
   nujijushi channel add art @yourchannel --interval 180 --nsfw spoil
   ```

   Use its numeric `-100…` ID for a private channel. If you plan to manage the archive from Telegram, add your user ID to `[access] admins`. You can find it with `/whoami` in a private chat with the bot once it's running.

3. **Import, review, and queue artwork.**

   ```bash
   nujijushi import ./artwork
   nujijushi ls --state approved
   nujijushi show 1 --channel art
   nujijushi queue add 1 --channel art
   ```

   Replace `./artwork` with your folder or a supported artwork URL, and `1` with the post ID from `ls`.

4. **Preview the queue and inspect a dry run.**

   ```bash
   nujijushi preview art
   nujijushi push --channel art --dry-run
   ```

5. **Start scheduled publishing.**

   ```bash
   nujijushi run
   ```

   Open the [admin UI](http://127.0.0.1:8788/) with the token from step 1. Use `nujijushi serve` when you want the UI and its background jobs without scheduled sends.

   To publish a whole queue on demand, use **Flush queue** on the channel's queue page or `nujijushi flush --channel <alias>`. See the [flush workflow](../using/admin-ui.md#flush-a-channel-queue).

   Set `[bot] queue_alerts = true` to DM the Telegram users in `[access] admins` about empty queues and unconfirmed sends. Each recipient must start a private chat with the bot first. Set `[bot] guest_reputation = true` to score guest suggestions and show their balance in `/whoami`. Both are covered under [Telegram bot](../operating/bot.md).

Next: [Configuration](configuration.md) explains the data directory, environment overrides, and the rest of `config.toml`.
