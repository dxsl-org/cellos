// SPDX-License-Identifier: MIT
// Ported from https://github.com/RitOnchain/opentick (MIT License, Copyright (c) 2026 RitOnchain).
//! Zero-dependency `#![no_std]` JSON encoders matching upstream OpenTick's exact wire schema.

use crate::dom::OrderBook;
use crate::geometry::AlertLine;
use crate::indicators::IndicatorPoint;
use crate::types::{AccountSnapshot, Candle, ClosedPosition, Fill, Instrument, Order, Position};
use alloc::{format, string::String};
use core::fmt::Write;

#[inline]
pub fn micro(v: i64) -> f64 {
    (v as f64) / 1e6
}

#[inline]
pub fn safe(v: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

#[inline]
fn candle_ok(c: &Candle) -> bool {
    c.open.is_finite()
        && c.high.is_finite()
        && c.low.is_finite()
        && c.close.is_finite()
        && c.volume.is_finite()
}

pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

pub fn encode_candles(bars: &[Candle]) -> String {
    let mut s = String::with_capacity(bars.len() * 96 + 2);
    s.push('[');
    let mut first = true;
    for c in bars {
        if candle_ok(c) {
            if !first {
                s.push(',');
            }
            first = false;
            let _ = write!(
                s,
                "{{\"t\":{},\"o\":{:.6},\"h\":{:.6},\"l\":{:.6},\"c\":{:.6},\"v\":{:.3}}}",
                c.time, c.open, c.high, c.low, c.close, c.volume
            );
        }
    }
    s.push(']');
    s
}

pub fn encode_indicator(pts: &[IndicatorPoint], from_time: u64) -> String {
    let mut s = String::with_capacity(pts.len() * 32 + 2);
    s.push('[');
    let mut first = true;
    for pt in pts {
        if pt.time >= from_time && pt.value.is_finite() {
            if !first {
                s.push(',');
            }
            first = false;
            let _ = write!(s, "{{\"t\":{},\"v\":{:.6}}}", pt.time, pt.value);
        }
    }
    s.push(']');
    s
}

pub fn encode_dom(book: &OrderBook) -> String {
    let mut s = String::from("{\"bids\":[");
    for (i, b) in book.bids.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let _ = write!(
            s,
            "{{\"p\":{:.6},\"s\":{:.4},\"c\":{:.4}}}",
            micro(b.price_micro),
            micro(b.size_micro),
            micro(b.cumulative_micro)
        );
    }
    s.push_str("],\"asks\":[");
    for (i, a) in book.asks.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let _ = write!(
            s,
            "{{\"p\":{:.6},\"s\":{:.4},\"c\":{:.4}}}",
            micro(a.price_micro),
            micro(a.size_micro),
            micro(a.cumulative_micro)
        );
    }
    let spread = book.spread_micro().map_or(0.0, micro);
    let _ = write!(
        s,
        "],\"spread\":{:.6},\"imbalance\":{:.4}}}",
        spread,
        book.imbalance()
    );
    s
}

pub fn encode_snapshot(snap: &AccountSnapshot) -> String {
    format!(
        "{{\"balance\":{:.2},\"equity\":{:.2},\"marginUsed\":{:.2},\"freeMargin\":{:.2},\"unrealizedPnl\":{:.2},\"realizedPnl\":{:.2},\"fees\":{:.2}}}",
        micro(snap.balance_micro),
        micro(snap.equity_micro),
        micro(snap.margin_used_micro),
        micro(snap.free_margin_micro),
        micro(snap.unrealized_pnl_micro),
        micro(snap.realized_pnl_micro),
        micro(snap.fees_micro)
    )
}

pub fn encode_position(p: &Position) -> String {
    format!(
        "{{\"id\":{},\"symbolId\":{},\"side\":\"{}\",\"qty\":{:.6},\"entry\":{:.6},\"mark\":{:.6},\"sl\":{:.6},\"tp\":{:.6},\"margin\":{:.2},\"pnl\":{:.2},\"openedMs\":{}}}",
        p.id,
        p.symbol_id,
        p.side.label(),
        micro(p.qty_micro),
        micro(p.entry_micro),
        micro(p.current_micro),
        micro(p.sl_micro),
        micro(p.tp_micro),
        micro(p.margin_micro),
        micro(p.unrealized_pnl_micro),
        p.opened_ms
    )
}

pub fn encode_order(o: &Order) -> String {
    format!(
        "{{\"id\":{},\"symbolId\":{},\"side\":\"{}\",\"kind\":\"{}\",\"status\":\"{}\",\"triggered\":{},\"qty\":{:.6},\"limit\":{:.6},\"stop\":{:.6},\"sl\":{:.6},\"tp\":{:.6},\"reserved\":{:.2},\"createdMs\":{}}}",
        o.id,
        o.symbol_id,
        o.side.label(),
        o.kind.label(),
        o.status.label(),
        o.triggered,
        micro(o.qty_micro),
        micro(o.limit_price_micro),
        micro(o.stop_price_micro),
        micro(o.sl_micro),
        micro(o.tp_micro),
        micro(o.reserved_margin_micro),
        o.created_ms
    )
}

pub fn encode_fill(f: &Fill) -> String {
    format!(
        "{{\"id\":{},\"orderId\":{},\"symbolId\":{},\"side\":\"{}\",\"qty\":{:.6},\"price\":{:.6},\"fee\":{:.2},\"ms\":{}}}",
        f.id,
        f.order_id,
        f.symbol_id,
        f.side.label(),
        micro(f.qty_micro),
        micro(f.price_micro),
        micro(f.fee_micro),
        f.timestamp_ms
    )
}

pub fn encode_closed(c: &ClosedPosition) -> String {
    format!(
        "{{\"id\":{},\"symbolId\":{},\"side\":\"{}\",\"qty\":{:.6},\"entry\":{:.6},\"exit\":{:.6},\"pnl\":{:.2},\"fee\":{:.2},\"reason\":\"{}\",\"partial\":{},\"remaining\":{:.6},\"ms\":{}}}",
        c.id,
        c.symbol_id,
        c.side.label(),
        micro(c.qty_micro),
        micro(c.entry_micro),
        micro(c.exit_micro),
        micro(c.realized_pnl_micro),
        micro(c.fee_micro),
        c.reason.label(),
        c.partial,
        micro(c.remaining_qty_micro),
        c.closed_ms
    )
}

pub fn encode_account(
    snap: &AccountSnapshot,
    positions: &[Position],
    orders: &[Order],
    fills: &[Fill],
    closed: &[ClosedPosition],
    rejected: &[Order],
) -> String {
    let mut s = String::from("{\"account\":");
    s.push_str(&encode_snapshot(snap));
    s.push_str(",\"positions\":[");
    for (i, p) in positions.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&encode_position(p));
    }
    s.push_str("],\"orders\":[");
    for (i, o) in orders.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&encode_order(o));
    }
    s.push_str("],\"fills\":[");
    for (i, f) in fills.iter().rev().take(100).enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&encode_fill(f));
    }
    s.push_str("],\"closed\":[");
    for (i, c) in closed.iter().rev().take(100).enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&encode_closed(c));
    }
    s.push_str("],\"rejected\":[");
    for (i, o) in rejected.iter().rev().take(100).enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&encode_order(o));
    }
    s.push_str("]}");
    s
}

pub fn encode_instrument(
    inst: &Instrument,
    last: f64,
    bid: f64,
    ask: f64,
    change_pct: f64,
) -> String {
    format!(
        "{{\"id\":{},\"symbol\":\"{}\",\"base\":\"{}\",\"quote\":\"{}\",\"tick\":{:.6},\"maxLeverage\":{},\"last\":{:.6},\"bid\":{:.6},\"ask\":{:.6},\"change24h\":{:.4}}}",
        inst.id,
        escape(&inst.symbol),
        escape(&inst.base_asset),
        escape(&inst.quote_asset),
        micro(inst.tick_size_micro),
        inst.max_leverage,
        safe(last),
        safe(bid),
        safe(ask),
        safe(change_pct)
    )
}

pub fn encode_alert(a: &AlertLine) -> String {
    format!(
        "{{\"id\":{},\"symbolId\":{},\"kind\":\"{}\",\"t1\":{},\"p1\":{:.6},\"t2\":{},\"p2\":{:.6},\"enabled\":{},\"label\":\"{}\"}}",
        a.id,
        a.symbol_id,
        a.kind.label(),
        a.time1,
        safe(a.price1),
        a.time2,
        safe(a.price2),
        a.enabled,
        escape(&a.label)
    )
}
