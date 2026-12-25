// SPDX-License-Identifier: MIT
// Ported from https://github.com/RitOnchain/opentick (MIT License, Copyright (c) 2026 RitOnchain).
//! Pure `#![no_std]` IEEE-754 floating-point helpers so `opentick-core` has zero external dependencies.

/// Exact IEEE-754 absolute value via sign-bit mask.
#[inline]
pub fn f64_abs(x: f64) -> f64 {
    f64::from_bits(x.to_bits() & 0x7FFF_FFFF_FFFF_FFFF)
}

/// Exact IEEE-754 truncation toward zero without integer cast overflow.
#[inline]
pub fn f64_trunc(x: f64) -> f64 {
    let bits = x.to_bits();
    let sign = bits & (1u64 << 63);
    let exp = ((bits >> 52) & 0x7FF) as i32 - 1023;
    if exp < 0 {
        return f64::from_bits(sign);
    }
    if exp >= 52 {
        return x;
    }
    let mask = !((1u64 << (52 - exp)) - 1);
    f64::from_bits(bits & mask)
}

/// IEEE-754 round-half-away-from-zero (`f64::round` equivalent in `no_std`).
#[inline]
pub fn f64_round(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let t = f64_trunc(x);
    let rem = x - t;
    if rem >= 0.5 {
        t + 1.0
    } else if rem <= -0.5 {
        t - 1.0
    } else {
        t
    }
}

/// IEEE-754 square root in pure `no_std` safe Rust via exponent halving + 6 Newton-Raphson steps.
pub fn f64_sqrt(x: f64) -> f64 {
    if x.is_nan() || x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let (norm, post_scale) = if x < f64::from_bits(0x0010_0000_0000_0000) {
        // Subnormal: multiply by 2^54 to normalize, then scale result by 2^-27.
        (x * 18_014_398_509_481_984.0, 1.0 / 134_217_728.0)
    } else {
        (x, 1.0)
    };
    let bits = norm.to_bits();
    let mut exp = ((bits >> 52) & 0x7FF) as i32 - 1023;
    let mut m = f64::from_bits((bits & 0x000F_FFFF_FFFF_FFFF) | (1023u64 << 52));
    if (exp & 1) != 0 {
        m *= 2.0;
        exp -= 1;
    }
    let mut y = 0.5 * m + 0.5;
    let mut step = 0;
    while step < 6 {
        y = 0.5 * (y + m / y);
        step += 1;
    }
    let half_exp = exp / 2;
    let pow2 = f64::from_bits(((1023 + half_exp) as u64) << 52);
    y * pow2 * post_scale
}
