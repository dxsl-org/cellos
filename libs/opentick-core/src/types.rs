// SPDX-License-Identifier: MIT
// Ported from https://github.com/RitOnchain/opentick (MIT License, Copyright (c) 2026 RitOnchain).
//! OpenTick shared domain types: candles, instruments, orders, positions, fills, and snapshots.

use alloc::string::String;

/// Fixed-point scale for prices and quantities: `1.000000` is `1_000_000` micro-units.
pub const PRICE_SCALE: i64 = 1_000_000;

/// Starting paper balance: `$100,000.00` in micro-units.
pub const INITIAL_EQUITY_MICRO: i64 = 100_000_000_000;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Timeframe {
    M1,
    M5,
    M15,
    M30,
    H1,
    H4,
    D1,
    W1,
}

impl Timeframe {
    pub const ALL: [Timeframe; 8] = [
        Timeframe::M1,
        Timeframe::M5,
        Timeframe::M15,
        Timeframe::M30,
        Timeframe::H1,
        Timeframe::H4,
        Timeframe::D1,
        Timeframe::W1,
    ];

    /// Length of one bar in seconds. Always strictly positive (`result > 0`), so division is total.
    #[inline]
    pub const fn interval_secs(self) -> u64 {
        match self {
            Timeframe::M1 => 60,
            Timeframe::M5 => 300,
            Timeframe::M15 => 900,
            Timeframe::M30 => 1_800,
            Timeframe::H1 => 3_600,
            Timeframe::H4 => 14_400,
            Timeframe::D1 => 86_400,
            Timeframe::W1 => 604_800,
        }
    }

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Timeframe::M1 => "1m",
            Timeframe::M5 => "5m",
            Timeframe::M15 => "15m",
            Timeframe::M30 => "30m",
            Timeframe::H1 => "1h",
            Timeframe::H4 => "4h",
            Timeframe::D1 => "1d",
            Timeframe::W1 => "1w",
        }
    }

    #[inline]
    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "1m" => Some(Timeframe::M1),
            "5m" => Some(Timeframe::M5),
            "15m" => Some(Timeframe::M15),
            "30m" => Some(Timeframe::M30),
            "1h" => Some(Timeframe::H1),
            "4h" => Some(Timeframe::H4),
            "1d" => Some(Timeframe::D1),
            "1w" => Some(Timeframe::W1),
            _ => None,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Candle {
    pub time: u64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Side {
    Long,
    Short,
}

impl Side {
    pub const fn label(self) -> &'static str {
        match self {
            Side::Long => "LONG",
            Side::Short => "SHORT",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OrderKind {
    Market,
    Limit,
    Stop,
    StopLimit,
}

impl OrderKind {
    pub const fn label(self) -> &'static str {
        match self {
            OrderKind::Market => "MARKET",
            OrderKind::Limit => "LIMIT",
            OrderKind::Stop => "STOP",
            OrderKind::StopLimit => "STOP_LIMIT",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OrderStatus {
    Pending,
    Filled,
    Cancelled,
    Rejected,
}

impl OrderStatus {
    pub const fn label(self) -> &'static str {
        match self {
            OrderStatus::Pending => "PENDING",
            OrderStatus::Filled => "FILLED",
            OrderStatus::Cancelled => "CANCELLED",
            OrderStatus::Rejected => "REJECTED",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instrument {
    pub id: u32,
    pub symbol: String,
    pub base_asset: String,
    pub quote_asset: String,
    pub tick_size_micro: i64,
    pub contract_size_micro: i64,
    pub max_leverage: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Order {
    pub id: u64,
    pub symbol_id: u32,
    pub side: Side,
    pub kind: OrderKind,
    pub status: OrderStatus,
    pub qty_micro: i64,
    pub limit_price_micro: i64,
    pub stop_price_micro: i64,
    pub sl_micro: i64,
    pub tp_micro: i64,
    /// Margin reserved while the order rests pending.
    pub reserved_margin_micro: i64,
    /// For Stop-Limit orders: true once the stop price has been triggered.
    pub triggered: bool,
    pub created_ms: u64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Position {
    pub id: u64,
    pub symbol_id: u32,
    pub side: Side,
    pub qty_micro: i64,
    pub entry_micro: i64,
    pub current_micro: i64,
    pub sl_micro: i64,
    pub tp_micro: i64,
    pub margin_micro: i64,
    pub unrealized_pnl_micro: i64,
    pub opened_ms: u64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Fill {
    pub id: u64,
    pub order_id: u64,
    pub symbol_id: u32,
    pub side: Side,
    pub qty_micro: i64,
    pub price_micro: i64,
    pub fee_micro: i64,
    pub timestamp_ms: u64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CloseReason {
    Manual,
    StopLoss,
    TakeProfit,
    Liquidation,
}

impl CloseReason {
    pub const fn label(self) -> &'static str {
        match self {
            CloseReason::Manual => "MANUAL",
            CloseReason::StopLoss => "STOP_LOSS",
            CloseReason::TakeProfit => "TAKE_PROFIT",
            CloseReason::Liquidation => "LIQUIDATION",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ClosedPosition {
    pub id: u64,
    pub symbol_id: u32,
    pub side: Side,
    pub qty_micro: i64,
    pub entry_micro: i64,
    pub exit_micro: i64,
    pub realized_pnl_micro: i64,
    pub fee_micro: i64,
    pub reason: CloseReason,
    pub partial: bool,
    pub remaining_qty_micro: i64,
    pub closed_ms: u64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct AccountSnapshot {
    pub balance_micro: i64,
    pub equity_micro: i64,
    pub margin_used_micro: i64,
    pub free_margin_micro: i64,
    pub realized_pnl_micro: i64,
    pub unrealized_pnl_micro: i64,
    pub fees_micro: i64,
}

/// Clamps a signed micro-dollar amount at zero (`result >= 0`).
#[inline]
pub const fn clamp_non_negative(x: i64) -> i64 {
    if x < 0 {
        0
    } else {
        x
    }
}

/// ABI-exported symbol for CellProof V4 x86-64 ELF `.text` machine-code equivalence proof.
#[inline(never)]
pub extern "C" fn opentick_clamp_non_negative_v4(x: i64) -> i64 {
    if x < 0 {
        0
    } else {
        x
    }
}
