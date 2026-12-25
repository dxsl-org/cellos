// SPDX-License-Identifier: MIT
// Ported from https://github.com/RitOnchain/opentick (MIT License, Copyright (c) 2026 RitOnchain).
//! Eight technical indicators: SMA, EMA, RSI, MACD, Bollinger Bands, ATR, Stochastic, and VWAP.

use crate::math::{f64_abs, f64_sqrt};
use crate::types::Candle;
use alloc::vec::Vec;

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct IndicatorPoint {
    pub time: u64,
    pub value: f64,
}

#[derive(Clone, Debug)]
pub struct MacdSeries {
    pub macd: Vec<IndicatorPoint>,
    pub signal: Vec<IndicatorPoint>,
    pub histogram: Vec<IndicatorPoint>,
}

#[derive(Clone, Debug)]
pub struct BollingerSeries {
    pub upper: Vec<IndicatorPoint>,
    pub middle: Vec<IndicatorPoint>,
    pub lower: Vec<IndicatorPoint>,
}

#[derive(Clone, Debug)]
pub struct StochasticSeries {
    pub k: Vec<IndicatorPoint>,
    pub d: Vec<IndicatorPoint>,
}

/// Simple moving average of closes using a sliding window sum.
pub fn sma(candles: &[Candle], period: usize) -> Vec<IndicatorPoint> {
    let n = candles.len();
    let mut out = Vec::new();
    if period == 0 || n < period {
        return out;
    }
    let mut window_sum = 0.0;
    for c in &candles[..period] {
        window_sum += c.close;
    }
    let denom = period as f64;
    out.push(IndicatorPoint {
        time: candles[period - 1].time,
        value: window_sum / denom,
    });
    for i in period..n {
        window_sum += candles[i].close - candles[i - period].close;
        out.push(IndicatorPoint {
            time: candles[i].time,
            value: window_sum / denom,
        });
    }
    out
}

/// Exponential moving average seeded with the SMA of the first `period` closes.
pub fn ema(candles: &[Candle], period: usize) -> Vec<IndicatorPoint> {
    let n = candles.len();
    let mut out = Vec::new();
    if period == 0 || n < period {
        return out;
    }
    let mut seed_sum = 0.0;
    for c in &candles[..period] {
        seed_sum += c.close;
    }
    let k = 2.0 / ((period as f64) + 1.0);
    let mut prev = seed_sum / (period as f64);
    out.push(IndicatorPoint {
        time: candles[period - 1].time,
        value: prev,
    });
    for c in &candles[period..] {
        prev = (c.close - prev) * k + prev;
        out.push(IndicatorPoint {
            time: c.time,
            value: prev,
        });
    }
    out
}

#[inline]
fn rsi_value(avg_gain: f64, avg_loss: f64) -> f64 {
    if avg_loss == 0.0 {
        if avg_gain == 0.0 {
            50.0
        } else {
            100.0
        }
    } else {
        100.0 - (100.0 / (1.0 + avg_gain / avg_loss))
    }
}

/// Wilder's Relative Strength Index (0..=100).
pub fn rsi(candles: &[Candle], period: usize) -> Vec<IndicatorPoint> {
    let n = candles.len();
    let mut out = Vec::new();
    if period == 0 || n <= period {
        return out;
    }
    let mut gain_sum = 0.0;
    let mut loss_sum = 0.0;
    for i in 1..=period {
        let delta = candles[i].close - candles[i - 1].close;
        if delta > 0.0 {
            gain_sum += delta;
        } else {
            loss_sum -= delta;
        }
    }
    let p_f = period as f64;
    let mut avg_gain = gain_sum / p_f;
    let mut avg_loss = loss_sum / p_f;
    out.push(IndicatorPoint {
        time: candles[period].time,
        value: rsi_value(avg_gain, avg_loss),
    });
    for i in (period + 1)..n {
        let delta = candles[i].close - candles[i - 1].close;
        let g = if delta > 0.0 { delta } else { 0.0 };
        let l = if delta < 0.0 { -delta } else { 0.0 };
        avg_gain = (avg_gain * (p_f - 1.0) + g) / p_f;
        avg_loss = (avg_loss * (p_f - 1.0) + l) / p_f;
        out.push(IndicatorPoint {
            time: candles[i].time,
            value: rsi_value(avg_gain, avg_loss),
        });
    }
    out
}

/// MACD line (fast EMA minus slow EMA), its signal EMA, and histogram.
pub fn macd(
    candles: &[Candle],
    fast_period: usize,
    slow_period: usize,
    signal_period: usize,
) -> MacdSeries {
    let mut macd_line = Vec::new();
    let mut signal_line = Vec::new();
    let mut hist = Vec::new();
    if fast_period == 0 || slow_period <= fast_period || signal_period == 0 {
        return MacdSeries {
            macd: macd_line,
            signal: signal_line,
            histogram: hist,
        };
    }
    let fast = ema(candles, fast_period);
    let slow = ema(candles, slow_period);
    let offset = slow_period - fast_period;
    let mut i = 0usize;
    while i < slow.len() && (i + offset) < fast.len() {
        macd_line.push(IndicatorPoint {
            time: slow[i].time,
            value: fast[i + offset].value - slow[i].value,
        });
        i += 1;
    }
    if macd_line.len() >= signal_period {
        let mut sum = 0.0;
        for pt in &macd_line[..signal_period] {
            sum += pt.value;
        }
        let k = 2.0 / ((signal_period as f64) + 1.0);
        let mut prev = sum / (signal_period as f64);
        let first = macd_line[signal_period - 1];
        signal_line.push(IndicatorPoint {
            time: first.time,
            value: prev,
        });
        hist.push(IndicatorPoint {
            time: first.time,
            value: first.value - prev,
        });
        for pt in &macd_line[signal_period..] {
            prev = (pt.value - prev) * k + prev;
            signal_line.push(IndicatorPoint {
                time: pt.time,
                value: prev,
            });
            hist.push(IndicatorPoint {
                time: pt.time,
                value: pt.value - prev,
            });
        }
    }
    MacdSeries {
        macd: macd_line,
        signal: signal_line,
        histogram: hist,
    }
}

/// Bollinger Bands: SMA +/- `std_dev_mult` population standard deviations.
pub fn bollinger_bands(candles: &[Candle], period: usize, std_dev_mult: f64) -> BollingerSeries {
    let n = candles.len();
    let mut upper = Vec::new();
    let mut middle = Vec::new();
    let mut lower = Vec::new();
    if period == 0 || n < period {
        return BollingerSeries {
            upper,
            middle,
            lower,
        };
    }
    let p_f = period as f64;
    for i in (period - 1)..n {
        let mut sum = 0.0;
        for j in 0..period {
            sum += candles[i - j].close;
        }
        let mean = sum / p_f;
        let mut var_sum = 0.0;
        for j in 0..period {
            let diff = candles[i - j].close - mean;
            var_sum += diff * diff;
        }
        let sd = f64_sqrt(var_sum / p_f);
        let t = candles[i].time;
        middle.push(IndicatorPoint {
            time: t,
            value: mean,
        });
        upper.push(IndicatorPoint {
            time: t,
            value: mean + std_dev_mult * sd,
        });
        lower.push(IndicatorPoint {
            time: t,
            value: mean - std_dev_mult * sd,
        });
    }
    BollingerSeries {
        upper,
        middle,
        lower,
    }
}

#[inline]
fn true_range(c: Candle, prev_close: f64) -> f64 {
    let hi_lo = c.high - c.low;
    let hi_pc = f64_abs(c.high - prev_close);
    let lo_pc = f64_abs(c.low - prev_close);
    if hi_lo >= hi_pc && hi_lo >= lo_pc {
        hi_lo
    } else if hi_pc >= lo_pc {
        hi_pc
    } else {
        lo_pc
    }
}

/// Average True Range with Wilder smoothing.
pub fn atr(candles: &[Candle], period: usize) -> Vec<IndicatorPoint> {
    let n = candles.len();
    let mut out = Vec::new();
    if period == 0 || n <= period {
        return out;
    }
    let mut tr_sum = 0.0;
    for i in 1..=period {
        tr_sum += true_range(candles[i], candles[i - 1].close);
    }
    let p_f = period as f64;
    let mut prev = tr_sum / p_f;
    out.push(IndicatorPoint {
        time: candles[period].time,
        value: prev,
    });
    for i in (period + 1)..n {
        prev = (prev * (p_f - 1.0) + true_range(candles[i], candles[i - 1].close)) / p_f;
        out.push(IndicatorPoint {
            time: candles[i].time,
            value: prev,
        });
    }
    out
}

/// Stochastic oscillator: `%K` over `k_period` bars and `%D`, its `d_period` SMA.
pub fn stochastic(candles: &[Candle], k_period: usize, d_period: usize) -> StochasticSeries {
    let n = candles.len();
    let mut k_pts = Vec::new();
    let mut d_pts = Vec::new();
    if k_period == 0 || d_period == 0 || n < k_period {
        return StochasticSeries { k: k_pts, d: d_pts };
    }
    for i in (k_period - 1)..n {
        let mut highest = candles[i].high;
        let mut lowest = candles[i].low;
        for j in 1..k_period {
            let c = candles[i - j];
            if c.high > highest {
                highest = c.high;
            }
            if c.low < lowest {
                lowest = c.low;
            }
        }
        let span = highest - lowest;
        let k_val = if span <= 1e-12 {
            50.0
        } else {
            ((candles[i].close - lowest) / span) * 100.0
        };
        k_pts.push(IndicatorPoint {
            time: candles[i].time,
            value: k_val,
        });
    }
    if k_pts.len() >= d_period {
        let mut sum = 0.0;
        for pt in &k_pts[..d_period] {
            sum += pt.value;
        }
        let df = d_period as f64;
        d_pts.push(IndicatorPoint {
            time: k_pts[d_period - 1].time,
            value: sum / df,
        });
        for m in d_period..k_pts.len() {
            sum += k_pts[m].value - k_pts[m - d_period].value;
            d_pts.push(IndicatorPoint {
                time: k_pts[m].time,
                value: sum / df,
            });
        }
    }
    StochasticSeries { k: k_pts, d: d_pts }
}

/// Volume-weighted average price; resets at `session_secs` boundaries (e.g. `86_400` UTC day), or cumulative if `0`.
pub fn vwap(candles: &[Candle], session_secs: u64) -> Vec<IndicatorPoint> {
    let mut out = Vec::with_capacity(candles.len());
    let mut cum_pv = 0.0;
    let mut cum_vol = 0.0;
    let mut session = 0u64;
    for (i, &c) in candles.iter().enumerate() {
        if let Some(this_session) = c.time.checked_div(session_secs) {
            if i == 0 || this_session != session {
                cum_pv = 0.0;
                cum_vol = 0.0;
                session = this_session;
            }
        }
        let typical = (c.high + c.low + c.close) / 3.0;
        cum_pv += typical * c.volume;
        cum_vol += c.volume;
        let val = if cum_vol > 0.0 {
            cum_pv / cum_vol
        } else {
            typical
        };
        out.push(IndicatorPoint {
            time: c.time,
            value: val,
        });
    }
    out
}
