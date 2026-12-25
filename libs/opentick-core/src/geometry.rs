// SPDX-License-Identifier: MIT
// Ported from https://github.com/RitOnchain/opentick (MIT License, Copyright (c) 2026 RitOnchain).
//! Drawing geometry, chart tools, OHLC magnet snapping, and line-cross price alerts with cooldown.

use crate::math::{f64_abs, f64_sqrt};
use crate::types::Candle;
use alloc::{string::String, vec::Vec};

/// Seconds an alert waits before firing again.
pub const ALERT_COOLDOWN_SEC: u64 = 30;

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Point2D {
    pub x: f64,
    pub y: f64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DrawingKind {
    Horizontal,
    Trendline,
    Ray,
    Extended,
}

impl DrawingKind {
    pub const fn label(self) -> &'static str {
        match self {
            DrawingKind::Horizontal => "horizontal",
            DrawingKind::Trendline => "trendline",
            DrawingKind::Ray => "ray",
            DrawingKind::Extended => "extended",
        }
    }
}

/// Interactive chart tool palette (covering all 11 drawing tools + cursor/crosshair for Lipos GUI).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ChartTool {
    Crosshair,
    Trendline,
    Ray,
    Extended,
    Horizontal,
    Vertical,
    Rectangle,
    FibRetracement,
    LongPosition,
    ShortPosition,
    Measure,
    TextNote,
}

impl ChartTool {
    pub const ALL: [ChartTool; 12] = [
        ChartTool::Crosshair,
        ChartTool::Trendline,
        ChartTool::Ray,
        ChartTool::Extended,
        ChartTool::Horizontal,
        ChartTool::Vertical,
        ChartTool::Rectangle,
        ChartTool::FibRetracement,
        ChartTool::LongPosition,
        ChartTool::ShortPosition,
        ChartTool::Measure,
        ChartTool::TextNote,
    ];

    pub const fn short_label(self) -> &'static str {
        match self {
            ChartTool::Crosshair => "Cross",
            ChartTool::Trendline => "Trend",
            ChartTool::Ray => "Ray",
            ChartTool::Extended => "ExtLine",
            ChartTool::Horizontal => "HLine",
            ChartTool::Vertical => "VLine",
            ChartTool::Rectangle => "Rect",
            ChartTool::FibRetracement => "Fib",
            ChartTool::LongPosition => "LongRR",
            ChartTool::ShortPosition => "ShortRR",
            ChartTool::Measure => "Measure",
            ChartTool::TextNote => "Note",
        }
    }

    pub const fn needs_two_points(self) -> bool {
        !matches!(
            self,
            ChartTool::Crosshair
                | ChartTool::Horizontal
                | ChartTool::Vertical
                | ChartTool::TextNote
        )
    }
}

/// Time/price anchored chart drawing (persists across timeframe switches).
#[derive(Clone, Debug, PartialEq)]
pub struct ChartDrawing {
    pub id: u64,
    pub symbol_id: u32,
    pub tool: ChartTool,
    pub t1: u64,
    pub p1: f64,
    pub t2: u64,
    pub p2: f64,
    /// Stop price for LongPosition / ShortPosition risk-reward boxes.
    pub stop_price: f64,
    pub text: String,
}

/// Snaps `raw_price` to the nearest `{open, high, low, close}` of `candle` when magnet mode is active.
pub fn snap_price_to_ohlc(candle: Candle, raw_price: f64) -> f64 {
    let candidates = [candle.open, candle.high, candle.low, candle.close];
    let mut best = candle.close;
    let mut best_dist = f64_abs(raw_price - best);
    for &p in &candidates {
        let d = f64_abs(raw_price - p);
        if d < best_dist {
            best = p;
            best_dist = d;
        }
    }
    best
}

/// A line that the engine watches for price crossings.
#[derive(Clone, Debug, PartialEq)]
pub struct AlertLine {
    pub id: u64,
    pub symbol_id: u32,
    pub kind: DrawingKind,
    pub time1: u64,
    pub price1: f64,
    pub time2: u64,
    pub price2: f64,
    pub enabled: bool,
    pub last_alert_sec: u64,
    pub label: String,
}

impl AlertLine {
    pub fn horizontal(id: u64, symbol_id: u32, price: f64, label: String) -> Self {
        Self {
            id,
            symbol_id,
            kind: DrawingKind::Horizontal,
            time1: 0,
            price1: price,
            time2: 0,
            price2: price,
            enabled: true,
            last_alert_sec: 0,
            label,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn trendline(
        id: u64,
        symbol_id: u32,
        time1: u64,
        price1: f64,
        time2: u64,
        price2: f64,
        kind: DrawingKind,
        label: String,
    ) -> Self {
        Self {
            id,
            symbol_id,
            kind,
            time1,
            price1,
            time2,
            price2,
            enabled: true,
            last_alert_sec: 0,
            label,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct FiredAlert {
    pub line_id: u64,
    pub symbol_id: u32,
    pub line_price: f64,
    pub price: f64,
    pub time_sec: u64,
}

pub fn dist(a: Point2D, b: Point2D) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    f64_sqrt(dx * dx + dy * dy)
}

/// Shortest Euclidean distance from `p` to segment `a..=b`.
pub fn dist_to_segment(p: Point2D, a: Point2D, b: Point2D) -> f64 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len_sq = abx * abx + aby * aby;
    if len_sq <= 1e-18 {
        return dist(p, a);
    }
    let raw_t = ((p.x - a.x) * abx + (p.y - a.y) * aby) / len_sq;
    let t = raw_t.clamp(0.0, 1.0);
    dist(
        p,
        Point2D {
            x: a.x + t * abx,
            y: a.y + t * aby,
        },
    )
}

/// Whether `p` lies inside the bounding box spanned by `a` and `b`, widened by `tolerance`.
pub fn point_in_box(p: Point2D, a: Point2D, b: Point2D, tolerance: f64) -> bool {
    let min_x = (if a.x < b.x { a.x } else { b.x }) - tolerance;
    let max_x = (if a.x > b.x { a.x } else { b.x }) + tolerance;
    let min_y = (if a.y < b.y { a.y } else { b.y }) - tolerance;
    let max_y = (if a.y > b.y { a.y } else { b.y }) + tolerance;
    p.x >= min_x && p.x <= max_x && p.y >= min_y && p.y <= max_y
}

/// Price of `d` at `time_sec`, or `None` when disabled or outside the line's time domain.
pub fn line_price_at(d: &AlertLine, time_sec: u64) -> Option<f64> {
    if !d.enabled {
        return None;
    }
    match d.kind {
        DrawingKind::Horizontal => Some(d.price1),
        DrawingKind::Trendline | DrawingKind::Ray | DrawingKind::Extended => {
            if d.time2 == d.time1 {
                return None;
            }
            let (t_lo, t_hi) = if d.time1 < d.time2 {
                (d.time1, d.time2)
            } else {
                (d.time2, d.time1)
            };
            let inside = match d.kind {
                DrawingKind::Trendline => time_sec >= t_lo && time_sec <= t_hi,
                DrawingKind::Ray => {
                    if d.time2 >= d.time1 {
                        time_sec >= d.time1
                    } else {
                        time_sec <= d.time1
                    }
                }
                DrawingKind::Extended | DrawingKind::Horizontal => true,
            };
            if !inside {
                return None;
            }
            let dt = (d.time2 as f64) - (d.time1 as f64);
            let slope = (d.price2 - d.price1) / dt;
            Some(d.price1 + slope * ((time_sec as f64) - (d.time1 as f64)))
        }
    }
}

/// Fires every alert line of `symbol_id` crossed going from `prev` to `price`, honoring cooldown.
pub fn evaluate_line_alerts(
    lines: &mut [AlertLine],
    symbol_id: u32,
    prev: f64,
    price: f64,
    now_sec: u64,
) -> Vec<FiredAlert> {
    let mut fired = Vec::new();
    for line in lines.iter_mut() {
        if line.symbol_id == symbol_id {
            if let Some(lp) = line_price_at(line, now_sec) {
                let crossed = (prev < lp) != (price < lp);
                let last = line.last_alert_sec;
                let cooled = last == 0 || (now_sec >= last && now_sec - last >= ALERT_COOLDOWN_SEC);
                if crossed && cooled {
                    line.last_alert_sec = now_sec;
                    fired.push(FiredAlert {
                        line_id: line.id,
                        symbol_id,
                        line_price: lp,
                        price,
                        time_sec: now_sec,
                    });
                }
            }
        }
    }
    fired
}
