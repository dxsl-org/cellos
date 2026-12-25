// SPDX-License-Identifier: MIT
// Ported from https://github.com/RitOnchain/opentick (MIT License, Copyright (c) 2026 RitOnchain).
//! Market data adapter trait and built-in reproducible `SeedProvider` (BTCUSD, ETHUSD, SOLUSD, XRPUSD).

use crate::types::{Candle, Instrument};
use alloc::{string::String, vec::Vec};

pub trait MarketDataProvider {
    fn instruments(&self) -> Vec<Instrument>;
    fn minute_history(&self, symbol_id: u32, minutes: usize, end_sec: u64) -> Vec<Candle>;
    fn daily_history(
        &self,
        symbol_id: u32,
        days: usize,
        first_minute_sec: u64,
        anchor_price: f64,
    ) -> Vec<Candle>;
    fn next_price(&mut self, symbol_id: u32, last: f64) -> f64;
    fn next_tick_volume(&mut self, symbol_id: u32) -> f64;
}

#[derive(Clone, Debug)]
pub struct SeedProvider {
    pub catalog: Vec<Instrument>,
    rng: u64,
}

/// `xorshift64*` step returning a float in `[0, 1)`.
#[inline]
pub fn next_rand(state: &mut u64) -> f64 {
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    let mixed = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
    ((mixed >> 11) as f64) / 9_007_199_254_740_992.0
}

fn instrument(
    id: u32,
    symbol: &str,
    base: &str,
    tick_size_micro: i64,
    max_leverage: u32,
) -> Instrument {
    Instrument {
        id,
        symbol: String::from(symbol),
        base_asset: String::from(base),
        quote_asset: String::from("USD"),
        tick_size_micro,
        contract_size_micro: 1_000_000,
        max_leverage,
    }
}

pub const fn base_price(symbol_id: u32) -> f64 {
    match symbol_id {
        1 => 96_500.0,
        2 => 3_420.0,
        3 => 218.5,
        _ => 2.45,
    }
}

pub const fn minute_vol(symbol_id: u32) -> f64 {
    match symbol_id {
        1 => 0.00055,
        2 => 0.00070,
        3 => 0.00095,
        _ => 0.00105,
    }
}

const fn seed_for(symbol_id: u32, salt: u64) -> u64 {
    0xA17C_4A27_9E37_79B9u64 ^ ((symbol_id as u64) << 32) ^ salt
}

const fn volume_scale(symbol_id: u32) -> f64 {
    match symbol_id {
        1 => 14.0,
        2 => 160.0,
        3 => 2_400.0,
        _ => 180_000.0,
    }
}

/// Deterministic random-walk candles from `start_price`.
pub fn walk(
    rng: &mut u64,
    start_price: f64,
    start_sec: u64,
    step: u64,
    count: usize,
    vol: f64,
    vol_scale: f64,
) -> Vec<Candle> {
    let mut bars = Vec::with_capacity(count);
    let mut price = start_price;
    for i in 0..count {
        let open = price;
        let drift = (next_rand(rng) - 0.5) * 2.0 * open * vol;
        let close = if open + drift > open * 0.5 {
            open + drift
        } else {
            open
        };
        let wick_up = next_rand(rng) * open * vol * 0.8;
        let wick_dn = next_rand(rng) * open * vol * 0.8;
        let max_oc = if open > close { open } else { close };
        let min_oc = if open < close { open } else { close };
        let high = max_oc + wick_up;
        let raw_low = min_oc - wick_dn;
        let low = if raw_low > 0.0 {
            raw_low
        } else {
            min_oc * 0.99
        };
        let volume = vol_scale * (0.3 + next_rand(rng) * 1.7);
        bars.push(Candle {
            time: start_sec + (i as u64) * step,
            open,
            high,
            low,
            close,
            volume,
        });
        price = close;
    }
    bars
}

impl Default for SeedProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl SeedProvider {
    pub fn new() -> Self {
        let catalog = alloc::vec![
            instrument(1, "BTCUSD", "BTC", 100_000, 20),
            instrument(2, "ETHUSD", "ETH", 10_000, 20),
            instrument(3, "SOLUSD", "SOL", 10_000, 10),
            instrument(4, "XRPUSD", "XRP", 100, 10),
        ];
        Self {
            catalog,
            rng: 0x0BAD_5EED_1234_5678,
        }
    }
}

impl MarketDataProvider for SeedProvider {
    fn instruments(&self) -> Vec<Instrument> {
        self.catalog.clone()
    }

    fn minute_history(&self, symbol_id: u32, minutes: usize, end_sec: u64) -> Vec<Candle> {
        let end_min = (end_sec / 60) * 60;
        let span = if minutes > 0 {
            (minutes as u64 - 1) * 60
        } else {
            0
        };
        let start = end_min.saturating_sub(span);
        let mut rng = seed_for(symbol_id, 1);
        walk(
            &mut rng,
            base_price(symbol_id),
            start,
            60,
            minutes,
            minute_vol(symbol_id),
            volume_scale(symbol_id),
        )
    }

    fn daily_history(
        &self,
        symbol_id: u32,
        days: usize,
        first_minute_sec: u64,
        anchor_price: f64,
    ) -> Vec<Candle> {
        let first_day = (first_minute_sec / 86_400) * 86_400;
        let span = (days as u64) * 86_400;
        let start = first_day.saturating_sub(span);
        let mut rng = seed_for(symbol_id, 2);
        let daily_vol = minute_vol(symbol_id) * 38.0;
        let mut bars = walk(
            &mut rng,
            base_price(symbol_id),
            start,
            86_400,
            days,
            daily_vol,
            volume_scale(symbol_id) * 1_440.0,
        );
        if let Some(last) = bars.last() {
            if last.close > 0.0 {
                let k = anchor_price / last.close;
                for b in &mut bars {
                    b.open *= k;
                    b.high *= k;
                    b.low *= k;
                    b.close *= k;
                }
            }
        }
        bars
    }

    fn next_price(&mut self, symbol_id: u32, last: f64) -> f64 {
        let vol = minute_vol(symbol_id) * 0.1;
        let step = (next_rand(&mut self.rng) - 0.5) * 2.0 * last * vol;
        if last + step > last * 0.5 {
            last + step
        } else {
            last
        }
    }

    fn next_tick_volume(&mut self, symbol_id: u32) -> f64 {
        volume_scale(symbol_id) * 0.02 * (0.2 + next_rand(&mut self.rng) * 1.8)
    }
}
