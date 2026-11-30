//! How much of the model's context the open thread holds.
//!
//! Ported from `latestProviderTurnTokenUsage` and
//! `deriveLatestContextWindowSnapshot` in
//! `upstream/packages/client-runtime/src/state/contextWindow.ts`, with the
//! meter's rules from the Orca app.

use jiff::Timestamp;
use tern_protocol::thread::{
    ProjectedTurnItem, ThreadProjection, TokenUsage, TurnItemContent, TurnItemStatus,
};

/// From this share of the window on, the meter warns.
const CRITICAL_PERCENT: f64 = 90.0;

/// The context the thread holds now, against the model's window.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextUsage {
    pub used: u64,
    pub window: u64,
    /// What the context is made of, largest first. Parts with no tokens are
    /// left out.
    pub parts: Vec<(Part, u64)>,
    /// The tokens at which the provider compacts the context by itself, when
    /// that falls inside the window.
    pub auto_compact_at: Option<u64>,
    /// When the provider's prompt cache runs out.
    pub cache_expires_at: Option<Timestamp>,
    /// Whether the figure is what a compaction left, not a provider's report
    /// after its last response.
    pub compacted: bool,
}

/// A part of the context. They do not overlap: cached input is not counted
/// in input, nor reasoning in output, so the parts add up to the whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Input,
    CachedInput,
    Output,
    Reasoning,
}

impl ContextUsage {
    /// The share of the window in use, from 0 to 100.
    pub fn percent(&self) -> f64 {
        self.share(self.used)
    }

    /// [`percent`](Self::percent) rounded, as the meter shows it.
    pub fn rounded_percent(&self) -> u32 {
        self.percent().round() as u32
    }

    /// Whether the context is close enough to full to warn.
    pub fn is_critical(&self) -> bool {
        self.percent() >= CRITICAL_PERCENT
    }

    /// `tokens` as a share of the window, from 0 to 100.
    pub fn share(&self, tokens: u64) -> f64 {
        (tokens as f64 / self.window as f64 * 100.0).min(100.0)
    }

    /// Whole minutes until the prompt cache runs out, rounded up, as of
    /// `now`. `Some(0)` once it has run out.
    pub fn cache_minutes_left(&self, now: Timestamp) -> Option<i64> {
        let seconds = self.cache_expires_at?.duration_since(now).as_secs();
        Some(if seconds <= 0 { 0 } else { (seconds + 59) / 60 })
    }
}

impl crate::Thread {
    /// How full the model's context is, or `None` when the meter hides: the
    /// provider reported nothing, as Replay does, or not the window's size.
    pub fn context_usage(&self) -> Option<ContextUsage> {
        current(self.projection.as_ref()?)
    }
}

/// The usage the meter shows for `projection`.
fn current(projection: &ThreadProjection) -> Option<ContextUsage> {
    let active = projection.thread.active_provider_thread_id.as_ref();
    let report = latest_report(projection);
    // A provider switch leaves the old provider thread's items behind, which
    // say nothing about the conversation now.
    let compaction = projection.visible_turn_items.iter().rev().find_map(|row| {
        let item = &row.item;
        let retired = matches!(
            (active, &item.provider_thread_id),
            (Some(active), Some(from)) if active != from
        );
        match &item.content {
            TurnItemContent::Compaction {
                after_token_count, ..
            } if item.status == TurnItemStatus::Completed && !retired => {
                Some((row, *after_token_count))
            }
            _ => None,
        }
    });
    if let Some((row, after)) = compaction {
        let compacted_at = compacted_at(row);
        let reported_at = report.and_then(|report| parse(&report.updated_at));
        // A report from before the compaction describes the context it threw
        // away. One from the same instant is the provider's own report after.
        if reported_at.is_none() || compacted_at > reported_at {
            return Some(ContextUsage {
                used: after?,
                window: window(report?)?,
                parts: Vec::new(),
                auto_compact_at: None,
                cache_expires_at: None,
                compacted: true,
            });
        }
    }
    ContextUsage::from_report(report?)
}

impl ContextUsage {
    /// The usage one provider report shows, or `None` without the window's
    /// size.
    pub fn from_report(report: &TokenUsage) -> Option<Self> {
        let window = window(report)?;
        let input = report.input_tokens.unwrap_or(0);
        let cached = report.cached_input_tokens.unwrap_or(0);
        let output = report.output_tokens.unwrap_or(0);
        let reasoning = report.reasoning_output_tokens.unwrap_or(0);
        let mut parts: Vec<_> = [
            (Part::Input, input.saturating_sub(cached)),
            (Part::CachedInput, cached),
            (Part::Output, output.saturating_sub(reasoning)),
            (Part::Reasoning, reasoning),
        ]
        .into_iter()
        .filter(|(_, tokens)| *tokens > 0)
        .collect();
        parts.sort_by_key(|(_, tokens)| std::cmp::Reverse(*tokens));
        Some(Self {
            used: report.used_tokens,
            window,
            parts,
            auto_compact_at: report
                .auto_compact_threshold
                .filter(|threshold| (1..window).contains(threshold)),
            cache_expires_at: report.prompt_cache_expires_at.as_deref().and_then(parse),
            compacted: false,
        })
    }
}

/// The newest report among the active provider thread's turns, since a
/// provider switch leaves the previous provider's reports behind. Without an
/// active provider thread, every turn counts.
fn latest_report(projection: &ThreadProjection) -> Option<&TokenUsage> {
    let active = projection.thread.active_provider_thread_id.as_ref();
    let mut latest: Option<(Option<Timestamp>, &TokenUsage)> = None;
    for turn in &projection.provider_turns {
        let Some(usage) = &turn.token_usage else {
            continue;
        };
        if active.is_some() && turn.provider_thread_id.as_ref() != active {
            continue;
        }
        let at = parse(&usage.updated_at);
        // Ties go to the later turn, since live updates append.
        if latest.is_none_or(|(latest_at, _)| at >= latest_at) {
            latest = Some((at, usage));
        }
    }
    latest.map(|(_, usage)| usage)
}

fn window(report: &TokenUsage) -> Option<u64> {
    report.max_tokens.filter(|max| *max > 0)
}

fn compacted_at(row: &ProjectedTurnItem) -> Option<Timestamp> {
    row.item
        .completed_at
        .as_deref()
        .or(row.item.updated_at.as_deref())
        .and_then(parse)
}

fn parse(at: &str) -> Option<Timestamp> {
    at.parse().ok()
}

/// A token count as the meter shows it: 999, 1.2k, 12.3k, 1.2M.
pub fn format_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    // Tenths of a thousand, rounded, so 999,950 reads 1M and not 1000k.
    let tenths = (tokens + 50) / 100;
    if tenths < 10_000 {
        return tenths_with_unit(tenths, "k");
    }
    tenths_with_unit((tokens + 50_000) / 100_000, "M")
}

fn tenths_with_unit(tenths: u64, unit: &str) -> String {
    match tenths % 10 {
        0 => format!("{}{unit}", tenths / 10),
        rest => format!("{}.{rest}{unit}", tenths / 10),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tern_protocol::ids::ProviderThreadId;
    use tern_protocol::thread::{ProviderTurn, TurnItem, TurnItemVisibility};

    fn projection(active: Option<&str>) -> ThreadProjection {
        serde_json::from_value(json!({
            "thread": { "id": "thread", "activeProviderThreadId": active },
            "runs": [],
            "attempts": [],
            "runtimeRequests": [],
            "messages": [],
            "turnItems": [],
            "visibleTurnItems": [],
        }))
        .unwrap()
    }

    fn usage(used: u64, max: Option<u64>, at: &str) -> TokenUsage {
        TokenUsage {
            used_tokens: used,
            max_tokens: max,
            updated_at: at.into(),
            ..TokenUsage::default()
        }
    }

    fn turn(id: &str, provider_thread: &str, usage: Option<TokenUsage>) -> ProviderTurn {
        ProviderTurn {
            id: id.into(),
            provider_thread_id: Some(ProviderThreadId(provider_thread.into())),
            ordinal: 1,
            run_attempt_id: None,
            status: "completed".into(),
            token_usage: usage,
        }
    }

    fn compaction(provider_thread: &str, after: Option<u64>, at: &str) -> ProjectedTurnItem {
        let item: TurnItem = serde_json::from_value(json!({
            "id": "compaction",
            "threadId": "thread",
            "runId": null,
            "nodeId": null,
            "ordinal": 9,
            "status": "completed",
            "completedAt": at,
            "providerThreadId": provider_thread,
            "type": "compaction",
            "afterTokenCount": after,
        }))
        .unwrap();
        ProjectedTurnItem {
            position: 0,
            visibility: TurnItemVisibility::Local,
            source_thread_id: item.thread_id.clone(),
            source_item_id: item.id.clone(),
            item,
        }
    }

    fn used(projection: &ThreadProjection) -> Option<u64> {
        current(projection).map(|usage| usage.used)
    }

    #[test]
    fn the_newest_report_of_the_active_provider_thread_counts() {
        let mut projection = projection(Some("claude"));
        projection.provider_turns = vec![
            turn(
                "a",
                "claude",
                Some(usage(10, Some(100), "2026-11-30T10:00:00Z")),
            ),
            turn(
                "b",
                "claude",
                Some(usage(30, Some(100), "2026-11-30T10:05:00Z")),
            ),
            turn(
                "c",
                "claude",
                Some(usage(20, Some(100), "2026-11-30T10:02:00Z")),
            ),
            turn("d", "claude", None),
            // A provider the thread switched away from.
            turn(
                "e",
                "codex",
                Some(usage(90, Some(100), "2026-11-30T11:00:00Z")),
            ),
        ];
        assert_eq!(used(&projection), Some(30));
    }

    #[test]
    fn without_an_active_provider_thread_every_turn_counts() {
        let mut projection = projection(None);
        projection.provider_turns = vec![
            turn(
                "a",
                "claude",
                Some(usage(10, Some(100), "2026-11-30T10:00:00Z")),
            ),
            turn(
                "b",
                "codex",
                Some(usage(40, Some(100), "2026-11-30T10:05:00Z")),
            ),
        ];
        assert_eq!(used(&projection), Some(40));
    }

    #[test]
    fn a_tie_goes_to_the_later_turn() {
        let mut projection = projection(Some("claude"));
        projection.provider_turns = vec![
            turn(
                "a",
                "claude",
                Some(usage(10, Some(100), "2026-11-30T10:00:00Z")),
            ),
            turn(
                "b",
                "claude",
                Some(usage(15, Some(100), "2026-11-30T10:00:00Z")),
            ),
        ];
        assert_eq!(used(&projection), Some(15));
    }

    #[test]
    fn a_later_compaction_shows_what_it_left() {
        let mut projection = projection(Some("claude"));
        projection.provider_turns = vec![turn(
            "a",
            "claude",
            Some(usage(180_000, Some(200_000), "2026-11-30T10:00:00Z")),
        )];
        projection.visible_turn_items =
            vec![compaction("claude", Some(20_000), "2026-11-30T10:01:00Z")];
        let usage = current(&projection).unwrap();
        assert_eq!(
            (usage.used, usage.window, usage.compacted),
            (20_000, 200_000, true)
        );

        // The provider's report from the same instant is its own, after compacting.
        projection.visible_turn_items =
            vec![compaction("claude", Some(20_000), "2026-11-30T10:00:00Z")];
        assert_eq!(used(&projection), Some(180_000));

        // A compaction of a provider thread the thread left says nothing.
        projection.visible_turn_items =
            vec![compaction("codex", Some(20_000), "2026-11-30T10:01:00Z")];
        assert_eq!(used(&projection), Some(180_000));

        // One that did not say what it left hides the meter.
        projection.visible_turn_items = vec![compaction("claude", None, "2026-11-30T10:01:00Z")];
        assert_eq!(used(&projection), None);
    }

    #[test]
    fn hides_without_a_report_or_a_window() {
        let mut projection = projection(Some("replay"));
        projection.provider_turns = vec![turn("a", "replay", None)];
        assert_eq!(used(&projection), None);

        projection.provider_turns = vec![turn(
            "a",
            "replay",
            Some(usage(10, None, "2026-11-30T10:00:00Z")),
        )];
        assert_eq!(used(&projection), None);

        projection.provider_turns = vec![turn(
            "a",
            "replay",
            Some(usage(10, Some(0), "2026-11-30T10:00:00Z")),
        )];
        assert_eq!(used(&projection), None);
    }

    fn usage_of(report: TokenUsage) -> ContextUsage {
        let mut projection = projection(Some("claude"));
        projection.provider_turns = vec![turn("a", "claude", Some(report))];
        current(&projection).unwrap()
    }

    #[test]
    fn percent_and_critical() {
        let shown = |used| {
            let meter = usage_of(usage(used, Some(100_000), "2026-11-30T10:00:00Z"));
            (meter.rounded_percent(), meter.is_critical())
        };
        assert_eq!(shown(30_000), (30, false));
        assert_eq!(shown(89_600), (90, false));
        assert_eq!(shown(90_000), (90, true));
        // A report past the window stays at full.
        assert_eq!(shown(120_000), (100, true));
    }

    #[test]
    fn the_parts_do_not_overlap_and_leave_out_empty_ones() {
        let usage = usage_of(TokenUsage {
            used_tokens: 61_000,
            max_tokens: Some(200_000),
            input_tokens: Some(60_000),
            cached_input_tokens: Some(45_000),
            output_tokens: Some(1_000),
            reasoning_output_tokens: Some(0),
            updated_at: "2026-11-30T10:00:00Z".into(),
            ..TokenUsage::default()
        });
        assert_eq!(
            usage.parts,
            vec![
                (Part::CachedInput, 45_000),
                (Part::Input, 15_000),
                (Part::Output, 1_000),
            ]
        );
    }

    #[test]
    fn auto_compaction_shows_only_inside_the_window() {
        let report = |threshold| TokenUsage {
            used_tokens: 10,
            max_tokens: Some(200_000),
            auto_compact_threshold: Some(threshold),
            updated_at: "2026-11-30T10:00:00Z".into(),
            ..TokenUsage::default()
        };
        assert_eq!(usage_of(report(160_000)).auto_compact_at, Some(160_000));
        assert_eq!(usage_of(report(200_000)).auto_compact_at, None);
    }

    #[test]
    fn counts_the_cache_minutes_up() {
        let usage = usage_of(TokenUsage {
            used_tokens: 10,
            max_tokens: Some(100),
            prompt_cache_expires_at: Some("2026-11-30T10:05:00Z".into()),
            updated_at: "2026-11-30T10:00:00Z".into(),
            ..TokenUsage::default()
        });
        let at = |time: &str| usage.cache_minutes_left(time.parse().unwrap());
        assert_eq!(at("2026-11-30T10:02:30Z"), Some(3));
        assert_eq!(at("2026-11-30T10:04:00Z"), Some(1));
        assert_eq!(at("2026-11-30T10:05:00Z"), Some(0));
        assert_eq!(at("2026-11-30T10:09:00Z"), Some(0));
    }

    #[test]
    fn formats_token_counts_short() {
        let cases = [
            (0, "0"),
            (999, "999"),
            (1_000, "1k"),
            (1_200, "1.2k"),
            (12_345, "12.3k"),
            (200_000, "200k"),
            (999_949, "999.9k"),
            (999_950, "1M"),
            (1_200_000, "1.2M"),
        ];
        for (tokens, shown) in cases {
            assert_eq!(format_tokens(tokens), shown, "{tokens}");
        }
    }
}
