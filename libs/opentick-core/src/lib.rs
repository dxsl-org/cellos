// SPDX-License-Identifier: MIT
// Ported from https://github.com/RitOnchain/opentick (MIT License, Copyright (c) 2026 RitOnchain).
//! `#![no_std]` Rust core of OpenTick for Cellos:
//! - 8 domain modules (`types`, `series`, `indicators`, `geometry`, `dom`, `replay`, `adapters`, `engine`)
//! - pure `no_std` IEEE-754 float helpers (`math`) with 0 external crate dependencies
//! - HTTP/1.1 parser, JSON wire encoders, and full API/SSE/security state machine (`http`, `json`, `state`)

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod adapters;
pub mod dom;
pub mod engine;
pub mod geometry;
pub mod http;
pub mod indicators;
pub mod json;
pub mod math;
pub mod replay;
pub mod series;
pub mod state;
pub mod types;

#[cfg(test)]
mod conformance_tests {
    use crate::adapters::{MarketDataProvider, SeedProvider};
    use crate::dom::OrderBook;
    use crate::engine::{EngineError, PaperEngine};
    use crate::geometry::{evaluate_line_alerts, snap_price_to_ohlc, AlertLine};
    use crate::http::{parse_http_request, ParseOutcome};
    use crate::indicators::{atr, bollinger_bands, ema, macd, rsi, sma, stochastic, vwap};
    use crate::math::{f64_abs, f64_round, f64_sqrt};
    use crate::replay::{ReplayController, ReplayState};
    use crate::series::{find_bar_index, resample, CandleSeries};
    use crate::state::{AppState, Config, HttpAction};
    use crate::types::{
        clamp_non_negative, opentick_clamp_non_negative_v4, Candle, CloseReason, OrderKind,
        OrderStatus, Side, Timeframe, PRICE_SCALE,
    };
    use alloc::{string::String, vec, vec::Vec};

    fn ramp(count: u64) -> Vec<Candle> {
        let mut bars = Vec::new();
        for i in 0..count {
            let p = 100.0 + (i as f64) * 0.5;
            bars.push(Candle {
                time: 1_700_000_100 + i * 60,
                open: p,
                high: p + 1.0,
                low: p - 1.0,
                close: p + 0.2,
                volume: 50.0,
            });
        }
        bars
    }

    #[test]
    fn no_std_math_matches_std_ieee754() {
        for &v in &[0.0, 0.25, 2.0, 3.0, 96_500.123456, 1e-308, 1e18] {
            let got = f64_sqrt(v);
            let want = v.sqrt();
            assert!(
                (got - want).abs() <= want.abs() * 1e-15 + 1e-320,
                "sqrt({v})"
            );
        }
        assert!(f64_sqrt(-1.0).is_nan());
        for &v in &[
            -3.5,
            -3.49,
            -0.5,
            0.0,
            0.49,
            0.5,
            96_500_123_456.6,
            1e16 + 0.0,
        ] {
            assert_eq!(f64_round(v), v.round(), "round({v})");
            assert_eq!(f64_abs(v), v.abs(), "abs({v})");
        }
        assert_eq!(clamp_non_negative(-500), 0);
        assert_eq!(clamp_non_negative(500), 500);
        assert_eq!(opentick_clamp_non_negative_v4(-1), 0);
        assert_eq!(opentick_clamp_non_negative_v4(42), 42);
    }

    #[test]
    fn indicator_lengths() {
        let bars = ramp(60);
        assert_eq!(sma(&bars, 10).len(), 51);
        assert_eq!(ema(&bars, 10).len(), 51);
        assert_eq!(rsi(&bars, 14).len(), 46);
        assert_eq!(atr(&bars, 14).len(), 46);
        assert_eq!(vwap(&bars, 0).len(), 60);
        let m = macd(&bars, 12, 26, 9);
        assert_eq!(m.macd.len(), 35);
        assert_eq!(m.histogram.len(), 27);
        assert_eq!(bollinger_bands(&bars, 20, 2.0).upper.len(), 41);
        let st = stochastic(&bars, 14, 3);
        assert_eq!(st.k.len(), 47);
        assert_eq!(st.d.len(), 45);
    }

    #[test]
    fn indicator_values() {
        let bars = ramp(60);
        let s = sma(&bars, 10);
        assert!((s[0].value - 102.45).abs() < 1e-9);
        assert!((rsi(&bars, 14)[0].value - 100.0).abs() < 1e-9);
        assert!((atr(&bars, 14)[0].value - 2.0).abs() < 1e-9);
    }

    #[test]
    fn paper_trade_round_trip() {
        let mut eng = PaperEngine::new();
        eng.set_last_price(1, 50_000 * PRICE_SCALE);
        let ord = eng
            .place_order(
                1,
                Side::Long,
                OrderKind::Market,
                PRICE_SCALE,
                0,
                0,
                0,
                0,
                1000,
            )
            .unwrap();
        assert_eq!(ord.id, 1);
        assert_eq!(eng.positions.len(), 1);
        assert_eq!(eng.fees_micro, 20 * PRICE_SCALE);

        eng.mark(1, 51_000 * PRICE_SCALE, 2000);
        assert_eq!(eng.positions[0].unrealized_pnl_micro, 1_000 * PRICE_SCALE);

        let id = eng.positions[0].id;
        let closed = eng.close_position(id, 0, 3000).unwrap();
        assert_eq!(closed.realized_pnl_micro, 1_000 * PRICE_SCALE);
        assert_eq!(eng.positions.len(), 0);
        assert_eq!(eng.balance_micro, 100_959_600_000);
    }

    #[test]
    fn limit_stop_loss_and_partial_close() {
        let mut eng = PaperEngine::new();
        eng.set_last_price(1, 100 * PRICE_SCALE);
        eng.place_order(
            1,
            Side::Long,
            OrderKind::Limit,
            10 * PRICE_SCALE,
            95 * PRICE_SCALE,
            0,
            90 * PRICE_SCALE,
            0,
            0,
        )
        .unwrap();
        assert_eq!(eng.orders.len(), 1);
        assert_eq!(eng.account_snapshot().margin_used_micro, 95 * PRICE_SCALE);
        eng.mark(1, 95 * PRICE_SCALE, 1);
        assert_eq!(eng.orders.len(), 0);
        assert_eq!(eng.positions.len(), 1);

        eng.mark(1, 97 * PRICE_SCALE, 2);
        let id = eng.positions[0].id;
        eng.close_position(id, 5 * PRICE_SCALE, 3).unwrap();
        assert_eq!(eng.positions[0].qty_micro, 5 * PRICE_SCALE);

        let closed = eng.mark(1, 89 * PRICE_SCALE, 4);
        assert_eq!(closed.len(), 1);
        assert_eq!(eng.positions.len(), 0);
        assert!(eng
            .place_order(
                1,
                Side::Long,
                OrderKind::Market,
                PRICE_SCALE,
                0,
                0,
                200 * PRICE_SCALE,
                0,
                5
            )
            .is_err());
    }

    #[test]
    fn series_and_book() {
        let book = OrderBook::synthetic_from_mid(1, 96_500 * PRICE_SCALE, 100_000, 10);
        assert_eq!(book.bids.len(), 10);
        assert_eq!(book.asks.len(), 10);
        assert_eq!(book.spread_micro().unwrap(), 100_000);

        let mut s = CandleSeries::new(1, Timeframe::M1);
        s.ingest_tick(120, 100.0, 10.0);
        s.ingest_tick(135, 102.5, 5.0);
        assert_eq!(s.len(), 1);
        assert_eq!(s.at(0).high, 102.5);
        s.ingest_tick(185, 101.0, 1.0);
        assert_eq!(s.len(), 2);
        assert_eq!(s.at(1).open, 102.5);

        let bars = ramp(60);
        assert_eq!(find_bar_index(&bars, bars[10].time + 5), Some(10));
        assert_eq!(find_bar_index(&bars, 0), None);
        assert_eq!(resample(&bars, Timeframe::M5).len(), 12);
        assert_eq!(snap_price_to_ohlc(bars[0], 100.9), bars[0].high);
    }

    #[test]
    fn alerts_and_replay() {
        let mut lines = vec![AlertLine::horizontal(1, 1, 100.0, String::from("level"))];
        assert_eq!(
            evaluate_line_alerts(&mut lines, 1, 99.0, 101.0, 1_000).len(),
            1
        );
        assert_eq!(
            evaluate_line_alerts(&mut lines, 1, 101.0, 99.0, 1_010).len(),
            0
        );
        assert_eq!(
            evaluate_line_alerts(&mut lines, 1, 99.0, 101.0, 1_100).len(),
            1
        );

        let mut r = ReplayController::new(1, 50);
        r.start(10);
        r.set_speed(5);
        r.play();
        r.tick();
        assert_eq!(r.cursor, 15);
        r.seek(1_000);
        assert_eq!(r.cursor, 49);
        r.tick();
        assert_eq!(r.state, ReplayState::Paused);
    }

    #[test]
    fn seed_history_is_continuous() {
        let p = SeedProvider::new();
        let mins = p.minute_history(1, 1_440, 1_797_700_000);
        assert_eq!(mins.len(), 1_440);
        assert_eq!(mins[1_439].time, (1_797_700_000 / 60) * 60);
        let days = p.daily_history(1, 30, mins[0].time, mins[0].open);
        assert_eq!(days.len(), 30);
        assert!((days[29].close - mins[0].open).abs() < 1e-6);
    }

    #[test]
    fn stop_limit_keeps_its_kind_after_trigger() {
        let mut eng = PaperEngine::new();
        eng.set_last_price(1, 100 * PRICE_SCALE);
        eng.place_order(
            1,
            Side::Long,
            OrderKind::StopLimit,
            PRICE_SCALE,
            101 * PRICE_SCALE,
            102 * PRICE_SCALE,
            0,
            0,
            0,
        )
        .unwrap();
        assert!(!eng.orders[0].triggered);
        eng.mark(1, 103 * PRICE_SCALE, 1);
        assert_eq!(eng.orders.len(), 1);
        assert_eq!(eng.orders[0].kind, OrderKind::StopLimit);
        assert!(eng.orders[0].triggered);
        eng.mark(1, 101 * PRICE_SCALE, 2);
        assert_eq!(eng.orders.len(), 0);
        assert_eq!(eng.positions.len(), 1);
    }

    #[test]
    fn pending_fill_rechecks_margin() {
        let mut eng = PaperEngine::new();
        eng.set_last_price(1, 100 * PRICE_SCALE);
        eng.place_order(
            1,
            Side::Long,
            OrderKind::Limit,
            5_000 * PRICE_SCALE,
            95 * PRICE_SCALE,
            0,
            0,
            0,
            0,
        )
        .unwrap();
        eng.place_order(
            1,
            Side::Long,
            OrderKind::Market,
            4_000 * PRICE_SCALE,
            0,
            0,
            0,
            0,
            1,
        )
        .unwrap();
        eng.mark(1, 95 * PRICE_SCALE, 2);
        assert_eq!(eng.orders.len(), 0);
        assert_eq!(eng.positions.len(), 1);
        assert_eq!(eng.rejected.len(), 1);
        assert_eq!(eng.rejected[0].status, OrderStatus::Rejected);
        assert_eq!(eng.rejected_total, 1);
    }

    #[test]
    fn liquidation_below_maintenance() {
        let mut eng = PaperEngine::new();
        eng.set_last_price(1, 100 * PRICE_SCALE);
        eng.place_order(
            1,
            Side::Long,
            OrderKind::Market,
            9_000 * PRICE_SCALE,
            0,
            0,
            0,
            0,
            0,
        )
        .unwrap();
        assert_eq!(eng.mark(1, 94 * PRICE_SCALE, 1).len(), 0);
        assert_eq!(eng.positions.len(), 1);
        let closed = eng.mark(1, 93 * PRICE_SCALE, 2);
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].reason, CloseReason::Liquidation);
        assert_eq!(eng.positions.len(), 0);
    }

    #[test]
    fn partial_close_flag_and_limits() {
        let mut eng = PaperEngine::new();
        eng.set_last_price(1, 100 * PRICE_SCALE);
        eng.place_order(
            1,
            Side::Long,
            OrderKind::Market,
            2 * PRICE_SCALE,
            0,
            0,
            0,
            0,
            0,
        )
        .unwrap();
        let id = eng.positions[0].id;
        let part = eng.close_position(id, PRICE_SCALE, 1).unwrap();
        assert!(part.partial);
        assert_eq!(part.remaining_qty_micro, PRICE_SCALE);
        let rest = eng.close_position(id, 0, 2).unwrap();
        assert!(!rest.partial);
        assert_eq!(rest.remaining_qty_micro, 0);
        for _ in 0..200 {
            eng.place_order(
                1,
                Side::Long,
                OrderKind::Limit,
                PRICE_SCALE / 100,
                50 * PRICE_SCALE,
                0,
                0,
                0,
                3,
            )
            .unwrap();
        }
        let over = eng.place_order(
            1,
            Side::Long,
            OrderKind::Limit,
            PRICE_SCALE / 100,
            50 * PRICE_SCALE,
            0,
            0,
            0,
            4,
        );
        assert_eq!(over, Err(EngineError::TooManyOrders));
    }

    #[test]
    fn http_api_and_security_guards_end_to_end() {
        let mut st = AppState::with_history(1_797_700_000_000, 300, 14);
        let cfg = Config::new(String::new());

        // DNS rebinding guard rejects arbitrary domain names without OPENTICK_TOKEN.
        let ParseOutcome::Request { req: evil_host, .. } =
            parse_http_request(b"GET /api/account HTTP/1.1\r\nHost: attacker.evil.com\r\n\r\n")
        else {
            panic!("parse");
        };
        assert!(matches!(
            st.dispatch_http(&evil_host, &cfg, 1000),
            HttpAction::Error {
                status: "403 Forbidden",
                ..
            }
        ));

        // CSRF guard rejects POST without X-OpenTick header.
        let ParseOutcome::Request { req: csrf_post, .. } = parse_http_request(
            b"POST /api/orders?symbol=1&side=LONG&kind=MARKET&qty=0.1 HTTP/1.1\r\nHost: 127.0.0.1:8080\r\n\r\n",
        ) else {
            panic!("parse");
        };
        assert!(matches!(
            st.dispatch_http(&csrf_post, &cfg, 1000),
            HttpAction::Error {
                status: "403 Forbidden",
                ..
            }
        ));

        // Valid POST with X-OpenTick places market order and fills immediately.
        let ParseOutcome::Request {
            req: valid_post, ..
        } = parse_http_request(
            b"POST /api/orders?symbol=1&side=LONG&kind=MARKET&qty=0.1 HTTP/1.1\r\nHost: 127.0.0.1:8080\r\nX-OpenTick: 1\r\nOrigin: http://127.0.0.1:8080\r\n\r\n",
        ) else {
            panic!("parse");
        };
        match st.dispatch_http(&valid_post, &cfg, 1000) {
            HttpAction::Json { body, .. } => {
                assert!(body.contains("\"ok\":true"));
                assert!(body.contains("\"filled\":true"));
            }
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(st.engine.positions.len(), 1);

        // Live ticker & SSE frame generation work cleanly.
        let mut last_seq = 0;
        st.tick(1_797_700_000_500);
        let sse = st.build_stream_payload(1_797_700_000_500, &mut last_seq);
        assert!(sse.contains("\"quotes\":["));
        assert!(sse.contains("\"account\":{"));
    }

    #[test]
    fn overflow_notional_cannot_mint_negative_margin() {
        // Regression test for the i128 -> i64 notional overflow found by CellProof (Verus + Z3):
        // price = $100,000,000 (1e14 micro), qty = 100,000 (1e11 micro) => 1e19 micro > i64::MAX.
        let mut eng = PaperEngine::new();
        eng.set_last_price(1, 96_500 * PRICE_SCALE);
        let res = eng.place_order(
            1,
            Side::Long,
            OrderKind::Limit,
            100_000 * PRICE_SCALE,
            100_000_000 * PRICE_SCALE,
            0,
            0,
            0,
            1,
        );
        assert_eq!(res, Err(EngineError::InsufficientMargin));
        assert_eq!(eng.orders.len(), 0);
        assert_eq!(eng.account_snapshot().margin_used_micro, 0);
    }
}
