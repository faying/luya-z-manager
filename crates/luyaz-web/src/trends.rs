//! /trends (近 5 分钟): mobile speed, CPU, memory and battery as four small line charts, drawn
//! server-side. Every value is already in u60d's `live` and `battery` blocks on the one
//! upstream connection, so the hub keeps one sample per `live` block for 5 minutes and the page
//! just draws them.
//!
//! ```text
//!  live block ─▶ hub: record(Sample{at: now, …}) ─▶ Change::Block("live") ─▶ each /trends stream
//!     re-renders and sends only the leaves (a chart's line, its "now" value) whose HTML changed
//! ```
//! Samples are by arrival on our clock, and every render drops what is older than 5 minutes: after
//! the idle disconnect the hub still holds old samples, and those must read "collecting", not be
//! drawn as the last 5 minutes.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::time::{Duration, Instant};

use askama::Template;
use axum::extract::{Query, State};
use axum::response::Response;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::Stream;
use serde_json::Value;
use tokio::sync::broadcast::error::RecvError;

use crate::hub::{Change, Hub, Link, St};
use crate::i18n::Lang;
use crate::pages::{Shared, StreamQuery, async_stream, send_out, split_leaves};

pub const WINDOW: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub at: Instant,
    /// Mobile download / upload, Mbit/s.
    pub down: Option<f64>,
    pub up: Option<f64>,
    /// Percent.
    pub cpu: Option<f64>,
    pub mem: Option<f64>,
    pub bat: Option<f64>,
    /// Battery power, W (sysfs `current_now` sign, like the old page: + charging).
    pub watt: Option<f64>,
    /// Serving carrier SINR, dB (`signal` block as it is then).
    pub sinr: Option<f64>,
}

/// The sample a `live` block (and the battery block as it is then) gives.
pub fn sample(live: &Value, battery: Option<&Value>, at: Instant) -> Sample {
    let rt = &live["runtime"];
    // u60d's `traffic` speed is the vendor counter, which sees what the IPA hardware forwards
    // for hotspot clients; the rmnet interfaces miss that. Same figure as the home page and
    // the touch screen (u60d writes 0 when the vendor gives none), so rmnet is only for a
    // core without the `traffic` block.
    // Both are bytes per second despite the names.
    let vendor = |k: &str| {
        live["traffic"][k]
            .as_f64()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| v * 8.0 / 1e6)
    };
    let rates: Vec<&Value> = rt["link_rates"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|r| {
                    r["interface"]
                        .as_str()
                        .is_some_and(|i| i.starts_with("rmnet"))
                })
                .collect()
        })
        .unwrap_or_default();
    let sum = |k: &str| -> Option<f64> {
        let v: Vec<f64> = rates.iter().filter_map(|r| r[k].as_f64()).collect();
        (!v.is_empty()).then(|| v.iter().sum::<f64>() * 8.0 / 1e6)
    };
    let mem = &rt["memory_kb"];
    let mem = match (mem["total"].as_f64(), mem["available"].as_f64()) {
        (Some(t), Some(a)) if t > 0.0 => Some((t - a) / t * 100.0),
        _ => None,
    };
    let b = battery.unwrap_or(&Value::Null);
    let watt = match (b["bat_uv"].as_f64(), b["bat_ua"].as_f64()) {
        (Some(uv), Some(ua)) if uv > 0.0 => Some(uv / 1e6 * ua / 1e6),
        _ => None,
    };
    Sample {
        at,
        down: vendor("rx_speed").or_else(|| sum("rx_bps")),
        up: vendor("tx_speed").or_else(|| sum("tx_bps")),
        cpu: rt["cpu_usage_tenths"].as_f64().map(|t| t / 10.0),
        mem,
        bat: b["percent"].as_f64(),
        watt,
        sinr: None,
    }
}

/// Called by the hub when a `live` block (or a snapshot) arrives.
pub fn record(st: &mut St, now: Instant) {
    let Some(live) = st.blocks.get("live").filter(|b| !b.stale) else {
        return;
    };
    let bat = st
        .blocks
        .get("battery")
        .filter(|b| !b.stale)
        .map(|b| &b.data);
    let mut s = sample(&live.data, bat, now);
    s.sinr = st
        .blocks
        .get("signal")
        .filter(|b| !b.stale)
        .and_then(|b| crate::view::carriers(&b.data).first().and_then(|c| c.sinr));
    st.samples.push_back(s);
    prune(&mut st.samples, now);
}

fn prune(q: &mut VecDeque<Sample>, now: Instant) {
    while q
        .front()
        .is_some_and(|s| now.saturating_duration_since(s.at) > WINDOW)
    {
        q.pop_front();
    }
}

// ---- the view ----

const W: f64 = 600.0;
const H: f64 = 120.0;
const PAD_R: f64 = 8.0;
const PAD_Y: f64 = 8.0;

pub struct Line {
    pub points: String,
    pub dashed: bool,
    /// The SINR line on the signal-and-speed chart (its own colour, its own scale).
    pub sig: bool,
}

pub struct Plot {
    /// Gridlines: (y in the viewBox, label, label top as % of the height).
    pub ticks: Vec<(String, String, String)>,
    pub lines: Vec<Line>,
    /// Right-hand labels (y top %, label) for a second scale; empty on single-scale charts.
    pub rticks: Vec<(String, String)>,
}

pub struct Chart {
    pub key: &'static str,
    pub title: &'static str,
    pub now: String,
    /// Two-line charts: the readout split per line, each with its line's mark (the legend):
    /// (`solid` | `dash` | `sig`, text). Empty: `now` as it is.
    pub keys: Vec<(&'static str, String)>,
    pub aria: &'static str,
    pub plot: Option<Plot>,
}

pub struct View {
    pub l: Lang,
    /// Greyed lines: the data service's numbers are not current.
    pub stale: bool,
    pub full: bool,
    pub charts: [Chart; 5],
}

fn fmt(v: Option<f64>, digits: usize) -> String {
    match v {
        None => "—".into(),
        Some(v) if v >= 100.0 => format!("{v:.0}"),
        Some(v) => format!("{v:.digits$}"),
    }
}

fn tick_label(v: f64) -> String {
    if v >= 10.0 {
        format!("{}", v.round())
    } else {
        format!("{}", (v * 10.0).round() / 10.0)
    }
}

/// MiniChart's geometry: x across the window ending at the newest sample, y from 0 to `max` (or
/// the largest value × 1.1, at least 1). Whole-number points: the line is resent every push, and
/// a pixel of the 600×120 box is finer than the card shows it.
// the type is used only here; an alias would only move it.
#[allow(clippy::type_complexity)]
fn plot(
    samples: &[Sample],
    series: &[(fn(&Sample) -> Option<f64>, bool)],
    max: Option<f64>,
) -> Option<Plot> {
    let vals: Vec<f64> = samples
        .iter()
        .flat_map(|s| series.iter().filter_map(move |(f, _)| f(s)))
        .collect();
    // two points of one line, not one point of two lines
    let drawn = samples
        .iter()
        .filter(|s| series.iter().any(|(f, _)| f(s).is_some()))
        .count();
    if drawn < 2 {
        return None;
    }
    let top = max.unwrap_or_else(|| vals.iter().cloned().fold(1.0, f64::max) * 1.1);
    let end = samples.last()?.at;
    let win = WINDOW.as_secs_f64();
    let x = |t: Instant| (1.0 - end.saturating_duration_since(t).as_secs_f64() / win) * (W - PAD_R);
    let y = |v: f64| PAD_Y + (top - v.clamp(0.0, top)) / top * (H - PAD_Y * 2.0);
    // the 0–100 charts are percentages: say so on the scale
    let pct = if max == Some(100.0) { "%" } else { "" };
    let ticks = [0.0, top / 2.0, top]
        .iter()
        .map(|&v| {
            (
                format!("{:.1}", y(v)),
                format!("{}{pct}", tick_label(v)),
                format!("{:.2}", y(v) / H * 100.0),
            )
        })
        .collect();
    let lines = series
        .iter()
        .flat_map(|(f, dashed)| {
            segments(samples, *f, &x, &y)
                .into_iter()
                .map(|points| Line {
                    points,
                    dashed: *dashed,
                    sig: false,
                })
        })
        .collect();
    Some(Plot { ticks, lines, rticks: Vec::new() })
}

/// Samples further apart than this are a gap (the page was closed, the data service was
/// away): the line breaks there instead of drawing a straight run across it.
pub const GAP: Duration = Duration::from_secs(20);

/// One series as polylines, broken at gaps and at missing values.
fn segments(
    samples: &[Sample],
    f: fn(&Sample) -> Option<f64>,
    x: &dyn Fn(Instant) -> f64,
    y: &dyn Fn(f64) -> f64,
) -> Vec<String> {
    let mut out: Vec<Vec<String>> = Vec::new();
    let mut prev: Option<Instant> = None;
    for s in samples {
        let Some(v) = f(s) else {
            prev = None;
            continue;
        };
        if prev.is_none_or(|p| s.at.saturating_duration_since(p) > GAP) {
            out.push(Vec::new());
        }
        if let Some(seg) = out.last_mut() {
            seg.push(format!("{:.0},{:.0}", x(s.at), y(v)));
        }
        prev = Some(s.at);
    }
    out.into_iter().map(|p| p.join(" ")).collect()
}

/// SINR scale on the signal-and-speed chart: −10 dB at the bottom, 30 dB at the top.
const SINR_LO: f64 = -10.0;
const SINR_HI: f64 = 30.0;

/// Download (Mbit/s, left labels) with the serving SINR over it on its own fixed scale (right
/// labels). Speed down with SINR steady points at a busy cell; both down together, at the signal.
fn plot_sig(samples: &[Sample]) -> Option<Plot> {
    let mut p = plot(samples, &[(|x| x.down, false)], None)?;
    let drawn = samples.iter().filter(|s| s.sinr.is_some()).count();
    if drawn >= 2 {
        let end = samples.last()?.at;
        let win = WINDOW.as_secs_f64();
        let x = |t: Instant| (1.0 - end.saturating_duration_since(t).as_secs_f64() / win) * (W - PAD_R);
        let y = |v: f64| {
            PAD_Y + (SINR_HI - v.clamp(SINR_LO, SINR_HI)) / (SINR_HI - SINR_LO) * (H - PAD_Y * 2.0)
        };
        for points in segments(samples, |s| s.sinr, &x, &y) {
            p.lines.push(Line {
                points,
                dashed: false,
                sig: true,
            });
        }
        p.rticks = [SINR_LO, 10.0, SINR_HI]
            .iter()
            .map(|&v| (format!("{:.2}", y(v) / H * 100.0), format!("{v:.0} dB")))
            .collect();
    }
    Some(p)
}

pub fn view(st: &St, now: Instant, l: Lang) -> View {
    let s: Vec<Sample> = st
        .samples
        .iter()
        .filter(|s| now.saturating_duration_since(s.at) <= WINDOW)
        .copied()
        .collect();
    let last = s.last();
    let stale = st.link != Link::Live || st.blocks.get("live").is_none_or(|b| b.stale);
    let span = match (s.first(), last) {
        (Some(a), Some(b)) => b.at.saturating_duration_since(a.at).as_secs(),
        _ => 0,
    };
    let bat_now = match last.and_then(|x| x.bat) {
        None => "—".into(),
        Some(p) => match last.and_then(|x| x.watt) {
            None => format!("{p:.0}%"),
            Some(w) => format!(
                "{p:.0}% · {}{:.1} W",
                if w >= 0.0 { "+" } else { "−" },
                w.abs()
            ),
        },
    };
    View {
        l,
        stale,
        full: span >= 290,
        charts: [
            Chart {
                key: "speed",
                title: l.pick("Mobile speed", "蜂窝网速"),
                now: format!(
                    "↓ {} ↑ {} Mbps",
                    fmt(last.and_then(|x| x.down), 1),
                    fmt(last.and_then(|x| x.up), 1)
                ),
                keys: vec![
                    ("solid", format!("↓ {}", fmt(last.and_then(|x| x.down), 1))),
                    ("dash", format!("↑ {} Mbps", fmt(last.and_then(|x| x.up), 1))),
                ],
                aria: l.pick(
                    "Mobile download (solid) and upload (dashed), last 5 minutes",
                    "近 5 分钟蜂窝下行（实线）和上行（虚线）",
                ),
                plot: plot(&s, &[(|x| x.down, false), (|x| x.up, true)], None),
            },
            Chart {
                key: "cpu",
                title: "CPU",
                now: format!("{}%", fmt(last.and_then(|x| x.cpu), 0)),
                keys: Vec::new(),
                aria: l.pick("CPU use, last 5 minutes", "近 5 分钟 CPU 占用"),
                plot: plot(&s, &[(|x| x.cpu, false)], Some(100.0)),
            },
            Chart {
                key: "mem",
                title: l.pick("Memory", "内存"),
                now: format!("{}%", fmt(last.and_then(|x| x.mem), 0)),
                keys: Vec::new(),
                aria: l.pick("Memory in use, last 5 minutes", "近 5 分钟内存占用"),
                plot: plot(&s, &[(|x| x.mem, false)], Some(100.0)),
            },
            Chart {
                key: "bat",
                title: l.pick("Battery", "电池"),
                now: bat_now,
                keys: Vec::new(),
                aria: l.pick("Battery level, last 5 minutes", "近 5 分钟电量"),
                plot: plot(&s, &[(|x| x.bat, false)], Some(100.0)),
            },
            Chart {
                key: "sig",
                title: l.pick("Signal vs speed", "信号与网速"),
                now: format!(
                    "↓ {} Mbps · SINR {} dB",
                    fmt(last.and_then(|x| x.down), 1),
                    last.and_then(|x| x.sinr)
                        .map(crate::view::js_num)
                        .unwrap_or_else(|| "—".into())
                ),
                keys: vec![
                    ("solid", format!("↓ {} Mbps", fmt(last.and_then(|x| x.down), 1))),
                    (
                        "sig",
                        format!(
                            "SINR {} dB",
                            last.and_then(|x| x.sinr)
                                .map(crate::view::js_num)
                                .unwrap_or_else(|| "—".into())
                        ),
                    ),
                ],
                aria: l.pick(
                    "Mobile download (left scale, Mbit/s) and serving-cell SINR (right scale, dB), last 5 minutes. Speed falling while SINR holds points at a busy cell; both falling, at the signal.",
                    "近 5 分钟蜂窝下行（左刻度，Mbps）和主载波 SINR（右刻度，dB）。SINR 稳而网速掉，多半是基站忙；两条一起掉，是信号差。",
                ),
                plot: plot_sig(&s),
            },
        ],
    }
}

// ---- templates ----

#[derive(Template)]
#[template(path = "trends_leaves.html")]
struct Leaves<'a> {
    v: &'a View,
    /// Draw the lines. The page itself leaves them out (a full 5-minute hub is ~10 KB gzip of
    /// points, which put the first screen over 40 KiB); the stream's first push brings them.
    lines: bool,
}

#[derive(Template)]
#[template(path = "trends.html")]
struct Page<'a> {
    shell: crate::shell::Shell,
    v: &'a View,
    leaves: std::collections::HashMap<String, String>,
}

impl Page<'_> {
    fn leaf(&self, id: &str) -> &str {
        self.leaves.get(id).map(String::as_str).unwrap_or("")
    }
}

fn leaves(hub: &Hub, l: Lang, lines: bool) -> (u64, Vec<(String, String)>) {
    hub.read(|st| {
        let v = view(st, Instant::now(), l);
        (
            st.generation,
            split_leaves(&Leaves { v: &v, lines }.render().unwrap()),
        )
    })
}

pub async fn page(State(app): State<Shared>, req: axum::extract::Request) -> Response {
    let headers = req.headers().clone();
    let ctx = crate::topbar::Ctx::of_request(&req, "/trends");
    let (html, g) = app.hub.read(|st| {
        let v = view(st, Instant::now(), ctx.lang);
        let leaves = split_leaves(&Leaves { v: &v, lines: false }.render().unwrap())
            .into_iter()
            .collect();
        let shell = crate::shell::Shell::new(&headers, "/trends").live(
            st,
            &ctx,
            Some(format!("/trends/events?g={}", st.generation)),
        );
        (
            Page {
                shell,
                v: &v,
                leaves,
            }
            .render()
            .unwrap(),
            st.generation,
        )
    });
    let _ = g;
    crate::assets::maybe_gzip(
        &headers,
        "text/html; charset=utf-8",
        html.into_bytes(),
        "no-store",
    )
}

/// One tab's stream: the charts (on each `live` block, and every 10 s so old samples age out
/// while nothing arrives) and the frame. The page came without the lines, so the first push
/// always carries them (as if the page had sent empty ones); after that only what changed.
pub async fn events(
    State(app): State<Shared>,
    Query(q): Query<StreamQuery>,
    req: axum::extract::Request,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let ctx = crate::topbar::Ctx::of_request(&req, "/trends");
    let mut sub = app.hub.subscribe();
    let stream = async_stream(move |tx| async move {
        let (g, mut sent) = leaves(&app.hub, ctx.lang, true);
        let mut seen = crate::opbar::Seen::default();
        let mut frame = app
            .hub
            .read(|st| crate::topbar::leaves(st, &ctx, &mut seen));
        let first = if g != q.g {
            let mut all: Vec<String> = sent.iter().map(|(_, h)| h.clone()).collect();
            all.extend(crate::topbar::diff(&[], &frame));
            all
        } else {
            // what the page has: the same render without the lines
            let (_, page) = leaves(&app.hub, ctx.lang, false);
            crate::topbar::diff(&page, &sent)
        };
        if !send_out(&tx, first).await {
            return;
        }
        let mut tick = tokio::time::interval(Duration::from_secs(10));
        tick.tick().await;
        loop {
            let at = app
                .hub
                .read(|st| crate::opbar::wake(st, &seen, Instant::now()));
            tokio::select! {
                r = sub.rx.recv() => match r {
                    Ok(Change::Block(name))
                        if name != "live" && !crate::topbar::reads(&name) => continue,
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return,
                },
                _ = tick.tick() => {}
                _ = crate::topbar::wake(at) => {}
                _ = tx.closed() => return,
            }
            let (_, now) = leaves(&app.hub, ctx.lang, true);
            let mut out = crate::topbar::diff(&sent, &now);
            sent = now;
            let frame_now = app
                .hub
                .read(|st| crate::topbar::leaves(st, &ctx, &mut seen));
            out.extend(crate::topbar::diff(&frame, &frame_now));
            frame = frame_now;
            if !send_out(&tx, out).await {
                return;
            }
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sse::Frame;
    use serde_json::json;

    fn live(rev: u64, rx: u64, cpu: u64) -> Value {
        json!({"epoch":"e","name":"live","revision":rev,"observed_at":rev,"stale":false,
            "data":{"runtime":{"cpu_usage_tenths":cpu,
                "memory_kb":{"total":1000,"available":250},
                "link_rates":[{"interface":"rmnet_data0","rx_bps":rx,"tx_bps":1000},
                              {"interface":"br-lan","rx_bps":99999999,"tx_bps":0}]}}})
    }

    fn feed(hub: &Hub, event: &str, v: Value) {
        hub.apply(&Frame {
            event: event.into(),
            data: v.to_string(),
        });
    }

    fn hub_with_samples(n: u64) -> std::sync::Arc<Hub> {
        let hub = Hub::new();
        feed(
            &hub,
            "snapshot",
            json!({"epoch":"e","blocks":{
                "battery":{"revision":1,"observed_at":1,"stale":false,
                    "data":{"percent":85,"bat_uv":4_000_000,"bat_ua":-500_000}}}}),
        );
        for i in 0..n {
            feed(&hub, "block", live(i + 1, 1_250_000, 100 + i));
        }
        hub
    }

    /// 11-14 ④: a gap breaks the line (it drew a straight run across), the 0–100 scales say %,
    /// SINR's scale says dB, and a two-line chart's readout carries each line's mark.
    #[test]
    fn gaps_break_the_line_and_the_scales_and_readout_say_what_they_are() {
        let t0 = Instant::now();
        let at = |s: u64| Sample {
            at: t0 + Duration::from_secs(s),
            down: Some(1.0),
            up: Some(0.1),
            cpu: Some(10.0),
            mem: None,
            bat: None,
            watt: None,
            sinr: Some(5.0),
        };
        let s = [at(0), at(5), at(10), at(100), at(105)];
        let p = plot(&s, &[(|x| x.cpu, false)], Some(100.0)).unwrap();
        let pieces: Vec<usize> = p.lines.iter().map(|l| l.points.split(' ').count()).collect();
        assert_eq!(pieces, [3, 2], "broken at the 90 s gap");
        assert_eq!(p.ticks.iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), ["0%", "50%", "100%"]);
        let q = plot_sig(&s).unwrap();
        assert_eq!(q.lines.iter().filter(|l| l.sig).count(), 2, "SINR breaks too");
        assert!(q.rticks.iter().all(|t| t.1.ends_with(" dB")), "{:?}", q.rticks);
        assert!(q.ticks.iter().all(|t| !t.1.ends_with('%')), "speed is not a percentage");
        let hub = hub_with_samples(3);
        let v = hub.read(|st| view(st, Instant::now(), Lang::Zh));
        let k: Vec<&str> = v.charts[0].keys.iter().map(|k| k.0).collect();
        assert_eq!(k, ["solid", "dash"]);
        assert_eq!(v.charts[4].keys[1].0, "sig");
        assert!(v.charts[1].keys.is_empty());
    }

    #[test]
    fn speed_prefers_the_vendor_counter_over_rmnet() {
        // IPA offload: hotspot traffic never shows on rmnet, the vendor counter has it
        let mut l = live(1, 125_000, 100)["data"].clone();
        l["traffic"] = json!({"rx_speed":43_750_000,"tx_speed":2_500_000});
        let s = sample(&l, None, Instant::now());
        assert_eq!(s.down, Some(350.0));
        assert_eq!(s.up, Some(20.0));
    }

    #[test]
    fn a_sample_reads_units_like_the_old_page() {
        let s = sample(
            &live(1, 1_250_000, 125)["data"],
            Some(&json!({"percent":85,"bat_uv":4_000_000,"bat_ua":-500_000})),
            Instant::now(),
        );
        assert_eq!(s.down, Some(10.0), "bytes/s × 8 / 1e6, rmnet only");
        assert_eq!(s.up, Some(0.008));
        assert_eq!(s.cpu, Some(12.5));
        assert_eq!(s.mem, Some(75.0));
        assert_eq!(s.watt, Some(-2.0));
    }

    #[test]
    fn one_live_block_is_collecting_two_draw_lines() {
        let hub = hub_with_samples(1);
        let v = hub.read(|st| view(st, Instant::now(), Lang::Zh));
        assert!(v.charts.iter().all(|c| c.plot.is_none()));
        assert_eq!(v.charts[3].now, "85% · −2.0 W");
        let hub = hub_with_samples(3);
        let v = hub.read(|st| view(st, Instant::now(), Lang::Zh));
        let p = v.charts[1].plot.as_ref().unwrap();
        assert_eq!(p.lines[0].points.split(' ').count(), 3);
        assert_eq!(v.charts[0].plot.as_ref().unwrap().lines.len(), 2);
    }

    #[test]
    fn the_signal_chart_puts_sinr_over_speed_on_its_own_scale() {
        let now = Instant::now();
        let at = |i: u64, down, sinr| Sample {
            at: now - Duration::from_secs(i),
            down: Some(down),
            up: None,
            cpu: None,
            mem: None,
            bat: None,
            watt: None,
            sinr,
        };
        // no SINR yet: speed alone, no right scale
        let p = plot_sig(&[at(10, 5.0, None), at(5, 10.0, None)]).unwrap();
        assert_eq!(p.lines.len(), 1);
        assert!(p.rticks.is_empty());
        let p = plot_sig(&[at(10, 5.0, Some(30.0)), at(5, 10.0, Some(-10.0))]).unwrap();
        assert_eq!(p.lines.len(), 2);
        assert!(p.lines[1].sig && !p.lines[0].sig);
        // 30 dB at the top pad, −10 dB at the bottom pad
        assert!(p.lines[1].points.ends_with(",112"), "{}", p.lines[1].points);
        assert!(p.lines[1].points.contains(",8 "), "{}", p.lines[1].points);
        assert_eq!(p.rticks.len(), 3);
    }

    #[test]
    fn samples_older_than_five_minutes_are_not_drawn() {
        let hub = hub_with_samples(3);
        let later = Instant::now() + WINDOW + Duration::from_secs(1);
        let v = hub.read(|st| view(st, later, Lang::Zh));
        assert!(
            v.charts.iter().all(|c| c.plot.is_none()),
            "collecting again"
        );
        assert_eq!(v.charts[1].now, "—%");
    }

    #[test]
    fn a_new_sample_sends_only_the_leaves_that_changed() {
        let hub = hub_with_samples(3);
        let (_, a) = leaves(&hub, Lang::Zh, true);
        feed(&hub, "block", live(10, 1_250_000, 102)); // cpu as the last one, speed the same
        let (_, b) = leaves(&hub, Lang::Zh, true);
        let out = crate::topbar::diff(&a, &b).join("\n");
        assert!(out.contains("id=\"tr-cpu-line\""), "{out}");
        assert!(
            !out.contains("id=\"tr-cpu-plot\""),
            "same scale: no grid: {out}"
        );
        assert!(!out.contains("id=\"tr-cpu-now\""), "same value: {out}");
        assert!(!out.contains("id=\"tr-bat-now\""), "{out}");
    }

    #[test]
    fn the_english_page_has_no_chinese() {
        let hub = hub_with_samples(4);
        let html = hub.read(|st| {
            let v = view(st, Instant::now(), Lang::En);
            Leaves { v: &v, lines: true }.render().unwrap()
        });
        assert!(
            !html.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)
                || ('\u{3000}'..='\u{303f}').contains(&c)
                || ('\u{ff00}'..='\u{ffef}').contains(&c)),
            "{html}"
        );
    }

    #[test]
    fn the_page_has_no_lines_and_the_first_push_brings_exactly_them() {
        // a full hub: 5 minutes of samples, one a second (the mock at SPEED=6 is about that)
        let hub = hub_with_samples(1);
        let now = Instant::now();
        hub.change_for_test(|st| {
            let s = st.samples[0];
            st.samples.clear();
            for i in (0..300).rev() {
                st.samples.push_back(Sample {
                    at: now - Duration::from_secs(i),
                    cpu: Some((i % 50) as f64),
                    down: Some((i % 7) as f64),
                    ..s
                });
            }
        });
        let (_, page) = leaves(&hub, Lang::Zh, false);
        let (_, full) = leaves(&hub, Lang::Zh, true);
        let html: String = page.iter().map(|(_, h)| h.as_str()).collect();
        assert!(!html.contains("<polyline"), "the page has no lines");
        assert!(html.contains("id=\"tr-cpu-line\""), "but the line elements are there");
        let first = crate::topbar::diff(&page, &full);
        assert_eq!(first.len(), 5, "the five lines, nothing else");
        for k in ["speed", "cpu", "mem", "bat"] {
            assert!(
                first.iter().any(|h| h.contains(&format!("id=\"tr-{k}-line\""))),
                "{k}"
            );
        }
        assert!(full.iter().map(|(_, h)| h.len()).sum::<usize>() > html.len() + 5_000);
    }
}
