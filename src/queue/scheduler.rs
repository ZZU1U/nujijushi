//! Per-channel scheduling: active hours in the channel timezone, intervals, jitter.

use chrono::{DateTime, Duration, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;

use crate::error::{Error, Result};
use crate::model::Channel;

/// `HH:MM`, tolerating `H:MM` and `HH:MM:SS`.
pub fn parse_hhmm(raw: &str) -> Result<NaiveTime> {
    let trimmed = raw.trim();
    for format in ["%H:%M", "%H:%M:%S"] {
        if let Ok(time) = NaiveTime::parse_from_str(trimmed, format) {
            return Ok(time);
        }
    }
    Err(Error::invalid(format!(
        "expected a HH:MM time, got {raw:?}"
    )))
}

pub fn channel_tz(channel: &Channel) -> Result<Tz> {
    channel
        .tz
        .trim()
        .parse::<Tz>()
        .map_err(|_| Error::invalid(format!("unknown timezone: {}", channel.tz)))
}

/// Is `now` inside the channel's posting window?
pub fn is_active(channel: &Channel, now: DateTime<Utc>) -> bool {
    let Ok(tz) = channel_tz(channel) else {
        return true;
    };
    let (Ok(from), Ok(to)) = (
        parse_hhmm(&channel.active_from),
        parse_hhmm(&channel.active_to),
    ) else {
        return true;
    };
    let local = now.with_timezone(&tz).time();
    if from <= to {
        local >= from && local < to
    } else {
        // window wraps midnight, e.g. 22:00 - 02:00
        local >= from || local < to
    }
}

/// First instant at or after `after` that is inside the active window.
pub fn next_active_start(channel: &Channel, after: DateTime<Utc>) -> DateTime<Utc> {
    if is_active(channel, after) {
        return after;
    }
    let Ok(tz) = channel_tz(channel) else {
        return after;
    };
    let Ok(from) = parse_hhmm(&channel.active_from) else {
        return after;
    };
    let local = after.with_timezone(&tz);
    for day_offset in 0..3 {
        let date = local.date_naive() + Duration::days(day_offset);
        let Some(candidate) = date
            .and_time(from)
            .and_local_timezone(tz)
            .earliest()
            .map(|dt| dt.with_timezone(&Utc))
        else {
            continue;
        };
        if candidate >= after {
            return candidate;
        }
    }
    after
}

/// Minutes in one of the channel's active windows. Wrapped windows count
/// through midnight; an unusable window counts as a full day so a malformed
/// time string cannot make the queue look tiny.
fn active_window_minutes(channel: &Channel) -> i64 {
    let (Ok(from), Ok(to)) = (
        parse_hhmm(&channel.active_from),
        parse_hhmm(&channel.active_to),
    ) else {
        return 24 * 60;
    };
    if from == to {
        return 0;
    }
    let seconds = (to - from).num_seconds();
    let seconds = if seconds > 0 {
        seconds
    } else {
        seconds + 24 * 60 * 60
    };
    seconds / 60
}

/// The queue length that counts as one active day's output at the configured
/// interval. Adaptive pacing treats this depth as the normal pace; the daily
/// cap can only make that normal depth smaller.
pub fn normal_queue_depth(channel: &Channel) -> i64 {
    let slots = active_window_minutes(channel) / channel.interval_minutes.max(1);
    let slots = if channel.daily_cap > 0 {
        slots.min(channel.daily_cap)
    } else {
        slots
    };
    slots.max(1)
}

/// Spacing in minutes before the next slot, given how many posts are still
/// queued after the slot that just fired.
///
/// Without `adaptive_pacing` this is the configured interval. With it, a
/// queue longer than [`normal_queue_depth`] scales the interval down and a
/// shorter one scales it up, bounded by 8x faster and 4x slower than the
/// configured interval (and never under one minute).
pub fn paced_interval_minutes(channel: &Channel, queued: i64) -> i64 {
    let base = channel.interval_minutes.max(1);
    if !channel.adaptive_pacing || queued <= 0 {
        return base;
    }
    let normal = normal_queue_depth(channel) as f64;
    let scaled = (base as f64 * normal / queued as f64).round() as i64;
    let fastest = (base.saturating_add(7) / 8).max(1);
    let slowest = base.saturating_mul(4);
    scaled.clamp(fastest, slowest)
}

/// When the next slot is due. `jitter` is added to the interval (0 = off) and
/// `queued` is the number of posts still waiting after the send.
pub fn next_due(
    channel: &Channel,
    now: DateTime<Utc>,
    jitter_secs: i64,
    queued: i64,
) -> DateTime<Utc> {
    let interval = paced_interval_minutes(channel, queued) * 60;
    let jitter = jitter_secs.clamp(0, channel.jitter_secs.max(0));
    let next = now + Duration::seconds(interval + jitter);
    next_active_start(channel, next)
}

/// Should the scheduler consider this channel right now?
pub fn is_due(channel: &Channel, now: DateTime<Utc>) -> bool {
    if !channel.enabled || channel.paused {
        return false;
    }
    if channel.last_sent_at.is_none() && channel.next_due_at.is_none() {
        // fresh channel: publish on the next tick inside the window
        return is_active(channel, now);
    }
    match channel.next_due_at {
        Some(due) => due <= now,
        None => is_active(channel, now),
    }
}

/// Local midnight of the channel, as an UTC instant (daily cap window).
pub fn local_day_start(channel: &Channel, now: DateTime<Utc>) -> DateTime<Utc> {
    let Ok(tz) = channel_tz(channel) else {
        return now;
    };
    let local = now.with_timezone(&tz);
    local
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|midnight| tz.from_local_datetime(&midnight).earliest())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(now)
}

/// Daily cap gate (`daily_cap == 0` means unlimited).
pub fn within_daily_cap(channel: &Channel, sent_today: i64) -> bool {
    channel.daily_cap <= 0 || sent_today < channel.daily_cap
}

/// When the next `count` slots would fire, assuming nothing interferes.
///
/// Interval, active window and daily cap, with the *expected* jitter: it is drawn
/// uniformly from `0..=jitter_secs`, so half of it is the mean delay. The list is
/// empty for a paused or disabled channel, and stops early when a slot can never
/// be placed (e.g. an empty active window).
pub fn upcoming_slots(
    channel: &Channel,
    now: DateTime<Utc>,
    sent_today: i64,
    queued: i64,
    count: usize,
) -> Vec<DateTime<Utc>> {
    if count == 0 || !channel.enabled || channel.paused {
        return Vec::new();
    }
    let mut queued = queued.max(0);
    // a due channel publishes on the next tick; otherwise wait for the stored slot
    let mut cursor = match channel.next_due_at {
        Some(due) if due > now => due,
        _ => now,
    };
    let today = local_day_start(channel, now);
    let mut day = local_day_start(channel, cursor);
    let mut sent = if day == today { sent_today } else { 0 };
    let mut out = Vec::new();
    let mut guard = count.saturating_mul(8).max(8);
    while out.len() < count && guard > 0 {
        guard -= 1;
        let slot = next_active_start(channel, cursor);
        if !is_active(channel, slot) {
            break; // the window cannot be entered at all
        }
        let slot_day = local_day_start(channel, slot);
        if slot_day != day {
            day = slot_day;
            sent = 0;
        }
        if !within_daily_cap(channel, sent) {
            // the day is spent: jump to the next local midnight and look again
            let next_midnight = slot_day + Duration::days(1);
            if next_midnight <= cursor {
                break;
            }
            cursor = next_midnight;
            continue;
        }
        out.push(slot);
        sent += 1;
        queued = (queued - 1).max(0);
        let interval = Duration::seconds(
            paced_interval_minutes(channel, queued) * 60 + channel.jitter_secs.max(0) / 2,
        );
        cursor = slot + interval;
    }
    out
}
/// Settings key the `run` loop writes on every pass (RFC3339 timestamp).
///
/// The UI reads it to answer the one question a silent queue raises: is nothing
/// due, or is nothing *running*? `serve` does not schedule, so without this a
/// channel that never fires looks identical to a channel that is simply waiting.
pub const TICK_KEY: &str = "scheduler.tick";

/// A scheduler that has not ticked for this long is considered not running.
///
/// The loop ticks every `--tick` seconds (15 by default): two minutes leaves room
/// for a slow pass and still explains a queue that is not moving.
pub const STALE_SECS: i64 = 120;

/// Age of the stored tick, in seconds. Pure: the caller reads the setting.
pub fn tick_age(raw: Option<&str>, now: DateTime<Utc>) -> Option<i64> {
    let last = DateTime::parse_from_rfc3339(raw?.trim()).ok()?;
    Some((now - last.with_timezone(&Utc)).num_seconds().max(0))
}

/// Everything a channel needs to pass before a slot may fire.
pub fn slot_allowed(channel: &Channel, now: DateTime<Utc>, sent_today: i64) -> bool {
    is_due(channel, now) && is_active(channel, now) && within_daily_cap(channel, sent_today)
}

/// Human readable explanation for the UI/CLI.
pub fn slot_reason(channel: &Channel, now: DateTime<Utc>, sent_today: i64) -> String {
    if !channel.enabled {
        return "disabled".into();
    }
    if channel.paused {
        return "paused".into();
    }
    if !within_daily_cap(channel, sent_today) {
        return format!("daily cap reached ({sent_today}/{})", channel.daily_cap);
    }
    if !is_active(channel, now) {
        return format!(
            "outside active hours ({} - {}, next window {})",
            channel.active_from,
            channel.active_to,
            next_active_start(channel, now).format("%Y-%m-%d %H:%M UTC")
        );
    }
    if !is_due(channel, now)
        && let Some(due) = channel.next_due_at
    {
        return format!("next slot at {}", due.format("%Y-%m-%d %H:%M UTC"));
    }
    "due".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, min, 0).unwrap()
    }

    fn channel(from: &str, to: &str, tz: &str) -> Channel {
        let mut ch = Channel::new("test", "@test");
        ch.active_from = from.into();
        ch.active_to = to.into();
        ch.tz = tz.into();
        ch
    }

    #[test]
    fn parses_times() {
        assert_eq!(
            parse_hhmm("09:30").unwrap(),
            NaiveTime::from_hms_opt(9, 30, 0).unwrap()
        );
        assert_eq!(
            parse_hhmm(" 9:05 ").unwrap(),
            NaiveTime::from_hms_opt(9, 5, 0).unwrap()
        );
        assert!(parse_hhmm("9am").is_err());
    }

    #[test]
    fn active_window() {
        let ch = channel("09:00", "23:00", "UTC");
        assert!(!is_active(&ch, utc(2025, 5, 1, 8, 59)));
        assert!(is_active(&ch, utc(2025, 5, 1, 9, 0)));
        assert!(is_active(&ch, utc(2025, 5, 1, 22, 59)));
        assert!(!is_active(&ch, utc(2025, 5, 1, 23, 0)));
    }

    #[test]
    fn window_wrapping_midnight() {
        let ch = channel("22:00", "02:00", "UTC");
        assert!(is_active(&ch, utc(2025, 5, 1, 23, 0)));
        assert!(is_active(&ch, utc(2025, 5, 1, 1, 30)));
        assert!(!is_active(&ch, utc(2025, 5, 1, 12, 0)));
    }

    #[test]
    fn timezone_shifts_the_window() {
        let ch = channel("09:00", "23:00", "Europe/Berlin");
        // 08:00 UTC = 10:00 in Berlin (summer)
        assert!(is_active(&ch, utc(2025, 7, 1, 8, 0)));
        // 07:00 UTC = 09:00 Berlin
        assert!(is_active(&ch, utc(2025, 7, 1, 7, 0)));
        // 06:00 UTC = 08:00 Berlin
        assert!(!is_active(&ch, utc(2025, 7, 1, 6, 0)));
    }

    #[test]
    fn next_active_start_jumps_to_the_next_morning() {
        let ch = channel("09:00", "23:00", "UTC");
        let after = utc(2025, 5, 1, 23, 30);
        let next = next_active_start(&ch, after);
        assert_eq!(next, utc(2025, 5, 2, 9, 0));
    }

    #[test]
    fn next_due_never_lands_outside_the_window() {
        let mut ch = channel("09:00", "17:00", "UTC");
        ch.interval_minutes = 60;
        let now = utc(2025, 5, 1, 16, 30);
        let due = next_due(&ch, now, 0, 0);
        assert_eq!(due, utc(2025, 5, 2, 9, 0));
    }

    #[test]
    fn jitter_is_bounded_by_the_channel_setting() {
        let mut ch = channel("00:00", "23:59", "UTC");
        ch.interval_minutes = 10;
        ch.jitter_secs = 60;
        let now = utc(2025, 5, 1, 12, 0);
        assert_eq!(next_due(&ch, now, 0, 0), utc(2025, 5, 1, 12, 10));
        assert_eq!(next_due(&ch, now, 600, 0), utc(2025, 5, 1, 12, 11));
        assert_eq!(next_due(&ch, now, -30, 0), utc(2025, 5, 1, 12, 10));
    }

    #[test]
    fn day_start_respects_dst() {
        let ch = channel("09:00", "23:00", "Europe/Berlin");
        // 2025-03-30: Europe/Berlin springs forward at 02:00 -> 03:00 (CET -> CEST)
        let now = utc(2025, 3, 30, 12, 0);
        let start = local_day_start(&ch, now);
        // local midnight is 2025-03-30 00:00 CET = 2025-03-29 23:00 UTC
        assert_eq!(start, utc(2025, 3, 29, 23, 0));
        // and the day after the switch the offset is +2
        let next_day = local_day_start(&ch, utc(2025, 3, 31, 12, 0));
        assert_eq!(next_day, utc(2025, 3, 30, 22, 0));
    }

    #[test]
    fn due_state() {
        let mut ch = channel("09:00", "23:00", "UTC");
        let now = utc(2025, 5, 1, 12, 0);
        // fresh channel inside the window is due immediately
        assert!(is_due(&ch, now));
        ch.next_due_at = Some(utc(2025, 5, 1, 13, 0));
        assert!(!is_due(&ch, now));
        ch.next_due_at = Some(utc(2025, 5, 1, 11, 0));
        assert!(is_due(&ch, now));
        ch.paused = true;
        assert!(!is_due(&ch, now));
        ch.paused = false;
        ch.enabled = false;
        assert!(!is_due(&ch, now));
    }

    #[test]
    fn daily_cap_and_reasons() {
        let mut ch = channel("09:00", "23:00", "UTC");
        let now = utc(2025, 5, 1, 12, 0);
        assert!(within_daily_cap(&ch, 999));
        ch.daily_cap = 3;
        assert!(within_daily_cap(&ch, 2));
        assert!(!within_daily_cap(&ch, 3));
        assert!(slot_allowed(&ch, now, 2));
        assert!(!slot_allowed(&ch, now, 3));
        assert!(slot_reason(&ch, now, 3).contains("daily cap"));
        let outside = utc(2025, 5, 1, 3, 0);
        assert!(slot_reason(&ch, outside, 0).contains("outside active hours"));
        assert_eq!(slot_reason(&ch, now, 0), "due");
    }

    fn upcoming(
        c: &Channel,
        next_due: DateTime<Utc>,
        sent_today: i64,
        queued: i64,
        count: usize,
    ) -> Vec<String> {
        let mut c = c.clone();
        c.next_due_at = Some(next_due);
        c.last_sent_at = Some(next_due);
        upcoming_slots(
            &c,
            next_due - Duration::minutes(5),
            sent_today,
            queued,
            count,
        )
        .into_iter()
        .map(|slot| slot.format("%m-%d %H:%M").to_string())
        .collect()
    }

    #[test]
    fn slots_follow_the_interval() {
        let mut c = channel("00:00", "23:59", "UTC");
        c.interval_minutes = 10;
        c.jitter_secs = 0;
        let due = utc(2025, 5, 1, 12, 0);
        assert_eq!(
            upcoming(&c, due, 0, 0, 3),
            vec!["05-01 12:00", "05-01 12:10", "05-01 12:20"],
            "one slot every ten minutes, starting at the stored due time"
        );
        // the mean jitter is added to the interval (10 min + half of 10 min)
        c.jitter_secs = 600;
        assert_eq!(
            upcoming(&c, due, 0, 0, 2),
            vec!["05-01 12:00", "05-01 12:15"]
        );
    }

    #[test]
    fn slots_wait_for_the_active_window() {
        let mut c = channel("09:00", "10:00", "UTC");
        c.interval_minutes = 60;
        c.jitter_secs = 0;
        assert_eq!(
            upcoming(&c, utc(2025, 5, 1, 9, 30), 0, 0, 2),
            vec!["05-01 09:30", "05-02 09:00"],
            "the second slot lands after the window, so it waits for tomorrow"
        );
    }

    #[test]
    fn slots_respect_the_daily_cap() {
        let mut c = channel("00:00", "23:59", "UTC");
        c.interval_minutes = 60;
        c.jitter_secs = 0;
        c.daily_cap = 2;
        // one already sent today: the second slot is the last of the day
        assert_eq!(
            upcoming(&c, utc(2025, 5, 1, 20, 0), 1, 0, 2),
            vec!["05-01 20:00", "05-02 00:00"]
        );
    }

    #[test]
    fn a_paused_or_disabled_channel_has_no_slots() {
        let mut c = channel("00:00", "23:59", "UTC");
        let due = utc(2025, 5, 1, 12, 0);
        c.paused = true;
        assert!(upcoming(&c, due, 0, 0, 3).is_empty());
        c.paused = false;
        c.enabled = false;
        assert!(upcoming(&c, due, 0, 0, 3).is_empty());
        // a due channel publishes on the next tick
        c.enabled = true;
        let now = utc(2025, 5, 1, 12, 0);
        let mut c = channel("00:00", "23:59", "UTC");
        c.interval_minutes = 10;
        c.jitter_secs = 0;
        assert_eq!(
            upcoming_slots(&c, now, 0, 0, 1)
                .iter()
                .map(|slot| slot.format("%H:%M").to_string())
                .collect::<Vec<_>>(),
            vec!["12:00"],
            "no stored next_due means now"
        );
    }

    #[test]
    fn adaptive_pacing_scales_with_queue_depth() {
        let mut c = channel("09:00", "23:00", "UTC");
        c.interval_minutes = 120; // 840 minutes / 120 = 7 posts a day
        assert_eq!(normal_queue_depth(&c), 7);
        assert_eq!(paced_interval_minutes(&c, 100), 120, "off by default");

        c.adaptive_pacing = true;
        assert_eq!(paced_interval_minutes(&c, 0), 120);
        assert_eq!(paced_interval_minutes(&c, 7), 120);
        assert_eq!(paced_interval_minutes(&c, 14), 60);
        assert_eq!(paced_interval_minutes(&c, 1), 480);
        assert_eq!(paced_interval_minutes(&c, 56), 15);
        assert_eq!(paced_interval_minutes(&c, 1000), 15, "8x faster at most");

        c.daily_cap = 3;
        assert_eq!(normal_queue_depth(&c), 3);
        assert_eq!(paced_interval_minutes(&c, 3), 120);
        assert_eq!(paced_interval_minutes(&c, 6), 60);
    }

    #[test]
    fn adaptive_normal_depth_handles_wrapping_and_bad_windows() {
        let mut c = channel("22:00", "02:00", "UTC");
        c.interval_minutes = 30;
        assert_eq!(normal_queue_depth(&c), 8);
        c.interval_minutes = 300;
        assert_eq!(normal_queue_depth(&c), 1);
        c.active_from = "not a time".into();
        assert_eq!(
            normal_queue_depth(&c),
            4,
            "a malformed window is a full day"
        );
        c.active_from = "09:00".into();
        c.active_to = "09:00".into();
        assert_eq!(
            normal_queue_depth(&c),
            1,
            "an empty window still has a floor"
        );
    }

    #[test]
    fn adaptive_slots_speed_up_for_a_long_queue_and_slow_for_a_short_one() {
        let mut c = channel("00:00", "23:59", "UTC");
        c.interval_minutes = 60;
        c.jitter_secs = 0;
        let due = utc(2025, 5, 1, 12, 0);
        assert_eq!(
            upcoming(&c, due, 0, 100, 2),
            vec!["05-01 12:00", "05-01 13:00"],
            "adaptive pacing off keeps the configured interval"
        );

        c.adaptive_pacing = true;
        assert_eq!(
            upcoming(&c, due, 0, 100, 4),
            vec!["05-01 12:00", "05-01 12:14", "05-01 12:28", "05-01 12:42"],
            "a long queue scales each following interval from the remaining depth"
        );
        assert_eq!(
            upcoming(&c, due, 0, 2, 2),
            vec!["05-01 12:00", "05-01 16:00"],
            "the last waiting post is spread out to 4x the interval"
        );
        assert_eq!(
            next_due(&c, due, 0, 100),
            utc(2025, 5, 1, 12, 14),
            "the send path uses the same adaptive interval"
        );
        assert_eq!(next_due(&c, due, 0, 0), utc(2025, 5, 1, 13, 0));
    }

    #[test]
    fn tick_age_reads_the_heartbeat() {
        let now = utc(2025, 5, 1, 12, 0);
        assert_eq!(tick_age(Some("2025-05-01T11:58:00+00:00"), now), Some(120));
        assert_eq!(tick_age(Some(" 2025-05-01T12:00:00Z "), now), Some(0));
        // a clock that went backwards must not read as "before the beginning"
        assert_eq!(tick_age(Some("2025-05-01T12:05:00Z"), now), Some(0));
        assert_eq!(tick_age(None, now), None);
        assert_eq!(tick_age(Some("not a timestamp"), now), None);
        // (STALE_SECS is documented next to the constant: 2 minutes)
    }
}
