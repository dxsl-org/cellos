// SPDX-License-Identifier: MIT
// Ported from https://github.com/RitOnchain/opentick (MIT License, Copyright (c) 2026 RitOnchain).
//! Depth of market: L2 order-book ladder around mid price, spread, cumulative depth, and imbalance.

use alloc::vec::Vec;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BookLevel {
    pub price_micro: i64,
    pub size_micro: i64,
    pub cumulative_micro: i64,
}

#[derive(Clone, Debug)]
pub struct OrderBook {
    pub symbol_id: u32,
    pub bids: Vec<BookLevel>,
    pub asks: Vec<BookLevel>,
}

#[inline]
fn level_size(i: usize, seed: u64) -> i64 {
    let mut x = seed ^ ((i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    x ^= x >> 31;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 29;
    let base = ((i as i64) + 1) * 120_000;
    base + ((x % 900_000) as i64)
}

impl OrderBook {
    /// Synthetic L2 ladder with `levels` prices each side of `mid_micro`, 1 tick spread.
    pub fn synthetic_from_mid(
        symbol_id: u32,
        mid_micro: i64,
        tick_micro: i64,
        levels: usize,
    ) -> Self {
        let tick = if tick_micro > 0 { tick_micro } else { 1 };
        let mid = (mid_micro / tick) * tick;
        let seed = (mid as u64) ^ ((symbol_id as u64) << 40);
        let mut bids = Vec::with_capacity(levels);
        let mut asks = Vec::with_capacity(levels);
        let mut cum_bid = 0i64;
        let mut cum_ask = 0i64;
        for i in 0..levels {
            let step = (i as i64) * tick;
            let bid_size = level_size(i, seed);
            let ask_size = level_size(i, seed ^ 0x5555_5555_5555_5555);
            cum_bid += bid_size;
            cum_ask += ask_size;
            let bid_price = mid - step;
            bids.push(BookLevel {
                price_micro: if bid_price > 0 { bid_price } else { tick },
                size_micro: bid_size,
                cumulative_micro: cum_bid,
            });
            asks.push(BookLevel {
                price_micro: mid + tick + step,
                size_micro: ask_size,
                cumulative_micro: cum_ask,
            });
        }
        Self {
            symbol_id,
            bids,
            asks,
        }
    }

    pub fn spread_micro(&self) -> Option<i64> {
        if self.bids.is_empty() || self.asks.is_empty() {
            return None;
        }
        Some(self.asks[0].price_micro - self.bids[0].price_micro)
    }

    /// Order-book depth imbalance `(bid_depth - ask_depth) / (bid_depth + ask_depth)` in `[-1.0, 1.0]`.
    pub fn imbalance(&self) -> f64 {
        let (Some(last_bid), Some(last_ask)) = (self.bids.last(), self.asks.last()) else {
            return 0.0;
        };
        let b = last_bid.cumulative_micro as f64;
        let a = last_ask.cumulative_micro as f64;
        if a + b <= 0.0 {
            0.0
        } else {
            (b - a) / (a + b)
        }
    }
}
