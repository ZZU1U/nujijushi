# Scheduling

Set the interval, time zone, active hours, daily cap, jitter, and artist cooldown per channel. Active hours can span midnight. In the UI, scheduler times are shown in the channel's timezone on a 24-hour clock; queue/import timestamps that are not scheduler decisions are local to your browser.

Turn on **Adaptive pacing** in a channel's settings to let its interval follow the queue. After each successful post, the next slot uses the configured interval when about one active day of posts is waiting (the active window divided by the interval, capped by the daily cap). A longer queue shortens the wait proportionally, and a shorter queue stretches it. The pace is capped at 8× faster or 4× slower than the interval, never less than one minute. Jitter, active hours and the daily cap still apply. The setting is off by default; **Preview next slots** and queue estimates use the current queue depth.

In **Channels**, open a channel's settings, turn on **Shuffle queue by artist**, and select **Save channel**. The setting is off by default. When on, pinned posts still go first. For the rest, the scheduler prefers an eligible post from a different identified artist than the last successful send, even if it has lower priority. It uses priority and queue age to break ties and will repeat an artist if there is no eligible alternative. Linked accounts count as the same artist. This replaces the regular priority, recent tags, and artist cooldown selection for that channel; **Publish now** still sends the exact post you choose.

Use `nujijushi preview <alias>` or the channel's **Preview next slots** page to see what the scheduler is likely to send. Posts with missing local media or media over the upload limit remain queued but do not appear in the estimated slots. Queue, policy, or file changes can affect the result. `nujijushi run` starts the scheduler. `nujijushi serve` starts the admin UI and its background jobs.

To keep AI-generated artwork out of a channel, add `ai_generated` to **Blocked tags** in that channel's editor. This also covers artist-inherited tags, including artist tags added after a post was queued. It can't change messages already sent to Telegram.

Three consecutive failed publishing attempts pause a channel. A partial delivery is marked unconfirmed immediately. On `nujijushi run` startup, a send left in progress for more than 10 minutes is also marked unconfirmed. Check Telegram, then use **Confirm delivered** or **Requeue entire post** on the dashboard or channel queue. Confirming delivery accepts an optional Telegram message ID. Requeueing sends the entire post on the next attempt.

`push --dry-run` renders the selected payload without sending it. It can still mark policy-vetoed queue items as skipped. Use `preview` to inspect the queue without changing it.

See the [publishing flow](https://github.com/ZZU1U/nujijushi/blob/main/codebase.md#flow-2--publishing-the-important-one) for selection, leases, and retries.
