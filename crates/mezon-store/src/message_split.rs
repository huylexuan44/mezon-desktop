use gpui::App;
use mezon_client::transport::{
    MarkdownSpan, OutgoingEmoji as TransportEmoji, OutgoingHashtag as TransportHashtag,
    OutgoingHashtags, OutgoingMention as TransportMention, build_send_content,
    markdown_spans_protected, strip_markdown_protected,
};

use crate::account::AccountStore;
use crate::messages::{OutgoingContent, OutgoingEmoji, OutgoingHashtag, OutgoingMention};

pub const MESSAGE_CHAR_LIMIT: usize = 2048;
pub const MESSAGE_CHAR_LIMIT_PRO: usize = 4096;
pub const MESSAGE_FILE_LIMIT_MULTIPLIER: usize = 3;
pub const MESSAGE_MAX_PART_BYTES: usize = 3072;

const MIN_RETRY_TEXT_BYTES: usize = 256;
const MAX_RESPLIT_DEPTH: usize = 3;

pub fn message_char_limit(is_pro: bool) -> usize {
    if is_pro {
        MESSAGE_CHAR_LIMIT_PRO
    } else {
        MESSAGE_CHAR_LIMIT
    }
}

pub fn viewer_message_char_limit(cx: &App) -> usize {
    let is_pro = AccountStore::try_global(cx)
        .and_then(|store| {
            store
                .read(cx)
                .account
                .as_ref()
                .map(|account| account.pro_plan)
        })
        .unwrap_or(false);
    message_char_limit(is_pro)
}

fn protected_utf16_ranges(content: &OutgoingContent) -> Vec<(i32, i32)> {
    let mut protected =
        Vec::with_capacity(content.mentions.len() + content.hashtags.len() + content.emojis.len());
    protected.extend(content.mentions.iter().map(|m| (m.s, m.e)));
    protected.extend(content.hashtags.iter().map(|h| (h.s, h.e)));
    protected.extend(content.emojis.iter().map(|e| (e.s, e.e)));
    protected
}

pub fn parsed_char_count(text: &str, content: &OutgoingContent) -> usize {
    let protected = protected_utf16_ranges(content);
    strip_markdown_protected(text, &protected)
        .text
        .chars()
        .count()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingPart {
    pub text: String,
    pub content: OutgoingContent,
}

pub fn split_outgoing(
    text: &str,
    content: &OutgoingContent,
    limit: usize,
    max_bytes: usize,
) -> Vec<OutgoingPart> {
    let chars: Vec<char> = text.chars().collect();
    let u16_at = utf16_prefix_offsets(&chars);
    let protected = protected_utf16_ranges(content);
    let spans = markdown_spans_protected(text, &protected);

    let mut kept = vec![true; chars.len()];
    for span in &spans {
        if span.marker > 0 {
            let open_end = (span.start + span.marker).min(chars.len());
            for slot in &mut kept[span.start..open_end] {
                *slot = false;
            }
            let close_start = span.end.saturating_sub(span.marker);
            let close_end = span.end.min(chars.len());
            for slot in &mut kept[close_start..close_end] {
                *slot = false;
            }
        }
    }

    let kept_char_count = kept.iter().filter(|&&k| k).count();
    let has_byte_limit = max_bytes > 0;
    if limit == 0
        || (kept_char_count <= limit
            && (!has_byte_limit || part_json_bytes(text, content) <= max_bytes))
    {
        return vec![OutgoingPart {
            text: text.to_string(),
            content: content.clone(),
        }];
    }

    let mut marker_spans: Vec<MarkdownSpan> =
        spans.iter().copied().filter(|s| s.marker > 0).collect();
    marker_spans.sort_by_key(|s| (s.start, s.end));
    marker_spans.dedup_by(|a, b| a.start == b.start && a.end == b.end);

    let atomic = build_atomic_ranges(&chars, &u16_at, &protected, &spans);
    let ctx = SplitContext {
        text,
        content,
        chars: &chars,
        u16_at: &u16_at,
        kept: &kept,
        marker_spans: &marker_spans,
        atomic: &atomic,
        limit,
        max_bytes,
        has_byte_limit,
    };

    split_at_budget(
        &ctx,
        if has_byte_limit {
            Some(max_bytes)
        } else {
            None
        },
        0,
    )
}

struct SplitContext<'a> {
    text: &'a str,
    content: &'a OutgoingContent,
    chars: &'a [char],
    u16_at: &'a [i32],
    kept: &'a [bool],
    marker_spans: &'a [MarkdownSpan],
    atomic: &'a [(usize, usize)],
    limit: usize,
    max_bytes: usize,
    has_byte_limit: bool,
}

fn utf16_prefix_offsets(chars: &[char]) -> Vec<i32> {
    let mut out = Vec::with_capacity(chars.len() + 1);
    let mut acc = 0i32;
    for ch in chars {
        out.push(acc);
        acc += ch.len_utf16() as i32;
    }
    out.push(acc);
    out
}

fn labelled_link_range(chars: &[char], start: usize, end: usize) -> Option<(usize, usize)> {
    if start < 3 || end <= start || end >= chars.len() {
        return None;
    }
    if chars[start - 2] != ']' || chars[start - 1] != '(' || chars[end] != ')' {
        return None;
    }
    let mut open = None;
    let mut i = start - 3;
    loop {
        let ch = chars[i];
        if ch == '[' {
            open = Some(i);
            break;
        }
        if ch == ']' || ch == '\n' {
            break;
        }
        if i == 0 {
            break;
        }
        i -= 1;
    }
    let open = open?;
    if open > 0 && chars[open - 1] == '!' {
        return None;
    }
    if !chars[open + 1..start - 2]
        .iter()
        .any(|c| !c.is_whitespace())
    {
        return None;
    }
    Some((open, end + 1))
}

fn build_atomic_ranges(
    chars: &[char],
    u16_at: &[i32],
    protected: &[(i32, i32)],
    spans: &[MarkdownSpan],
) -> Vec<(usize, usize)> {
    let n = chars.len();
    let u16_total = *u16_at.last().unwrap_or(&0);
    let mut raw = Vec::new();

    for &(s, e) in protected {
        if s < 0 || e <= s || e > u16_total {
            continue;
        }
        let cs = u16_at
            .binary_search(&s)
            .unwrap_or_else(|idx| idx.saturating_sub(1))
            .min(n);
        let ce = u16_at.binary_search(&e).unwrap_or_else(|idx| idx).min(n);
        if cs < ce && ce <= n {
            raw.push((cs, ce));
        }
    }

    for span in spans {
        if span.marker == 0 {
            if span.start < span.end && span.end <= n {
                if matches!(span.kind, "lk" | "lk_yt" | "lk_fb" | "lk_tt")
                    && let Some((open, close_end)) =
                        labelled_link_range(chars, span.start, span.end)
                {
                    raw.push((open, close_end));
                } else {
                    raw.push((span.start, span.end));
                }
            }
        } else {
            let open_end = (span.start + span.marker + 1).min(span.end);
            if span.start < open_end && open_end <= n {
                raw.push((span.start, open_end));
            }
            let close_start = span.end.saturating_sub(span.marker + 1).max(span.start);
            if close_start < span.end && span.end <= n {
                raw.push((close_start, span.end));
            }
        }
    }

    raw.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(raw.len());
    for (s, e) in raw {
        if let Some(last) = merged.last_mut()
            && s < last.1
        {
            last.1 = last.1.max(e);
            continue;
        }
        merged.push((s, e));
    }
    merged
}

fn index_within_limits(
    chars: &[char],
    kept: &[bool],
    start: usize,
    limit: usize,
    text_budget: Option<usize>,
) -> usize {
    let byte_limit = text_budget.filter(|&b| b > 0);
    let mut idx = start;
    let mut count = 0usize;
    let mut bytes = 0usize;
    while idx < chars.len() {
        if !kept[idx] {
            idx += 1;
            continue;
        }
        if count >= limit {
            break;
        }
        let char_bytes = chars[idx].len_utf8();
        if byte_limit.is_some_and(|b| bytes + char_bytes > b) {
            break;
        }
        bytes += char_bytes;
        count += 1;
        idx += 1;
    }
    if count == 0 && idx < chars.len() {
        idx += 1;
        while idx < chars.len() && !kept[idx] {
            idx += 1;
        }
    }
    idx
}

fn has_kept_non_whitespace(chars: &[char], kept: &[bool], start: usize, end: usize) -> bool {
    (start..end).any(|i| kept[i] && !chars[i].is_whitespace())
}

fn find_paragraph_break(chars: &[char], start: usize, scan_limit: usize) -> Option<(usize, usize)> {
    let mut para_end = None;
    let mut para_next = None;
    let mut i = start + 1;
    while i <= scan_limit {
        if chars[i] == '\n' {
            let mut j = i + 1;
            let mut found_blank = false;
            while j < chars.len() {
                let mut k = j;
                while k < chars.len() && matches!(chars[k], ' ' | '\t' | '\r') {
                    k += 1;
                }
                if k < chars.len() && chars[k] == '\n' {
                    found_blank = true;
                    j = k + 1;
                } else {
                    break;
                }
            }
            if found_blank {
                para_end = Some(i);
                para_next = Some(j);
                i = j;
                continue;
            }
        }
        i += 1;
    }
    para_end.zip(para_next)
}

fn find_last_match_break(
    chars: &[char],
    start: usize,
    scan_limit: usize,
    predicate: impl Fn(char) -> bool,
) -> Option<(usize, usize)> {
    for i in (start + 1..=scan_limit).rev() {
        if predicate(chars[i]) {
            return Some((i, i + 1));
        }
    }
    None
}

fn split_ranges(
    chars: &[char],
    kept: &[bool],
    limit: usize,
    atomic: &[(usize, usize)],
    text_budget: Option<usize>,
) -> Vec<(usize, usize)> {
    if limit == 0 || index_within_limits(chars, kept, 0, limit, text_budget) >= chars.len() {
        return vec![(0, chars.len())];
    }

    let mut ranges = Vec::new();
    let mut start = 0usize;

    while start < chars.len() {
        let max_end = index_within_limits(chars, kept, start, limit, text_budget);
        if max_end >= chars.len() {
            if has_kept_non_whitespace(chars, kept, start, chars.len()) {
                ranges.push((start, chars.len()));
            }
            break;
        }

        let scan_limit = max_end.min(chars.len() - 1);
        let (mut end, mut next) = find_paragraph_break(chars, start, scan_limit)
            .or_else(|| find_last_match_break(chars, start, scan_limit, |ch| ch == '\n'))
            .or_else(|| {
                find_last_match_break(chars, start, scan_limit, |ch| ch == ' ' || ch == '\t')
            })
            .unwrap_or((max_end, max_end));

        loop {
            let mut min_start = None;
            let mut max_atomic_end = None;

            for &(s, e) in atomic {
                if s < end && end < e {
                    if s <= start {
                        max_atomic_end = Some(max_atomic_end.map_or(e, |cur: usize| cur.max(e)));
                    } else {
                        min_start = Some(min_start.map_or(s, |cur: usize| cur.min(s)));
                    }
                }
            }

            if let Some(atomic_end) = max_atomic_end {
                end = atomic_end;
                next = atomic_end;
                break;
            }

            if let Some(atomic_start) = min_start {
                end = atomic_start;
                next = atomic_start;
                continue;
            }

            break;
        }

        if has_kept_non_whitespace(chars, kept, start, end) {
            ranges.push((start, end));
        }
        start = next;
    }

    ranges
}

fn kept_utf8_bytes(chars: &[char], kept: &[bool], start: usize, end: usize) -> usize {
    (start..end)
        .filter(|&i| kept[i])
        .map(|i| chars[i].len_utf8())
        .sum()
}

fn part_json_bytes(text: &str, content: &OutgoingContent) -> usize {
    let mentions: Vec<TransportMention> = content
        .mentions
        .iter()
        .cloned()
        .map(OutgoingMention::into_transport)
        .collect();
    let hashtags: Vec<TransportHashtag> = content
        .hashtags
        .iter()
        .cloned()
        .map(OutgoingHashtag::into_transport)
        .collect();
    let emojis: Vec<TransportEmoji> = content
        .emojis
        .iter()
        .cloned()
        .map(OutgoingEmoji::into_transport)
        .collect();
    let sent = build_send_content(
        text,
        &mentions,
        &OutgoingHashtags::new(hashtags, Vec::new()),
        &emojis,
    );
    let mentions_len = serde_json::to_string(&mentions)
        .map(|s| s.len())
        .unwrap_or(2);
    sent.json.len() + mentions_len
}

fn is_style_span(span: MarkdownSpan) -> bool {
    matches!(span.kind, "b" | "i" | "st" | "u")
}

fn part_has_span_interior(
    ctx: &SplitContext<'_>,
    span: MarkdownSpan,
    r_start: usize,
    r_end: usize,
) -> bool {
    let lo = r_start.max(span.start + span.marker);
    let hi = r_end.min(span.end - span.marker);
    lo < hi && has_kept_non_whitespace(ctx.chars, ctx.kept, lo, hi)
}

fn build_part(ctx: &SplitContext<'_>, r_start: usize, r_end: usize) -> (OutgoingPart, usize) {
    let mut dropped = vec![false; r_end - r_start];
    let mut openers = Vec::new();
    let mut closers = Vec::new();
    let mut body_end = r_end;
    let mut trimmed_tail_opener = false;

    for &span in ctx.marker_spans {
        if span.start < r_start && r_start < span.end {
            if part_has_span_interior(ctx, span, r_start, r_end) {
                openers.push(span);
            } else {
                let c_start = (span.end - span.marker).max(r_start);
                let c_end = span.end.min(r_end);
                for i in c_start..c_end {
                    dropped[i - r_start] = true;
                }
            }
        }
        if span.start < r_end && r_end < span.end {
            if part_has_span_interior(ctx, span, r_start, r_end) {
                closers.push(span);
            } else if span.start >= r_start {
                body_end = body_end.min(span.start);
                trimmed_tail_opener = true;
            }
        }
    }
    closers.reverse();

    if openers.iter().any(|span| is_style_span(*span)) {
        for i in r_start..body_end {
            if !ctx.chars[i].is_whitespace() {
                break;
            }
            dropped[i - r_start] = true;
        }
    }

    if !closers.is_empty() || trimmed_tail_opener {
        while body_end > r_start && ctx.chars[body_end - 1].is_whitespace() {
            body_end -= 1;
        }
    }

    let mut part_text = String::new();
    let mut opener_u16 = 0i32;
    for span in &openers {
        for &ch in &ctx.chars[span.start..span.start + span.marker] {
            part_text.push(ch);
            opener_u16 += ch.len_utf16() as i32;
        }
    }
    let body_starts_with_backtick = (r_start..body_end)
        .find(|&i| !dropped[i - r_start])
        .is_some_and(|i| ctx.chars[i] == '`');
    if openers.last().is_some_and(|span| span.kind == "pre") && body_starts_with_backtick {
        part_text.push('\n');
        opener_u16 += 1;
    }

    let mut kept_bytes = 0usize;
    let mut dropped_u16 = 0i32;
    let mut dropped_u16_prefix = Vec::with_capacity(body_end - r_start + 1);
    for i in r_start..body_end {
        dropped_u16_prefix.push(dropped_u16);
        let ch = ctx.chars[i];
        if dropped[i - r_start] {
            dropped_u16 += ch.len_utf16() as i32;
        } else {
            part_text.push(ch);
            if ctx.kept[i] {
                kept_bytes += ch.len_utf8();
            }
        }
    }
    dropped_u16_prefix.push(dropped_u16);

    if closers.first().is_some_and(|span| span.kind == "pre") && part_text.ends_with('`') {
        part_text.push('\n');
    }
    for span in &closers {
        for &ch in &ctx.chars[span.end - span.marker..span.end] {
            part_text.push(ch);
        }
    }

    let r_start_u16 = ctx.u16_at[r_start];
    let body_end_u16 = ctx.u16_at[body_end];
    let u16_slice = &ctx.u16_at[r_start..=body_end];
    let remap_offset = |off: i32, is_end: bool| -> i32 {
        let local_char = u16_slice
            .binary_search(&off)
            .unwrap_or_else(|idx| if is_end { idx } else { idx.saturating_sub(1) });
        off - r_start_u16 + opener_u16 - dropped_u16_prefix[local_char]
    };

    let mentions = ctx
        .content
        .mentions
        .iter()
        .filter(|m| m.s >= r_start_u16 && m.e <= body_end_u16)
        .map(|m| OutgoingMention {
            s: remap_offset(m.s, false),
            e: remap_offset(m.e, true),
            ..m.clone()
        })
        .collect();
    let hashtags = ctx
        .content
        .hashtags
        .iter()
        .filter(|h| h.s >= r_start_u16 && h.e <= body_end_u16)
        .map(|h| OutgoingHashtag {
            s: remap_offset(h.s, false),
            e: remap_offset(h.e, true),
            ..h.clone()
        })
        .collect();
    let emojis = ctx
        .content
        .emojis
        .iter()
        .filter(|e| e.s >= r_start_u16 && e.e <= body_end_u16)
        .map(|e| OutgoingEmoji {
            s: remap_offset(e.s, false),
            e: remap_offset(e.e, true),
            ..e.clone()
        })
        .collect();

    (
        OutgoingPart {
            text: part_text,
            content: OutgoingContent {
                mentions,
                hashtags,
                emojis,
            },
        },
        kept_bytes,
    )
}

fn split_at_budget(
    ctx: &SplitContext<'_>,
    text_budget: Option<usize>,
    depth: usize,
) -> Vec<OutgoingPart> {
    let ranges = split_ranges(ctx.chars, ctx.kept, ctx.limit, ctx.atomic, text_budget);
    if ranges.len() == 1 && ranges[0] == (0, ctx.chars.len()) {
        if !ctx.has_byte_limit || depth >= MAX_RESPLIT_DEPTH {
            return vec![OutgoingPart {
                text: ctx.text.to_string(),
                content: ctx.content.clone(),
            }];
        }
        let json_bytes = part_json_bytes(ctx.text, ctx.content);
        if json_bytes <= ctx.max_bytes {
            return vec![OutgoingPart {
                text: ctx.text.to_string(),
                content: ctx.content.clone(),
            }];
        }
        let kept_bytes = kept_utf8_bytes(ctx.chars, ctx.kept, 0, ctx.chars.len());
        let overhead = json_bytes.saturating_sub(kept_bytes);
        let next_budget = ctx
            .max_bytes
            .saturating_sub(overhead)
            .max(MIN_RETRY_TEXT_BYTES);
        if text_budget.is_some_and(|b| next_budget >= b) {
            return vec![OutgoingPart {
                text: ctx.text.to_string(),
                content: ctx.content.clone(),
            }];
        }
        return split_at_budget(ctx, Some(next_budget), depth + 1);
    }

    let built: Vec<(OutgoingPart, usize)> = ranges
        .iter()
        .map(|&(start, end)| build_part(ctx, start, end))
        .collect();

    if !ctx.has_byte_limit || depth >= MAX_RESPLIT_DEPTH {
        return built.into_iter().map(|(part, _)| part).collect();
    }

    let mut next_budget: Option<usize> = None;
    for (part, part_kept_bytes) in &built {
        let json_bytes = part_json_bytes(&part.text, &part.content);
        if json_bytes <= ctx.max_bytes {
            continue;
        }
        let overhead = json_bytes.saturating_sub(*part_kept_bytes);
        let part_budget = ctx
            .max_bytes
            .saturating_sub(overhead)
            .max(MIN_RETRY_TEXT_BYTES);
        next_budget = Some(next_budget.map_or(part_budget, |cur| cur.min(part_budget)));
    }

    match next_budget {
        Some(budget) if text_budget.is_none_or(|b| budget < b) => {
            split_at_budget(ctx, Some(budget), depth + 1)
        }
        _ => built.into_iter().map(|(part, _)| part).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mezon_client::transport::strip_markdown;

    fn utf16_slice(text: &str, s: i32, e: i32) -> String {
        let units: Vec<u16> = text.encode_utf16().collect();
        String::from_utf16(&units[s as usize..e as usize]).unwrap()
    }

    #[test]
    fn message_char_limit_values() {
        assert_eq!(MESSAGE_CHAR_LIMIT, 2048);
        assert_eq!(MESSAGE_CHAR_LIMIT_PRO, 4096);
        assert_eq!(MESSAGE_FILE_LIMIT_MULTIPLIER, 3);
        assert_eq!(MESSAGE_MAX_PART_BYTES, 3072);
        assert_eq!(message_char_limit(false), 2048);
        assert_eq!(message_char_limit(true), 4096);
    }

    #[test]
    fn under_limit_returns_single_identical_part() {
        let content = OutgoingContent {
            mentions: vec![OutgoingMention {
                user_id: "u1".into(),
                display: "@alice".into(),
                s: 0,
                e: 6,
                ..Default::default()
            }],
            ..Default::default()
        };
        let exact = format!("@alice {}", "a".repeat(MESSAGE_CHAR_LIMIT - 7));
        let parts = split_outgoing(&exact, &content, MESSAGE_CHAR_LIMIT, MESSAGE_MAX_PART_BYTES);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].text, exact);
        assert_eq!(parts[0].content, content);

        let over = "x".repeat(5000);
        let unlimited = split_outgoing(&over, &OutgoingContent::default(), 0, 0);
        assert_eq!(unlimited.len(), 1);
        assert_eq!(unlimited[0].text, over);
    }

    #[test]
    fn prefers_paragraph_then_line_then_space_then_hard_cut() {
        let p1 = "a".repeat(900);
        let p2 = "b".repeat(900);
        let p3 = "c".repeat(900);
        let para_text = format!("{p1}\n\n{p2}\n\n{p3}");
        let para_parts = split_outgoing(&para_text, &OutgoingContent::default(), 2048, 0);
        assert_eq!(para_parts.len(), 2);
        assert_eq!(para_parts[0].text, format!("{p1}\n\n{p2}"));
        assert_eq!(para_parts[1].text, p3);

        let blank_text = format!("{}\n  \n\t\n\r\n{}", "a".repeat(12), "b".repeat(12));
        let blank_parts = split_outgoing(&blank_text, &OutgoingContent::default(), 20, 0);
        assert_eq!(blank_parts.len(), 2);
        assert_eq!(blank_parts[0].text, "a".repeat(12));
        assert_eq!(blank_parts[1].text, "b".repeat(12));

        let line1 = "a".repeat(1200);
        let line2 = "b".repeat(1200);
        let line_parts = split_outgoing(
            &format!("{line1}\n{line2}"),
            &OutgoingContent::default(),
            2048,
            0,
        );
        assert_eq!(line_parts.len(), 2);
        assert_eq!(line_parts[0].text, line1);
        assert_eq!(line_parts[1].text, line2);

        let words1 = format!("{} {}", "w".repeat(1500), "x".repeat(300));
        let words2 = "y".repeat(600);
        let space_parts = split_outgoing(
            &format!("{words1}\t{words2}"),
            &OutgoingContent::default(),
            2048,
            0,
        );
        assert_eq!(space_parts.len(), 2);
        assert_eq!(space_parts[0].text, words1);
        assert_eq!(space_parts[1].text, words2);

        let hard_text = "😀".repeat(2049);
        let hard_parts = split_outgoing(&hard_text, &OutgoingContent::default(), 2048, 0);
        assert_eq!(hard_parts.len(), 2);
        assert_eq!(hard_parts[0].text, "😀".repeat(2048));
        assert_eq!(hard_parts[1].text, "😀");
    }

    #[test]
    fn never_cuts_mention_emoji_hashtag_or_link_and_rebases_offsets() {
        let prefix = "hello 😀 ";
        let mention = "@alice_wonder";
        let mid = " ";
        let hashtag = "#general-chat";
        let mid2 = " ";
        let emoji = ":party_blob:";
        let tail = " https://example.com/some/very/long/path";
        let text = format!("{prefix}{mention}{mid}{hashtag}{mid2}{emoji}{tail}");

        let m_s = prefix.encode_utf16().count() as i32;
        let m_e = m_s + mention.encode_utf16().count() as i32;
        let h_s = m_e + mid.encode_utf16().count() as i32;
        let h_e = h_s + hashtag.encode_utf16().count() as i32;
        let e_s = h_e + mid2.encode_utf16().count() as i32;
        let e_e = e_s + emoji.encode_utf16().count() as i32;

        let content = OutgoingContent {
            mentions: vec![OutgoingMention {
                user_id: "u1".into(),
                display: mention.into(),
                s: m_s,
                e: m_e,
                ..Default::default()
            }],
            hashtags: vec![OutgoingHashtag {
                channel_id: "c1".into(),
                s: h_s,
                e: h_e,
            }],
            emojis: vec![OutgoingEmoji {
                emoji_id: "em1".into(),
                s: e_s,
                e: e_e,
            }],
        };

        let parts = split_outgoing(&text, &content, 16, 0);
        assert!(parts.len() >= 3);

        let joined: String = parts.iter().map(|p| p.text.as_str()).collect();
        assert!(joined.contains(mention));
        assert!(joined.contains(hashtag));
        assert!(joined.contains(emoji));
        assert!(joined.contains("https://example.com/some/very/long/path"));

        let m_part = parts
            .iter()
            .find(|p| !p.content.mentions.is_empty())
            .unwrap();
        let m = &m_part.content.mentions[0];
        assert_eq!(utf16_slice(&m_part.text, m.s, m.e), mention);

        let h_part = parts
            .iter()
            .find(|p| !p.content.hashtags.is_empty())
            .unwrap();
        let h = &h_part.content.hashtags[0];
        assert_eq!(utf16_slice(&h_part.text, h.s, h.e), hashtag);

        let e_part = parts.iter().find(|p| !p.content.emojis.is_empty()).unwrap();
        let e = &e_part.content.emojis[0];
        assert_eq!(utf16_slice(&e_part.text, e.s, e.e), emoji);

        assert!(
            parts
                .iter()
                .any(|p| p.text.contains("https://example.com/some/very/long/path"))
        );

        let long_mention = format!("@{}", "m".repeat(30));
        let oversized = split_outgoing(
            &format!("{long_mention} tail"),
            &OutgoingContent {
                mentions: vec![OutgoingMention {
                    user_id: "u1".into(),
                    display: long_mention.clone(),
                    s: 0,
                    e: long_mention.encode_utf16().count() as i32,
                    ..Default::default()
                }],
                ..Default::default()
            },
            10,
            0,
        );
        assert_eq!(oversized.len(), 2);
        assert_eq!(oversized[0].text, long_mention);
        assert_eq!(oversized[0].content.mentions[0].s, 0);
        assert_eq!(oversized[0].content.mentions[0].e, 31);
        assert_eq!(oversized[1].text, " tail");
        assert!(oversized[1].content.mentions.is_empty());
    }

    #[test]
    fn limit_counts_parsed_chars_excluding_markdown_markers() {
        let inner = "a".repeat(2048);
        let wrapped = format!("**{inner}**");
        let empty = OutgoingContent::default();
        assert_eq!(parsed_char_count(&wrapped, &empty), 2048);

        let parts = split_outgoing(&wrapped, &empty, 2048, MESSAGE_MAX_PART_BYTES);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].text, wrapped);
    }

    #[test]
    fn code_block_with_blank_line_recloses_and_reopens_fences() {
        let p1 = "a".repeat(1200);
        let p2 = "b".repeat(1200);
        let text = format!("```{p1}\n\n{p2}```");

        let parts = split_outgoing(&text, &OutgoingContent::default(), 2048, 0);
        assert_eq!(parts.len(), 2);
        assert!(parts[0].text.starts_with("```"));
        assert!(parts[0].text.ends_with("```"));
        assert!(parts[1].text.starts_with("```"));
        assert!(parts[1].text.ends_with("```"));

        let s0 = strip_markdown_protected(&parts[0].text, &[]);
        let s1 = strip_markdown_protected(&parts[1].text, &[]);
        assert_eq!(s0.text, p1);
        assert_eq!(s1.text, p2);
        assert_eq!(s0.markdowns.len(), 1);
        assert_eq!(s0.markdowns[0].kind, "pre");
        assert_eq!(s1.markdowns.len(), 1);
        assert_eq!(s1.markdowns[0].kind, "pre");
    }

    #[test]
    fn bold_span_cut_on_single_long_line_reparses_balanced() {
        let w1 = "a".repeat(1200);
        let w2 = "b".repeat(1200);
        let spaced = format!("**{w1} {w2}**");
        let parts = split_outgoing(&spaced, &OutgoingContent::default(), 2048, 0);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].text, format!("**{w1}**"));
        assert_eq!(parts[1].text, format!("**{w2}**"));

        for (part, expected) in parts.iter().zip([w1.as_str(), w2.as_str()]) {
            let stripped = strip_markdown(&part.text);
            assert_eq!(stripped.text, expected);
            assert_eq!(stripped.markdowns.len(), 1);
            assert_eq!(stripped.markdowns[0].kind, "b");
        }

        let solid = format!("***{}***", "x".repeat(30));
        let solid_parts = split_outgoing(&solid, &OutgoingContent::default(), 12, 0);
        assert!(solid_parts.len() >= 2);
        for part in &solid_parts {
            let stripped = strip_markdown(&part.text);
            assert_eq!(stripped.markdowns.len(), 2);
            assert_eq!(stripped.markdowns[0].kind, "b");
            assert_eq!(stripped.markdowns[1].kind, "i");
        }
    }

    #[test]
    fn multibyte_text_splits_within_max_part_bytes() {
        let text = "ế".repeat(2048);
        let empty = OutgoingContent::default();
        let parts = split_outgoing(&text, &empty, 2048, MESSAGE_MAX_PART_BYTES);

        assert!(parts.len() > 1);
        let mut reassembled = String::new();
        for part in &parts {
            assert!(!part.text.trim().is_empty());
            assert!(part_json_bytes(&part.text, &part.content) <= MESSAGE_MAX_PART_BYTES);
            reassembled.push_str(&strip_markdown(&part.text).text);
        }
        assert_eq!(reassembled, text);

        let spaced_vi = "đẹp đẽ ửng đỏ ươm ướt ầm ĩ ếch ộp ủ rũ "
            .repeat(55)
            .chars()
            .take(2000)
            .collect::<String>()
            .trim()
            .to_string();
        let spaced_parts = split_outgoing(&spaced_vi, &empty, 2048, MESSAGE_MAX_PART_BYTES);
        assert!(spaced_parts.len() > 1);
        for part in &spaced_parts {
            assert!(part_json_bytes(&part.text, &part.content) <= MESSAGE_MAX_PART_BYTES);
        }
        let joined_vi: Vec<&str> = spaced_parts.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(joined_vi.join(" "), spaced_vi);

        let mut mention_words = Vec::new();
        let mut mentions = Vec::new();
        let mut u16_cursor = 0i32;
        for idx in 0..30 {
            let word = format!("@user_{idx:03}");
            let len = word.encode_utf16().count() as i32;
            mentions.push(OutgoingMention {
                user_id: format!("uid_{idx}_very_long_identifier"),
                display: word.clone(),
                s: u16_cursor,
                e: u16_cursor + len,
                ..Default::default()
            });
            let segment = format!("{word} hello world padding");
            u16_cursor += segment.encode_utf16().count() as i32 + 1;
            mention_words.push(segment);
        }
        let mention_text = mention_words.join(" ");
        let mention_content = OutgoingContent {
            mentions,
            ..Default::default()
        };
        let mention_parts = split_outgoing(
            &mention_text,
            &mention_content,
            2048,
            MESSAGE_MAX_PART_BYTES,
        );
        assert!(mention_parts.len() > 1);
        for part in &mention_parts {
            assert!(part_json_bytes(&part.text, &part.content) <= MESSAGE_MAX_PART_BYTES);
        }
    }

    #[test]
    fn empty_closer_side_drops_closer_and_keeps_mention_offsets() {
        let head = format!("```{}\n\n```\n", "a".repeat(1500));
        let mention = "@bob";
        let tail = format!("{mention} {}", "b".repeat(1000));
        let text = format!("{head}{tail}");
        let m_s = head.encode_utf16().count() as i32;
        let m_e = m_s + mention.encode_utf16().count() as i32;
        let content = OutgoingContent {
            mentions: vec![OutgoingMention {
                user_id: "u1".into(),
                display: mention.into(),
                s: m_s,
                e: m_e,
                ..Default::default()
            }],
            ..Default::default()
        };

        let parts = split_outgoing(&text, &content, 2048, 0);
        assert_eq!(parts.len(), 2);
        assert!(!parts[0].text.contains("``````"));
        assert!(!parts[1].text.contains("``````"));

        let s0 = strip_markdown_protected(&parts[0].text, &[]);
        assert_eq!(s0.text, "a".repeat(1500));
        assert_eq!(s0.markdowns.len(), 1);
        assert_eq!(s0.markdowns[0].kind, "pre");

        let s1 = strip_markdown_protected(
            &parts[1].text,
            &[(
                parts[1].content.mentions[0].s,
                parts[1].content.mentions[0].e,
            )],
        );
        assert!(s1.markdowns.is_empty());
        assert_eq!(s1.text, format!("\n{tail}"));
        let m = &parts[1].content.mentions[0];
        assert_eq!(utf16_slice(&parts[1].text, m.s, m.e), mention);
    }

    #[test]
    fn empty_opener_side_drops_trailing_opener_and_reopens_in_next_part() {
        let text = format!("{}\n``` \n\n{}```", "a".repeat(1000), "c".repeat(1500));
        let parts = split_outgoing(&text, &OutgoingContent::default(), 2048, 0);
        assert_eq!(parts.len(), 2);
        assert!(!parts[0].text.contains("``````"));
        assert!(!parts[1].text.contains("``````"));

        let s0 = strip_markdown_protected(&parts[0].text, &[]);
        assert_eq!(s0.text, "a".repeat(1000));
        assert!(s0.markdowns.is_empty());

        let s1 = strip_markdown_protected(&parts[1].text, &[]);
        assert_eq!(s1.text, "c".repeat(1500));
        assert_eq!(s1.markdowns.len(), 1);
        assert_eq!(s1.markdowns[0].kind, "pre");
    }

    #[test]
    fn reopened_style_skips_leading_whitespace_after_double_space_cut() {
        let text = format!("**{}  {}**", "a".repeat(1499), "b".repeat(1500));
        let parts = split_outgoing(&text, &OutgoingContent::default(), 1500, 0);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[1].text, format!("**{}**", "b".repeat(1500)));
        for part in &parts {
            let stripped = strip_markdown(&part.text);
            assert_eq!(stripped.markdowns.len(), 1);
            assert_eq!(stripped.markdowns[0].kind, "b");
            assert!(!stripped.text.contains('*'));
        }
    }

    #[test]
    fn reopened_underline_style_strips_cleanly_across_part_boundary() {
        let text = format!("__{}  {}__", "a".repeat(1499), "b".repeat(1500));
        let parts = split_outgoing(&text, &OutgoingContent::default(), 1500, 0);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[1].text, format!("__{}__", "b".repeat(1500)));
        for part in &parts {
            let stripped = strip_markdown(&part.text);
            assert_eq!(stripped.markdowns.len(), 1);
            assert_eq!(stripped.markdowns[0].kind, "u");
            assert!(!stripped.text.contains('_'));
        }
    }

    #[test]
    fn whitespace_only_tail_collapses_to_one_shortened_part() {
        let text = format!("```{}\n\n{}\n```", "a".repeat(1000), " ".repeat(1200));
        let parts = split_outgoing(&text, &OutgoingContent::default(), 2048, 0);
        assert_eq!(parts.len(), 1);
        assert_ne!(parts[0].text, text);
        assert_eq!(strip_markdown(&parts[0].text).text, "a".repeat(1000));
    }

    #[test]
    fn code_block_cut_keeps_indent_and_never_glues_fences_to_backticks() {
        let line1 = format!("    let a = `{}`", "a".repeat(1180));
        let line2 = format!("    let b = {}", "b".repeat(1180));
        let text = format!("```\n{line1}\n{line2}\n```");
        let parts = split_outgoing(&text, &OutgoingContent::default(), 2048, 0);
        assert_eq!(parts.len(), 2);
        assert!(!parts[0].text.contains("````"));
        assert!(parts[1].text.starts_with("```    let b"));
        for part in &parts {
            let stripped = strip_markdown(&part.text);
            assert_eq!(stripped.markdowns.len(), 1);
            assert_eq!(stripped.markdowns[0].kind, "pre");
            let pre_end = stripped.markdowns[0].e as usize;
            assert_eq!(pre_end, stripped.text.encode_utf16().count());
        }

        let reopen = format!("```{}\n`{}```", "c".repeat(1500), "d".repeat(1000));
        let reopen_parts = split_outgoing(&reopen, &OutgoingContent::default(), 2048, 0);
        assert_eq!(reopen_parts.len(), 2);
        assert!(reopen_parts[1].text.starts_with("```\n`"));
        let stripped = strip_markdown(&reopen_parts[1].text);
        assert_eq!(stripped.markdowns.len(), 1);
        assert_eq!(stripped.markdowns[0].kind, "pre");
    }

    #[test]
    fn split_outgoing_keeps_labelled_link_atomic() {
        let link = "[click here for the full documentation](https://mezon.ai/docs/guide)";
        let prefix = format!("{} ", "a".repeat(25));
        let suffix = format!(" {}", "b".repeat(25));
        let text = format!("{prefix}{link}{suffix}");
        let parts = split_outgoing(&text, &OutgoingContent::default(), 70, 0);
        assert!(parts.len() >= 2);
        assert!(
            parts.iter().any(|p| p.text.contains(link)),
            "labelled link was split across parts: {parts:?}"
        );
    }
}
