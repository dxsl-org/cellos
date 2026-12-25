// SPDX-License-Identifier: MIT
// Ported from https://github.com/RitOnchain/opentick (MIT License, Copyright (c) 2026 RitOnchain).
//! Candle storage: live tick ingestion, binary search by timestamp, and timeframe resampling.

use crate::types::{Candle, Timeframe};
use alloc::vec::Vec;

#[derive(Clone, Debug)]
pub struct CandleSeries {
    pub symbol_id: u32,
    pub timeframe: Timeframe,
    pub bars: Vec<Candle>,
}

impl CandleSeries {
    pub fn new(symbol_id: u32, timeframe: Timeframe) -> Self {
        Self {
            symbol_id,
            timeframe,
            bars: Vec::new(),
        }
    }

    pub fn from_bars(symbol_id: u32, timeframe: Timeframe, bars: Vec<Candle>) -> Self {
        Self {
            symbol_id,
            timeframe,
            bars,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.bars.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.bars.is_empty()
    }

    #[inline]
    pub fn last_close(&self) -> Option<f64> {
        self.bars.last().map(|c| c.close)
    }

    /// Updates the bar containing `timestamp_sec`, or opens a new gap-free bar at the previous close.
    /// Out-of-order ticks older than the latest bar are ignored so `bars` stays monotonic in `time`.
    pub fn ingest_tick(&mut self, timestamp_sec: u64, price: f64, volume_delta: f64) {
        let step = self.timeframe.interval_secs();
        let bucket = (timestamp_sec / step) * step;
        if let Some(last) = self.bars.last_mut() {
            if bucket < last.time {
                return;
            }
            if last.time == bucket {
                if price > last.high {
                    last.high = price;
                }
                if price < last.low {
                    last.low = price;
                }
                last.close = price;
                last.volume += volume_delta;
                return;
            }
            let open = last.close;
            let high = if price > open { price } else { open };
            let low = if price < open { price } else { open };
            self.bars.push(Candle {
                time: bucket,
                open,
                high,
                low,
                close: price,
                volume: volume_delta,
            });
            return;
        }
        self.bars.push(Candle {
            time: bucket,
            open: price,
            high: price,
            low: price,
            close: price,
            volume: volume_delta,
        });
    }

    #[inline]
    pub fn at(&self, idx: usize) -> Candle {
        self.bars[idx]
    }
}

/// Index of the last bar whose `time <= target_time`, via binary search.
pub fn find_bar_index(bars: &[Candle], target_time: u64) -> Option<usize> {
    if bars.is_empty() {
        return None;
    }
    let mut lo = 0usize;
    let mut hi = bars.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if bars[mid].time <= target_time {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == 0 {
        None
    } else {
        Some(lo - 1)
    }
}

/// Aggregates time-ordered candles into a higher timeframe bucket grid.
pub fn resample(src: &[Candle], target_tf: Timeframe) -> Vec<Candle> {
    let mut out = Vec::new();
    let step = target_tf.interval_secs();
    for &c in src {
        let bucket = (c.time / step) * step;
        if let Some(prev) = out.last_mut() {
            let prev: &mut Candle = prev;
            if prev.time == bucket {
                if c.high > prev.high {
                    prev.high = c.high;
                }
                if c.low < prev.low {
                    prev.low = c.low;
                }
                prev.close = c.close;
                prev.volume += c.volume;
                continue;
            }
        }
        out.push(Candle {
            time: bucket,
            open: c.open,
            high: c.high,
            low: c.low,
            close: c.close,
            volume: c.volume,
        });
    }
    out
}

/// Returns the last `count` bars as a new vector.
pub fn tail(src: &[Candle], count: usize) -> Vec<Candle> {
    let n = src.len();
    let start = n.saturating_sub(count);
    src[start..].to_vec()
}
