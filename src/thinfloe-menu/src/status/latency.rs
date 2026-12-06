//! The latency element: the round trip to each ping target over the last
//! five minutes, one line per target in the target's colour, with a time axis
//! as the traffic graph's and a millisecond axis up to the largest round trip
//! in the window. A lost ping is a gap in the line with a short mark at the
//! top edge, a second without a ping is a gap; a target that never answered
//! has no line. The legend (colour, name, last value as `probe::ping_text`
//! says it) is below the graph in `2x2`, beside it in `3x1`; in `2x1` only
//! the newest values stand in the plot, as many as fit. The fourth line, the
//! remote desktop, is the TCP round trip of the session the menu started
//! (`Data.remote`), with the same legend and no jitter figure.

use super::connection::colour as tone_colour;
use super::network::{Frame, axis_colour, frame, grid_colour, minute_ticks};
use super::{Data, Element, Size, Source, background, cell_height, sizes_for};
use crate::brand::{StatusSizes, role};
use crate::probe::{self, Sample, TargetKind, TargetStat};
use egui::epaint::Galley;
use egui::{Align2, Color32, FontId, Pos2, Rect, Shape, Stroke, pos2, vec2};
use shadcn_egui::Theme;
use std::borrow::Cow;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct Latency;

const SIZES: &[Size] = &[Size { w: 2, h: 2 }, Size { w: 3, h: 1 }, Size { w: 2, h: 1 }];

/// The unit of the axis, above its ticks.
const UNIT: &str = "ms";
/// Room kept for the widest tick label (`6000`), so the plot does not move.
const TICK_CHARS: usize = 4;
/// The advance of the monospace font in em (Hack: 1233 of 2048 units).
const MONO_ADVANCE: f32 = 1233.0 / 2048.0;
/// A line of axis text, in times its size.
const AXIS_LINE: f32 = 1.2;
/// The width of a line, and so how far it stays from the plot's edge.
const LINE_WIDTH: f32 = 1.5;
const INSET: f32 = LINE_WIDTH / 2.0;
/// The mark of a lost ping, in times the axis text size.
const MARK_LEN: f32 = 1.0;
/// The legend's colour mark, in times the axis text size.
const SWATCH: f32 = 0.7;
/// A label's backing over the lines, as a fraction of its colour.
const BACKING_ALPHA: f32 = 0.8;
/// The lowest and highest top the axis gets, in ms.
const MIN_TOP_MS: f64 = 1.0;
const MAX_TOP_MS: f64 = 5000.0;

/// The colour of a target's line, legend mark and value: four different
/// colours of the theme.
pub fn colour(t: &Theme, kind: TargetKind) -> Color32 {
    match kind {
        TargetKind::Gateway => t.palette().primary,
        TargetKind::VpnEndpoint => t.role(role::GOOD),
        TargetKind::VpnDns => t.role(role::WARN),
        TargetKind::Remote => t.role(role::ALERT),
    }
}

/// Axis ticks for a graph whose highest round trip is `peak` ms: 0 and up to
/// three equal steps of 1, 2 or 5 times a power of ten, the last at or above
/// the peak (and at least 1 ms, at most 6000 ms). No label is longer than
/// four characters; the last value is the top of the graph.
pub fn ms_ticks(peak: f64) -> Vec<f64> {
    let top = if peak.is_finite() { peak } else { 0.0 }.clamp(MIN_TOP_MS, MAX_TOP_MS);
    let mut exp = 0i32;
    loop {
        let unit = 10f64.powi(exp);
        for m in [1.0, 2.0, 5.0] {
            let step = m * unit;
            let n = (top / step - 1e-9).ceil().max(1.0);
            if n <= 3.0 {
                return (0..=n as usize).map(|i| i as f64 * step).collect();
            }
        }
        exp += 1;
    }
}

fn backing_colour(t: &Theme) -> Color32 {
    t.palette().card.gamma_multiply(BACKING_ALPHA)
}

fn tick_gap(m: &StatusSizes) -> f32 {
    0.4 * m.axis
}

/// A coordinate for a line one point wide, on the middle of a pixel, kept
/// inside `lo..=hi`.
fn crisp(v: f32, lo: f32, hi: f32) -> f32 {
    (v.floor() + 0.5).clamp(lo + 0.5, (hi - 0.5).max(lo + 0.5))
}

/// The targets of the probe and, when a remote session has round trips, the
/// remote desktop after them.
fn targets_of<'a>(data: &'a Data) -> Cow<'a, [TargetStat]> {
    let probe = data.probe.map_or(&[][..], |s| &s.targets[..]);
    let Some(r) = data
        .remote
        .filter(|r| r.rtt.iter().any(|s| matches!(s, Sample::Rtt(_))))
    else {
        return Cow::Borrowed(probe);
    };
    let last = r
        .rtt
        .iter()
        .rev()
        .find_map(|s| if let Sample::Rtt(us) = s { Some(*us) } else { None });
    let mut all = probe.to_vec();
    all.push(TargetStat {
        kind: TargetKind::Remote,
        address: String::new(),
        samples: r.rtt.clone(),
        last_rtt_us: last,
        loss_pct: None,
        no_answer: false,
        answered_ever: true,
        present: true,
    });
    Cow::Owned(all)
}

/// The targets with a line to draw: one that never answered has none.
fn drawn(t: &TargetStat) -> bool {
    !t.no_answer
}

/// The largest round trip of the targets drawn, in ms.
fn peak_ms(targets: &[TargetStat]) -> f64 {
    targets
        .iter()
        .filter(|t| drawn(t))
        .flat_map(|t| t.samples.iter())
        .filter_map(|s| {
            if let Sample::Rtt(us) = s {
                Some(f64::from(*us) / 1000.0)
            } else {
                None
            }
        })
        .fold(0.0, f64::max)
}

fn galley(p: &egui::Painter, text: &str, font: &FontId, colour: Color32) -> Arc<Galley> {
    p.layout_no_wrap(text.to_string(), font.clone(), colour)
}

/// Draw `text` with `anchor` at `at`, on `backing` when given; the rectangle
/// it takes.
fn label(
    p: &egui::Painter,
    text: &str,
    font: &FontId,
    colour: Color32,
    anchor: Align2,
    at: Pos2,
    backing: Option<Color32>,
) -> Rect {
    let g = galley(p, text, font, colour);
    let r = anchor.anchor_size(at, g.size());
    if let Some(b) = backing {
        p.rect_filled(r.expand2(vec2(0.5 * font.size * 0.4, 0.0)), 0.0, b);
    }
    p.galley(r.min, g, colour);
    r
}

/// The lines: the newest sample at the right edge, one step a second; a lost
/// ping or a gap ends a line, a lost ping leaves a mark at the top.
fn lines(p: &egui::Painter, target: &TargetStat, area: &Rect, top: f64, c: Color32, mark: f32) {
    let n = target.samples.len().min(probe::WINDOW);
    let step = area.width() / probe::WINDOW as f32;
    let mut run: Vec<Pos2> = Vec::new();
    let flush = |run: &mut Vec<Pos2>| match run.len() {
        0 => {}
        1 => {
            p.circle_filled(run[0], LINE_WIDTH / 2.0, c);
            run.clear();
        }
        _ => {
            p.add(Shape::line(std::mem::take(run), Stroke::new(LINE_WIDTH, c)));
        }
    };
    for (i, s) in target.samples[target.samples.len() - n..].iter().enumerate() {
        let x = area.right() - (n - 1 - i) as f32 * step;
        match s {
            Sample::Rtt(us) => {
                let frac = (f64::from(*us) / 1000.0 / top).clamp(0.0, 1.0) as f32;
                run.push(pos2(x, area.bottom() - frac * area.height()));
            }
            Sample::Lost => {
                flush(&mut run);
                p.line_segment(
                    [pos2(x, area.top()), pos2(x, area.top() + mark)],
                    Stroke::new(LINE_WIDTH, c),
                );
            }
            Sample::Gap => flush(&mut run),
        }
    }
    flush(&mut run);
}

/// The plot: grid, lines, axes, then the labels. `plot_rect` is the rectangle
/// the frame is made in, `values` says whether the plot holds the newest
/// values (`2x1`).
fn paint_plot(ui: &egui::Ui, plot_rect: Rect, size: Size, m: &StatusSizes, targets: &[TargetStat], values: bool) {
    let t = Theme::current(ui.ctx());
    let p = ui.painter();
    let f: Frame = frame(plot_rect, size, m);
    let (plot, area) = (f.plot, f.plot.shrink(INSET));
    let g = tick_gap(m);
    let font = FontId::monospace(m.axis);
    let (grid, axis, muted) = (grid_colour(&t), axis_colour(&t), t.palette().muted_foreground);
    let ticks = ms_ticks(peak_ms(targets));
    let top = *ticks.last().unwrap_or(&MIN_TOP_MS);
    let y_of = |v: f64| area.bottom() - (v / top) as f32 * area.height();
    let tick_y = |v: f64| crisp(y_of(v), plot.top(), plot.bottom());
    let minutes = minute_ticks(plot.left(), plot.width());
    for &v in &ticks[1..] {
        let y = tick_y(v);
        p.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], Stroke::new(1.0, grid));
    }
    for &(x, _) in &minutes[1..] {
        let x = crisp(x, plot.left(), plot.right() + 1.0).min(plot.right());
        p.line_segment([pos2(x, plot.top()), pos2(x, plot.bottom())], Stroke::new(1.0, grid));
    }
    for target in targets.iter().filter(|t2| drawn(t2)) {
        lines(p, target, &area, top, colour(&t, target.kind), MARK_LEN * m.axis);
    }
    let axis_stroke = Stroke::new(1.0, axis);
    p.line_segment([plot.left_top(), plot.left_bottom()], axis_stroke);
    p.line_segment([plot.left_bottom(), plot.right_bottom()], axis_stroke);
    let ch = MONO_ADVANCE * m.axis;
    let tick_text = |v: f64| format!("{v}");
    if f.graph_only {
        let backing = Some(backing_colour(&t));
        for &v in ticks.iter().skip(1) {
            let at = pos2(plot.left() + 2.0 * g, tick_y(v) + g);
            label(p, &tick_text(v), &font, muted, Align2::LEFT_TOP, at, backing);
        }
        let row = plot.top() + g;
        let unit_x = plot.left() + 2.0 * g + TICK_CHARS as f32 * ch + 2.0 * g;
        let unit = label(p, UNIT, &font, muted, Align2::LEFT_TOP, pos2(unit_x, row), backing);
        if values {
            // The newest values from the right, while they fit.
            let mut x = plot.right() - 2.0 * g;
            for target in targets {
                let (text, tone) = probe::ping_text(target);
                let c = if drawn(target) && tone != super::connection::Tone::Muted {
                    colour(&t, target.kind)
                } else {
                    tone_colour(&t, tone)
                };
                let w = galley(p, &text, &font, c).size().x;
                if x - w < unit.right() + 2.0 * ch {
                    break;
                }
                let r = label(p, &text, &font, c, Align2::RIGHT_TOP, pos2(x, row), backing);
                x = r.left() - 2.0 * ch;
            }
        }
        return;
    }
    let line = (AXIS_LINE * m.axis).ceil();
    for &v in &ticks {
        let y = tick_y(v);
        p.line_segment([pos2(plot.left() - g, y), pos2(plot.left(), y)], axis_stroke);
        label(
            p,
            &tick_text(v),
            &font,
            muted,
            Align2::RIGHT_CENTER,
            pos2(plot.left() - 1.5 * g, y),
            None,
        );
    }
    for (i, &(x, text)) in minutes.iter().enumerate() {
        let x = crisp(x, plot.left(), plot.right() + 1.0).min(plot.right());
        p.line_segment([pos2(x, plot.bottom()), pos2(x, plot.bottom() + g)], axis_stroke);
        let (anchor, at) = match i {
            0 => (Align2::LEFT_TOP, x - 0.5),
            5 => (Align2::RIGHT_TOP, x + 0.5),
            _ => (Align2::CENTER_TOP, x),
        };
        label(p, text, &font, muted, anchor, pos2(at, plot.bottom() + g), None);
    }
    let mid = plot_rect.top() + m.pad_y + line / 2.0;
    label(
        p,
        UNIT,
        &font,
        muted,
        Align2::LEFT_CENTER,
        pos2(plot_rect.left() + m.pad_x, mid),
        None,
    );
}

/// One legend row inside `row`: colour mark, name, the value at the right.
fn legend_row(p: &egui::Painter, t: &Theme, m: &StatusSizes, target: &TargetStat, row: Rect, name_x: f32) {
    let font = FontId::monospace(m.axis);
    let c = colour(t, target.kind);
    let sw = SWATCH * m.axis;
    let swatch = Rect::from_center_size(pos2(row.left() + sw / 2.0, row.center().y), vec2(sw, sw));
    p.rect_filled(swatch, 0.0, if drawn(target) { c } else { c.gamma_multiply(0.4) });
    label(
        p,
        target.kind.name(),
        &font,
        t.palette().foreground,
        Align2::LEFT_CENTER,
        pos2(name_x, row.center().y),
        None,
    );
    let (text, tone) = probe::ping_text(target);
    label(
        p,
        &text,
        &font,
        tone_colour(t, tone),
        Align2::RIGHT_CENTER,
        pos2(row.right(), row.center().y),
        None,
    );
}

/// The rectangle the graph is made in when the legend of `rows` targets is
/// below it.
fn plot_rect_above_legend(rect: Rect, rows: usize, m: &StatusSizes) -> Rect {
    let legend_h = rows as f32 * (AXIS_LINE * m.axis).ceil() + m.pad_y;
    Rect::from_min_max(rect.min, pos2(rect.right(), (rect.bottom() - legend_h).max(rect.top())))
}

fn paint(ui: &egui::Ui, rect: Rect, size: Size, targets: &[TargetStat]) {
    let t = Theme::current(ui.ctx());
    let p = ui.painter();
    let m = sizes_for(cell_height(rect, size));
    let font = FontId::monospace(m.axis);
    let line = (AXIS_LINE * m.axis).ceil();
    let ch = MONO_ADVANCE * m.axis;
    let sw = SWATCH * m.axis;
    if size.h >= 2 {
        // The legend below the graph and its time axis.
        let rows = targets.len();
        let plot_rect = plot_rect_above_legend(rect, rows, &m);
        paint_plot(ui, plot_rect, size, &m, targets, false);
        let name_x = rect.left() + m.pad_x + sw + 2.0 * ch;
        for (i, target) in targets.iter().enumerate() {
            let top = plot_rect.bottom() + i as f32 * line;
            let row = Rect::from_min_max(
                pos2(rect.left() + m.pad_x, top),
                pos2(rect.right() - m.pad_x, top + line),
            );
            legend_row(p, &t, &m, target, row, name_x);
        }
    } else if size.w >= 3 {
        // The legend in a column right of the graph.
        let widest = |f: &dyn Fn(&TargetStat) -> String| {
            targets
                .iter()
                .map(|x| galley(p, &f(x), &font, t.palette().foreground).size().x)
                .fold(0.0, f32::max)
        };
        let name_w = widest(&|x| x.kind.name().to_string());
        let value_w = widest(&|x| probe::ping_text(x).0);
        let want = m.pad_x + sw + 2.0 * ch + name_w + 2.0 * ch + value_w + m.pad_x;
        let legend_w = want.min(rect.width() / 2.0);
        let plot_rect = Rect::from_min_max(rect.min, pos2(rect.right() - legend_w, rect.bottom()));
        paint_plot(ui, plot_rect, size, &m, targets, false);
        let fit = (((rect.height() - 2.0 * m.pad_y) / line).floor() as usize).max(1);
        let shown = targets.len().min(fit);
        let top = rect.center().y - shown as f32 * line / 2.0;
        let left = plot_rect.right() + m.pad_x;
        let name_x = left + sw + 2.0 * ch;
        for (i, target) in targets.iter().take(shown).enumerate() {
            let y = top + i as f32 * line;
            let row = Rect::from_min_max(pos2(left, y), pos2(rect.right() - m.pad_x, y + line));
            legend_row(p, &t, &m, target, row, name_x);
        }
    } else {
        paint_plot(ui, rect, size, &m, targets, true);
    }
}

impl Element for Latency {
    fn id(&self) -> &'static str {
        "latency"
    }

    fn name(&self) -> &'static str {
        "Latency"
    }

    fn sizes(&self) -> &'static [Size] {
        SIZES
    }

    fn short_size(&self) -> Option<Size> {
        None
    }

    fn sources(&self) -> &'static [Source] {
        &[Source::Probe, Source::Remote]
    }

    fn has_content(&self, data: &Data) -> bool {
        !targets_of(data).is_empty()
    }

    fn draw(&self, ui: &mut egui::Ui, rect: Rect, size: Size, data: &Data, _now: Instant) {
        ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        background(ui, rect);
        paint(ui, rect, size, &targets_of(data));
    }

    fn next_change(&self, _data: &Data, _rect: Rect, _now: Instant) -> Option<Duration> {
        None
    }

    fn refresh(&self) -> Option<Duration> {
        Some(Duration::from_secs(1))
    }

    fn shown_by_default(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, CELL_HEIGHTS, paths, rect_of, segments, shapes, text_boxes};
    use super::*;
    use crate::probe::{Sample, Snapshot, TargetStat};
    use egui::Color32;

    const TWO_BY_TWO: Size = Size { w: 2, h: 2 };

    fn stat(kind: TargetKind, samples: Vec<Sample>) -> TargetStat {
        let last = samples
            .iter()
            .rev()
            .find_map(|s| if let Sample::Rtt(r) = s { Some(*r) } else { None });
        TargetStat {
            kind,
            address: "192.0.2.1".into(),
            last_rtt_us: last,
            loss_pct: last.map(|_| 0.0),
            no_answer: false,
            answered_ever: last.is_some(),
            present: true,
            samples,
        }
    }

    fn rtts(n: u32, base: u32) -> Vec<Sample> {
        (0..n).map(|i| Sample::Rtt(base + i * 100)).collect()
    }

    fn snap(targets: Vec<TargetStat>) -> Snapshot {
        Snapshot {
            reading: None,
            sent_unanswered: false,
            targets,
        }
    }

    fn all_four() -> Snapshot {
        snap(vec![
            stat(TargetKind::Gateway, rtts(60, 1000)),
            stat(TargetKind::VpnEndpoint, rtts(60, 20_000)),
            stat(TargetKind::VpnDns, rtts(60, 40_000)),
            stat(TargetKind::Remote, rtts(60, 8000)),
        ])
    }

    fn data(s: &Snapshot) -> Data<'_> {
        Data {
            probe: Some(s),
            ..Data::EMPTY
        }
    }

    fn draw(s: &Snapshot, size: Size, h: f32) -> Vec<egui::Shape> {
        shapes(&Latency, rect_of(size, h), size, &data(s), Instant::now())
    }

    #[test]
    fn the_remote_line_comes_from_tcp_rtt() {
        let s = snap(vec![
            stat(TargetKind::Gateway, rtts(60, 1000)),
            stat(TargetKind::VpnEndpoint, rtts(60, 20_000)),
            stat(TargetKind::VpnDns, rtts(60, 40_000)),
        ]);
        let r = crate::remote::Snapshot {
            sessions: vec![crate::remote::Client::ThinLinc],
            conns: vec![],
            rtt: rtts(60, 8000),
        };
        let d = Data {
            probe: Some(&s),
            remote: Some(&r),
            ..Data::EMPTY
        };
        let c = {
            let ctx = egui::Context::default();
            crate::brand::apply(&ctx);
            colour(&Theme::current(&ctx), TargetKind::Remote)
        };
        let out = shapes(
            &Latency,
            rect_of(TWO_BY_TWO, CELL_HEIGHTS[0]),
            TWO_BY_TWO,
            &d,
            Instant::now(),
        );
        assert_eq!(
            paths(&out).into_iter().filter(|p| p.2 == c).count(),
            1,
            " a fourth line"
        );
        let texts = text_boxes(&out);
        assert!(texts.iter().any(|t| t.0 == "Remote desktop"), "{texts:?}");
        // The last value: 8000 + 59 * 100 us = 13.9 ms, without a jitter figure.
        assert!(texts.iter().any(|t| t.0 == "14 ms"), "{texts:?}");
        assert!(texts.iter().all(|t| !t.0.contains('±')));
        // The remote line alone is enough content; none without both.
        let only = Data {
            remote: Some(&r),
            ..Data::EMPTY
        };
        assert!(Latency.has_content(&only));
        assert!(!Latency.has_content(&Data::EMPTY));
        assert!(Latency.sources().contains(&Source::Remote));
        testing::assert_inside(&Latency, &d, Instant::now());
    }

    #[test]
    fn latency_draws_inside_its_rect_at_every_size() {
        let s = all_four();
        testing::assert_inside(&Latency, &data(&s), Instant::now());
        let mut lost = rtts(20, 5000);
        lost[7] = Sample::Lost;
        lost[8] = Sample::Gap;
        let s = snap(vec![stat(TargetKind::Gateway, lost)]);
        testing::assert_inside(&Latency, &data(&s), Instant::now());
    }

    #[test]
    fn ms_ticks_are_nice() {
        assert_eq!(ms_ticks(0.3), [0.0, 1.0]);
        assert_eq!(ms_ticks(0.0), [0.0, 1.0]);
        assert_eq!(ms_ticks(37.0), [0.0, 20.0, 40.0]);
        assert_eq!(ms_ticks(30.0), [0.0, 10.0, 20.0, 30.0]);
        assert_eq!(ms_ticks(f64::NAN), [0.0, 1.0]);
        for peak in [
            0.0f64, 0.3, 1.0, 1.1, 4.0, 7.0, 37.0, 99.0, 101.0, 480.0, 999.0, 1500.0, 4999.0, 5000.0, 9e9,
        ] {
            let t = ms_ticks(peak);
            assert!(t.len() >= 2 && t.len() <= 4, "{peak}: {t:?}");
            assert!(*t.last().unwrap() >= peak.min(5000.0), "{peak}: {t:?}");
            assert!(*t.last().unwrap() >= 1.0);
            assert!(t.windows(2).all(|w| w[0] < w[1]));
            for v in &t {
                assert!(format!("{v}").len() <= 4, "{peak}: {v}");
            }
        }
    }

    #[test]
    fn a_lost_ping_is_a_gap_with_a_mark() {
        let t = crate::brand::theme();
        let mut samples = rtts(30, 5000);
        samples[10] = Sample::Lost;
        let s = snap(vec![stat(TargetKind::Gateway, samples)]);
        let out = draw(&s, TWO_BY_TWO, 76.0);
        let c = colour(&t, TargetKind::Gateway);
        let lines: Vec<_> = paths(&out).into_iter().filter(|p| p.2 == c).collect();
        assert_eq!(lines.len(), 2, "split at the lost ping");
        assert_eq!(lines[0].0.len(), 10);
        assert_eq!(lines[1].0.len(), 19);
        let marks: Vec<_> = segments(&out).into_iter().filter(|(_, st)| st.color == c).collect();
        assert_eq!(marks.len(), 1);
        let [a, b] = marks[0].0;
        assert_eq!(a.x, b.x);
        let plot_top = frame(rect_of(TWO_BY_TWO, 76.0), TWO_BY_TWO, &sizes_for(76.0))
            .plot
            .top();
        assert!(a.y.min(b.y) <= plot_top + 2.0, "at the top edge: {a:?}");
        assert!(a.y.max(b.y) < plot_top + 12.0, "short");
        // A gap splits the line and has no mark.
        let mut samples = rtts(30, 5000);
        samples[10] = Sample::Gap;
        let s = snap(vec![stat(TargetKind::Gateway, samples)]);
        let out = draw(&s, TWO_BY_TWO, 76.0);
        assert_eq!(paths(&out).into_iter().filter(|p| p.2 == c).count(), 2);
        assert!(segments(&out).into_iter().all(|(_, st)| st.color != c));
    }

    #[test]
    fn no_answer_draws_no_line_and_says_so() {
        let t = crate::brand::theme();
        let mut dead = stat(TargetKind::VpnEndpoint, vec![Sample::Lost; 12]);
        dead.no_answer = true;
        let s = snap(vec![stat(TargetKind::Gateway, rtts(30, 3000)), dead]);
        for size in Latency.sizes() {
            let out = shapes(&Latency, rect_of(*size, 76.0), *size, &data(&s), Instant::now());
            let c = colour(&t, TargetKind::VpnEndpoint);
            assert!(paths(&out).into_iter().all(|p| p.2 != c), "{size}");
            assert!(segments(&out).into_iter().all(|(_, st)| st.color != c), "{size}");
        }
        let words: Vec<String> = text_boxes(&draw(&s, TWO_BY_TWO, 76.0))
            .into_iter()
            .map(|b| b.0)
            .collect();
        assert!(words.iter().any(|w| w == "no answer"), "{words:?}");
        assert!(words.iter().any(|w| w == "VPN endpoint"), "{words:?}");
    }

    #[test]
    fn lines_have_distinct_theme_colours() {
        let t = crate::brand::theme();
        let kinds = [
            TargetKind::Gateway,
            TargetKind::VpnEndpoint,
            TargetKind::VpnDns,
            TargetKind::Remote,
        ];
        let cs: Vec<Color32> = kinds.iter().map(|k| colour(&t, *k)).collect();
        for (i, a) in cs.iter().enumerate() {
            for b in &cs[i + 1..] {
                assert_ne!(a, b);
            }
        }
        let out = draw(&all_four(), TWO_BY_TWO, 76.0);
        let drawn: Vec<Color32> = paths(&out).into_iter().map(|p| p.2).collect();
        assert_eq!(drawn, cs, "one line per target, in kind order");
    }

    #[test]
    fn the_axis_follows_the_largest_round_trip() {
        let s = snap(vec![stat(TargetKind::Gateway, rtts(30, 36_000))]);
        let words: Vec<String> = text_boxes(&draw(&s, TWO_BY_TWO, 76.0))
            .into_iter()
            .map(|b| b.0)
            .collect();
        for w in ["0", "20", "40", "ms", "now", "-5m"] {
            assert!(words.iter().any(|x| x == w), "{w} in {words:?}");
        }
    }

    #[test]
    fn no_text_overlaps_another_or_enters_the_plot() {
        let s = all_four();
        for h in [76.0, 64.0, 70.0] {
            let rect = rect_of(TWO_BY_TWO, h);
            let m = sizes_for(h);
            let p = frame(plot_rect_above_legend(rect, 4, &m), TWO_BY_TWO, &m).plot;
            let boxes = text_boxes(&draw(&s, TWO_BY_TWO, h));
            for (i, (ta, a, _)) in boxes.iter().enumerate() {
                assert!(rect.contains_rect(*a), "{h}: {ta} {a:?} outside {rect:?}");
                assert!(!a.intersects(p), "{h}: {ta} {a:?} in the plot {p:?}");
                for (tb, c, _) in &boxes[i + 1..] {
                    assert!(!a.intersects(*c), "{h}: {ta} {a:?} overlaps {tb} {c:?}");
                }
            }
        }
        for size in [Size { w: 3, h: 1 }, Size { w: 2, h: 1 }] {
            for h in CELL_HEIGHTS {
                let boxes = text_boxes(&draw(&s, size, h));
                for (i, (ta, a, _)) in boxes.iter().enumerate() {
                    for (tb, c, _) in &boxes[i + 1..] {
                        assert!(!a.shrink(0.5).intersects(c.shrink(0.5)), "{size} {h}: {ta} / {tb}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_legend_sits_beside_in_3x1_and_values_only_in_2x1() {
        let s = all_four();
        let size = Size { w: 3, h: 1 };
        let words: Vec<String> = text_boxes(&draw(&s, size, 76.0)).into_iter().map(|b| b.0).collect();
        assert!(words.iter().any(|w| w == "Gateway"), "{words:?}");
        let size = Size { w: 2, h: 1 };
        let words: Vec<String> = text_boxes(&draw(&s, size, 76.0)).into_iter().map(|b| b.0).collect();
        assert!(!words.iter().any(|w| w == "Gateway"), "{words:?}");
        assert!(words.iter().any(|w| w == "6.9 ms"), "{words:?}");
    }

    #[test]
    fn it_shows_with_a_target_and_asks_for_a_frame_a_second() {
        assert_eq!(Latency.id(), "latency");
        assert_eq!(Latency.name(), "Latency");
        assert_eq!(Latency.sizes(), [TWO_BY_TWO, Size { w: 3, h: 1 }, Size { w: 2, h: 1 }]);
        assert_eq!(Latency.short_size(), None);
        assert_eq!(Latency.sources(), [Source::Probe, Source::Remote]);
        assert!(!Latency.has_content(&Data::EMPTY));
        assert!(!Latency.has_content(&data(&snap(vec![]))));
        assert!(Latency.has_content(&data(&all_four())));
        assert_eq!(Latency.refresh(), Some(Duration::from_secs(1)));
        assert!(!Latency.shown_by_default());
    }
}
