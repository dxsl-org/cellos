// SPDX-License-Identifier: MIT
// Ported from https://github.com/RitOnchain/opentick (MIT License, Copyright (c) 2026 RitOnchain).
//! Fixed-point paper-trading engine ($100,000 account, 10x leverage, 4 bps fee, SL/TP, liquidation).

use alloc::vec::Vec;
use crate::types::{
    clamp_non_negative, AccountSnapshot, CloseReason, ClosedPosition, Fill, Order, OrderKind,
    OrderStatus, Position, Side, INITIAL_EQUITY_MICRO, PRICE_SCALE,
};

/// Taker fee in basis points: 4 = 0.04%, charged on entry and exit.
pub const DEFAULT_FEE_BPS: i64 = 4;
/// Required margin divisor: `notional / 10` (10x leverage).
pub const DEFAULT_LEVERAGE: i64 = 10;
/// Maximum fills, closed trades, and rejected orders retained in memory.
pub const HISTORY_LIMIT: usize = 500;
/// Maximum resting pending orders at once.
pub const MAX_PENDING_ORDERS: usize = 200;
/// Maximum open positions at once.
pub const MAX_POSITIONS: usize = 200;
/// Maintenance margin divisor (`margin_used / 2`).
pub const MAINTENANCE_DIVISOR: i64 = 2;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EngineError {
    InvalidQuantity,
    InvalidPrice,
    InsufficientMargin,
    OrderNotFound,
    PositionNotFound,
    NoMarketPrice,
    TooManyOrders,
    TooManyPositions,
}

impl EngineError {
    pub const fn message(self) -> &'static str {
        match self {
            EngineError::InvalidQuantity => "Quantity must be greater than zero",
            EngineError::InvalidPrice => {
                "Price, stop loss or take profit is on the wrong side of the market"
            }
            EngineError::InsufficientMargin => "Not enough free margin",
            EngineError::OrderNotFound => "Order not found",
            EngineError::PositionNotFound => "Position not found",
            EngineError::NoMarketPrice => "No market price yet for this symbol",
            EngineError::TooManyOrders => "Too many pending orders (the limit is 200)",
            EngineError::TooManyPositions => "Too many open positions (the limit is 200)",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PaperEngine {
    pub balance_micro: i64,
    pub realized_pnl_micro: i64,
    pub fees_micro: i64,
    pub next_id: u64,
    pub orders: Vec<Order>,
    pub positions: Vec<Position>,
    pub fills: Vec<Fill>,
    pub closed: Vec<ClosedPosition>,
    pub rejected: Vec<Order>,
    pub rejected_total: u64,
    pub last_prices: Vec<(u32, i64)>,
}

/// Maximum single-order notional in micro-dollars (`$1,000,000,000.00` = `10^15` micro-units),
/// guaranteeing all `i64` margin, PnL, and fee arithmetic stays 9,000x below `i64::MAX` (`9.22e18`).
pub const MAX_NOTIONAL_MICRO: i128 = 1_000_000_000_000_000;

#[inline]
const fn clamp_i128_to_i64(v: i128) -> i64 {
    if v > (i64::MAX as i128) {
        i64::MAX
    } else if v < (i64::MIN as i128) {
        i64::MIN
    } else {
        v as i64
    }
}

/// Fixed-point notional value of `qty_micro` units at `price_micro` using saturating `i128` product.
#[inline]
pub const fn notional_micro(price_micro: i64, qty_micro: i64) -> i64 {
    let raw = (price_micro as i128) * (qty_micro as i128) / (PRICE_SCALE as i128);
    clamp_i128_to_i64(raw)
}

/// Signed fixed-point PnL in micro-dollars using saturating `i128` intermediate product.
#[inline]
pub const fn calc_pnl_micro(side: Side, entry_micro: i64, mark_micro: i64, qty_micro: i64) -> i64 {
    let diff = match side {
        Side::Long => (mark_micro as i128) - (entry_micro as i128),
        Side::Short => (entry_micro as i128) - (mark_micro as i128),
    };
    let raw = diff * (qty_micro as i128) / (PRICE_SCALE as i128);
    clamp_i128_to_i64(raw)
}

#[inline]
pub const fn fee_micro(notional: i64) -> i64 {
    let raw = (notional as i128) * (DEFAULT_FEE_BPS as i128) / 10_000;
    clamp_i128_to_i64(raw)
}

#[inline]
const fn protective_levels_ok(side: Side, reference: i64, sl: i64, tp: i64) -> bool {
    if sl < 0 || tp < 0 {
        return false;
    }
    match side {
        Side::Long => (sl == 0 || sl < reference) && (tp == 0 || tp > reference),
        Side::Short => (sl == 0 || sl > reference) && (tp == 0 || tp < reference),
    }
}

fn push_bounded<T>(list: &mut Vec<T>, item: T) {
    if list.len() >= HISTORY_LIMIT {
        list.remove(0);
    }
    list.push(item);
}

impl Default for PaperEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl PaperEngine {
    pub fn new() -> Self {
        Self {
            balance_micro: INITIAL_EQUITY_MICRO,
            realized_pnl_micro: 0,
            fees_micro: 0,
            next_id: 1,
            orders: Vec::new(),
            positions: Vec::new(),
            fills: Vec::new(),
            closed: Vec::new(),
            rejected: Vec::new(),
            rejected_total: 0,
            last_prices: Vec::new(),
        }
    }

    pub fn reset(&mut self) {
        self.balance_micro = INITIAL_EQUITY_MICRO;
        self.realized_pnl_micro = 0;
        self.fees_micro = 0;
        self.orders.clear();
        self.positions.clear();
        self.fills.clear();
        self.closed.clear();
        self.rejected.clear();
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn last_price(&self, symbol_id: u32) -> Option<i64> {
        self.last_prices
            .iter()
            .find(|&&(sym, _)| sym == symbol_id)
            .map(|&(_, p)| p)
    }

    pub fn set_last_price(&mut self, symbol_id: u32, price_micro: i64) {
        if let Some(slot) = self.last_prices.iter_mut().find(|(sym, _)| *sym == symbol_id) {
            slot.1 = price_micro;
        } else {
            self.last_prices.push((symbol_id, price_micro));
        }
    }

    pub fn account_snapshot(&self) -> AccountSnapshot {
        let mut margin_used = 0i64;
        let mut unrealized = 0i64;
        for pos in &self.positions {
            margin_used += pos.margin_micro;
            unrealized += pos.unrealized_pnl_micro;
        }
        for ord in &self.orders {
            margin_used += ord.reserved_margin_micro;
        }
        let equity = self.balance_micro + unrealized;
        AccountSnapshot {
            balance_micro: self.balance_micro,
            equity_micro: equity,
            margin_used_micro: margin_used,
            free_margin_micro: clamp_non_negative(equity - margin_used),
            realized_pnl_micro: self.realized_pnl_micro,
            unrealized_pnl_micro: unrealized,
            fees_micro: self.fees_micro,
        }
    }

    pub fn place_order(
        &mut self,
        symbol_id: u32,
        side: Side,
        kind: OrderKind,
        qty_micro: i64,
        limit_price_micro: i64,
        stop_price_micro: i64,
        sl_micro: i64,
        tp_micro: i64,
        now_ms: u64,
    ) -> Result<Order, EngineError> {
        if qty_micro <= 0 {
            return Err(EngineError::InvalidQuantity);
        }
        if self.positions.len() >= MAX_POSITIONS {
            return Err(EngineError::TooManyPositions);
        }
        let last = match self.last_price(symbol_id) {
            Some(p) if p > 0 => p,
            _ => return Err(EngineError::NoMarketPrice),
        };
        let reference = match kind {
            OrderKind::Market => last,
            OrderKind::Limit | OrderKind::StopLimit => {
                if limit_price_micro <= 0 {
                    return Err(EngineError::InvalidPrice);
                }
                limit_price_micro
            }
            OrderKind::Stop => stop_price_micro,
        };
        if matches!(kind, OrderKind::Stop | OrderKind::StopLimit) && stop_price_micro <= 0 {
            return Err(EngineError::InvalidPrice);
        }
        if !protective_levels_ok(side, reference, sl_micro, tp_micro) {
            return Err(EngineError::InvalidPrice);
        }

        let raw_notional =
            (reference as i128) * (qty_micro as i128) / (PRICE_SCALE as i128);
        if raw_notional > MAX_NOTIONAL_MICRO {
            return Err(EngineError::InsufficientMargin);
        }
        let ref_notional = raw_notional as i64;
        let req_margin = ref_notional / DEFAULT_LEVERAGE;
        let snap = self.account_snapshot();
        if req_margin.saturating_add(fee_micro(ref_notional)) > snap.free_margin_micro {
            return Err(EngineError::InsufficientMargin);
        }

        let stop_hit = matches!(kind, OrderKind::Stop | OrderKind::StopLimit)
            && Self::stop_reached(side, stop_price_micro, last);
        let fills_now = match kind {
            OrderKind::Market => true,
            OrderKind::Limit => Self::limit_reached(side, limit_price_micro, last),
            OrderKind::Stop => stop_hit,
            OrderKind::StopLimit => stop_hit && Self::limit_reached(side, limit_price_micro, last),
        };
        if !fills_now && self.orders.len() >= MAX_PENDING_ORDERS {
            return Err(EngineError::TooManyOrders);
        }

        let order_id = self.alloc_id();
        let mut order = Order {
            id: order_id,
            symbol_id,
            side,
            kind,
            status: OrderStatus::Pending,
            qty_micro,
            limit_price_micro,
            stop_price_micro,
            sl_micro,
            tp_micro,
            reserved_margin_micro: req_margin,
            triggered: kind == OrderKind::StopLimit && stop_hit,
            created_ms: now_ms,
        };

        if fills_now {
            order.status = OrderStatus::Filled;
            order.reserved_margin_micro = 0;
            self.execute_fill(order, last, now_ms);
        } else {
            self.orders.push(order);
        }
        Ok(order)
    }

    #[inline]
    const fn limit_reached(side: Side, limit: i64, price: i64) -> bool {
        match side {
            Side::Long => price <= limit,
            Side::Short => price >= limit,
        }
    }

    #[inline]
    const fn stop_reached(side: Side, stop: i64, price: i64) -> bool {
        match side {
            Side::Long => price >= stop,
            Side::Short => price <= stop,
        }
    }

    fn execute_fill(&mut self, order: Order, fill_price: i64, now_ms: u64) {
        let notional = notional_micro(fill_price, order.qty_micro);
        let fee = fee_micro(notional);
        self.balance_micro -= fee;
        self.fees_micro += fee;

        let fill_id = self.alloc_id();
        push_bounded(
            &mut self.fills,
            Fill {
                id: fill_id,
                order_id: order.id,
                symbol_id: order.symbol_id,
                side: order.side,
                qty_micro: order.qty_micro,
                price_micro: fill_price,
                fee_micro: fee,
                timestamp_ms: now_ms,
            },
        );

        let pos_id = self.alloc_id();
        self.positions.push(Position {
            id: pos_id,
            symbol_id: order.symbol_id,
            side: order.side,
            qty_micro: order.qty_micro,
            entry_micro: fill_price,
            current_micro: fill_price,
            sl_micro: order.sl_micro,
            tp_micro: order.tp_micro,
            margin_micro: notional / DEFAULT_LEVERAGE,
            unrealized_pnl_micro: 0,
            opened_ms: now_ms,
        });
    }

    pub fn close_position(
        &mut self,
        position_id: u64,
        qty_micro: i64,
        now_ms: u64,
    ) -> Result<ClosedPosition, EngineError> {
        self.close_with_reason(position_id, qty_micro, CloseReason::Manual, now_ms)
    }

    fn close_with_reason(
        &mut self,
        position_id: u64,
        qty_micro: i64,
        reason: CloseReason,
        now_ms: u64,
    ) -> Result<ClosedPosition, EngineError> {
        if qty_micro < 0 {
            return Err(EngineError::InvalidQuantity);
        }
        let Some(idx) = self.positions.iter().position(|p| p.id == position_id) else {
            return Err(EngineError::PositionNotFound);
        };
        let pos = self.positions[idx];
        let exit_price = self.last_price(pos.symbol_id).unwrap_or(pos.current_micro);
        let close_qty = if qty_micro == 0 || qty_micro >= pos.qty_micro {
            pos.qty_micro
        } else {
            qty_micro
        };
        let pnl = calc_pnl_micro(pos.side, pos.entry_micro, exit_price, close_qty);
        let fee = fee_micro(notional_micro(exit_price, close_qty));
        self.balance_micro += pnl - fee;
        self.realized_pnl_micro += pnl;
        self.fees_micro += fee;

        if close_qty == pos.qty_micro {
            self.positions.remove(idx);
        } else {
            let remaining = pos.qty_micro - close_qty;
            let mut rest = pos;
            rest.qty_micro = remaining;
            rest.margin_micro =
                ((pos.margin_micro as i128) * (remaining as i128) / (pos.qty_micro as i128)) as i64;
            rest.unrealized_pnl_micro =
                calc_pnl_micro(pos.side, pos.entry_micro, exit_price, remaining);
            self.positions[idx] = rest;
        }

        let fill_id = self.alloc_id();
        let exit_side = match pos.side {
            Side::Long => Side::Short,
            Side::Short => Side::Long,
        };
        push_bounded(
            &mut self.fills,
            Fill {
                id: fill_id,
                order_id: 0,
                symbol_id: pos.symbol_id,
                side: exit_side,
                qty_micro: close_qty,
                price_micro: exit_price,
                fee_micro: fee,
                timestamp_ms: now_ms,
            },
        );

        let closed = ClosedPosition {
            id: pos.id,
            symbol_id: pos.symbol_id,
            side: pos.side,
            qty_micro: close_qty,
            entry_micro: pos.entry_micro,
            exit_micro: exit_price,
            realized_pnl_micro: pnl,
            fee_micro: fee,
            reason,
            partial: close_qty < pos.qty_micro,
            remaining_qty_micro: pos.qty_micro - close_qty,
            closed_ms: now_ms,
        };
        push_bounded(&mut self.closed, closed);
        Ok(closed)
    }

    pub fn modify_position(
        &mut self,
        position_id: u64,
        sl_micro: i64,
        tp_micro: i64,
    ) -> Result<(), EngineError> {
        let Some(pos) = self.positions.iter_mut().find(|p| p.id == position_id) else {
            return Err(EngineError::PositionNotFound);
        };
        if !protective_levels_ok(pos.side, pos.current_micro, sl_micro, tp_micro) {
            return Err(EngineError::InvalidPrice);
        }
        pos.sl_micro = sl_micro;
        pos.tp_micro = tp_micro;
        Ok(())
    }

    pub fn cancel_order(&mut self, order_id: u64) -> Result<Order, EngineError> {
        let Some(idx) = self.orders.iter().position(|o| o.id == order_id) else {
            return Err(EngineError::OrderNotFound);
        };
        let mut ord = self.orders.remove(idx);
        ord.status = OrderStatus::Cancelled;
        Ok(ord)
    }

    pub fn maintenance_margin_micro(&self) -> i64 {
        let mut used = 0i64;
        for pos in &self.positions {
            used += pos.margin_micro;
        }
        used / MAINTENANCE_DIVISOR
    }

    pub fn mark(&mut self, symbol_id: u32, price_micro: i64, now_ms: u64) -> Vec<ClosedPosition> {
        self.set_last_price(symbol_id, price_micro);

        // 0. Mark open positions of `symbol_id` first so fill-time margin checks see current equity.
        for pos in &mut self.positions {
            if pos.symbol_id == symbol_id {
                pos.current_micro = price_micro;
                pos.unrealized_pnl_micro =
                    calc_pnl_micro(pos.side, pos.entry_micro, price_micro, pos.qty_micro);
            }
        }

        // 1. Evaluate pending orders (Stop-Limit arms `triggered` first, then checks limit).
        let mut o_idx = 0usize;
        while o_idx < self.orders.len() {
            if self.orders[o_idx].symbol_id != symbol_id {
                o_idx += 1;
                continue;
            }
            if self.orders[o_idx].kind == OrderKind::StopLimit
                && !self.orders[o_idx].triggered
                && Self::stop_reached(
                    self.orders[o_idx].side,
                    self.orders[o_idx].stop_price_micro,
                    price_micro,
                )
            {
                self.orders[o_idx].triggered = true;
            }
            let current = self.orders[o_idx];
            let trigger = match current.kind {
                OrderKind::Limit => {
                    Self::limit_reached(current.side, current.limit_price_micro, price_micro)
                }
                OrderKind::Stop => {
                    Self::stop_reached(current.side, current.stop_price_micro, price_micro)
                }
                OrderKind::StopLimit => {
                    current.triggered
                        && Self::limit_reached(
                            current.side,
                            current.limit_price_micro,
                            price_micro,
                        )
                }
                OrderKind::Market => false,
            };
            if trigger {
                let mut filled = self.orders.remove(o_idx);
                filled.reserved_margin_micro = 0;
                let notional = notional_micro(price_micro, filled.qty_micro);
                let needed = notional / DEFAULT_LEVERAGE + fee_micro(notional);
                if needed > self.account_snapshot().free_margin_micro
                    || self.positions.len() >= MAX_POSITIONS
                {
                    filled.status = OrderStatus::Rejected;
                    push_bounded(&mut self.rejected, filled);
                    self.rejected_total += 1;
                    continue;
                }
                filled.status = OrderStatus::Filled;
                self.execute_fill(filled, price_micro, now_ms);
                continue;
            }
            o_idx += 1;
        }

        // 2. Mark to market and collect SL/TP hits.
        let mut to_close = Vec::new();
        for pos in &mut self.positions {
            if pos.symbol_id == symbol_id {
                pos.current_micro = price_micro;
                pos.unrealized_pnl_micro =
                    calc_pnl_micro(pos.side, pos.entry_micro, price_micro, pos.qty_micro);
                let hit_sl = pos.sl_micro > 0
                    && match pos.side {
                        Side::Long => price_micro <= pos.sl_micro,
                        Side::Short => price_micro >= pos.sl_micro,
                    };
                let hit_tp = pos.tp_micro > 0
                    && match pos.side {
                        Side::Long => price_micro >= pos.tp_micro,
                        Side::Short => price_micro <= pos.tp_micro,
                    };
                if hit_sl {
                    to_close.push((pos.id, CloseReason::StopLoss));
                } else if hit_tp {
                    to_close.push((pos.id, CloseReason::TakeProfit));
                }
            }
        }

        let mut closed = Vec::new();
        for (id, reason) in to_close {
            if let Ok(c) = self.close_with_reason(id, 0, reason, now_ms) {
                closed.push(c);
            }
        }

        // 3. Liquidation: close largest-loss positions while equity < maintenance margin.
        let mut rounds = 0usize;
        while !self.positions.is_empty() && rounds <= MAX_POSITIONS {
            let maintenance = self.maintenance_margin_micro();
            if maintenance <= 0 || self.account_snapshot().equity_micro >= maintenance {
                break;
            }
            let mut worst = 0usize;
            for k in 1..self.positions.len() {
                if self.positions[k].unrealized_pnl_micro
                    < self.positions[worst].unrealized_pnl_micro
                {
                    worst = k;
                }
            }
            let id = self.positions[worst].id;
            match self.close_with_reason(id, 0, CloseReason::Liquidation, now_ms) {
                Ok(c) => closed.push(c),
                Err(_) => break,
            }
            rounds += 1;
        }

        closed
    }
}
