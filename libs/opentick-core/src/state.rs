// SPDX-License-Identifier: MIT
// Ported from https://github.com/RitOnchain/opentick (MIT License, Copyright (c) 2026 RitOnchain).
//! Full OpenTick application state machine, live market ticker, security guards, and HTTP/SSE API router.
//! Shared across both `cells/apps/opentick` (Cellos cooperative IPC HTTP+SSE server) and
//! `gui/cells/apps/opentick-gui` (Native Lipos Desktop GUI).

use crate::adapters::{MarketDataProvider, SeedProvider};
use crate::dom::OrderBook;
use crate::engine::PaperEngine;
use crate::geometry::{evaluate_line_alerts, AlertLine, DrawingKind};
use crate::http::{self, HttpRequest};
use crate::indicators::{atr, bollinger_bands, ema, macd, rsi, sma, stochastic, vwap};
use crate::json;
use crate::math::f64_round;
use crate::replay::{ReplayController, ReplayState};
use crate::series::{find_bar_index, resample, tail, CandleSeries};
use crate::types::{Candle, Instrument, OrderKind, OrderStatus, Side, Timeframe, PRICE_SCALE};
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};

/// Default one-minute history retained in memory: 30 days (`43,200` bars/market).
pub const HISTORY_MINUTES: usize = 30 * 1_440;
/// Default daily history before the 1-minute window: ~2 years (`700` bars/market).
pub const DAILY_DAYS: usize = 700;
/// Maximum daily bars kept before the 1-minute window (~3 years).
pub const MAX_DAILY_BARS: usize = 1_100;
/// Ticker cadence in milliseconds (twice per second).
pub const TICK_MS: u64 = 500;
/// Maximum recent events retained in the SSE ring buffer.
pub const MAX_EVENTS: usize = 200;
/// Maximum simultaneous HTTP connections (including SSE streams).
pub const MAX_CONNECTIONS: usize = 64;
/// Maximum simultaneous SSE live streams.
pub const MAX_STREAMS: usize = 16;
/// Maximum active price alerts.
pub const MAX_ALERTS: usize = 200;

#[derive(Clone, Debug)]
pub struct Market {
    pub instrument: Instrument,
    pub minutes: CandleSeries,
    pub daily_old: Vec<Candle>,
    pub last_price: f64,
    pub replay: ReplayController,
    pub replay_tf: Timeframe,
    pub replay_time: u64,
}

#[derive(Clone, Debug)]
pub struct StreamEvent {
    pub seq: u64,
    pub json: String,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub token: String,
}

impl Config {
    pub fn new(token: String) -> Self {
        Self { token }
    }
}

#[derive(Clone, Debug)]
pub struct AppState {
    pub provider: SeedProvider,
    pub markets: Vec<Market>,
    pub engine: PaperEngine,
    pub alerts: Vec<AlertLine>,
    pub next_alert_id: u64,
    pub events: Vec<StreamEvent>,
    pub next_seq: u64,
    pub seen_rejected: u64,
    pub max_history_minutes: usize,
}

/// Converts a validated decimal amount (`0..=1e9`) into fixed-point micro-units.
#[inline]
pub fn to_micro(v: f64) -> i64 {
    f64_round(v * (PRICE_SCALE as f64)) as i64
}

/// Outcome of routing an HTTP request against `AppState`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpAction {
    /// Serve the embedded static HTML document (`/` or `/index.html`).
    ServeHtml { head_only: bool },
    /// Upgrade connection into a persistent SSE stream (`GET /api/stream`).
    StartSseStream { initial_last_seq: u64 },
    /// Reply with `200 OK` JSON body and close.
    Json { body: String, head_only: bool },
    /// Reply with an error status line and `{"ok":false,"error":"..."}` JSON body, then close.
    Error {
        status: &'static str,
        message: String,
        head_only: bool,
    },
}

impl AppState {
    /// Initializes 4 markets with full 30-day 1m + 700-day daily history (matching upstream ~8 MB layout).
    pub fn new(now_ms: u64) -> Self {
        Self::with_history(now_ms, HISTORY_MINUTES, DAILY_DAYS)
    }

    /// Initializes 4 markets with custom 1-minute and daily history lengths.
    pub fn with_history(now_ms: u64, history_minutes: usize, daily_days: usize) -> Self {
        let provider = SeedProvider::new();
        let mut engine = PaperEngine::new();
        let mut markets = Vec::new();
        let now_sec = now_ms / 1000;
        for inst in provider.instruments() {
            let minutes = provider.minute_history(inst.id, history_minutes, now_sec);
            let first_open = minutes.first().map_or(1.0, |c| c.open);
            let first_time = minutes.first().map_or(now_sec, |c| c.time);
            let daily_old = provider.daily_history(inst.id, daily_days, first_time, first_open);
            let last = minutes.last().map_or(first_open, |c| c.close);
            engine.set_last_price(inst.id, to_micro(last));
            let len = minutes.len();
            let id = inst.id;
            markets.push(Market {
                instrument: inst,
                minutes: CandleSeries::from_bars(id, Timeframe::M1, minutes),
                daily_old,
                last_price: last,
                replay: ReplayController::new(id, len),
                replay_tf: Timeframe::M1,
                replay_time: 0,
            });
        }
        Self {
            provider,
            markets,
            engine,
            alerts: Vec::new(),
            next_alert_id: 1,
            events: Vec::new(),
            next_seq: 1,
            seen_rejected: 0,
            max_history_minutes: history_minutes,
        }
    }

    pub fn market_index(&self, symbol_id: u32) -> Option<usize> {
        self.markets
            .iter()
            .position(|m| m.instrument.id == symbol_id)
    }

    pub fn push_event(&mut self, event_json: String) {
        let seq = self.next_seq;
        self.next_seq += 1;
        if self.events.len() >= MAX_EVENTS {
            self.events.remove(0);
        }
        self.events.push(StreamEvent {
            seq,
            json: event_json,
        });
    }

    /// Advances all 4 markets by one tick: ingests live candle data, marks the paper account
    /// (orders, SL/TP, maintenance liquidation), evaluates alerts, and steps active bar replays.
    pub fn tick(&mut self, t_ms: u64) {
        let t_sec = t_ms / 1000;
        let max_hist = self.max_history_minutes;
        for idx in 0..self.markets.len() {
            let id = self.markets[idx].instrument.id;
            let prev = self.markets[idx].last_price;
            let price = self.provider.next_price(id, prev);
            let volume = self.provider.next_tick_volume(id);
            if !(price.is_finite() && price > 0.0 && volume.is_finite() && volume >= 0.0) {
                continue;
            }
            self.markets[idx].minutes.ingest_tick(t_sec, price, volume);
            self.markets[idx].last_price = price;
            trim_history(&mut self.markets[idx], max_hist);

            let closed = self.engine.mark(id, to_micro(price), t_ms);
            for c in &closed {
                let ev = format!(
                    "{{\"type\":\"close\",\"position\":{}}}",
                    json::encode_closed(c)
                );
                self.push_event(ev);
            }

            let fired = evaluate_line_alerts(&mut self.alerts, id, prev, price, t_sec);
            for f in &fired {
                let label = self
                    .alerts
                    .iter()
                    .find(|a| a.id == f.line_id)
                    .map(|a| a.label.as_str())
                    .unwrap_or("");
                let ev = format!(
                    "{{\"type\":\"alert\",\"alertId\":{},\"symbolId\":{},\"linePrice\":{:.6},\"price\":{:.6},\"label\":\"{}\",\"t\":{}}}",
                    f.line_id,
                    id,
                    json::safe(f.line_price),
                    json::safe(f.price),
                    json::escape(label),
                    f.time_sec
                );
                self.push_event(ev);
            }

            advance_replay(&mut self.markets[idx]);
        }

        let total = self.engine.rejected_total;
        if total > self.seen_rejected {
            let fresh = (total - self.seen_rejected) as usize;
            let n = self.engine.rejected.len();
            let from = n.saturating_sub(fresh);
            for r in from..n {
                let ord = self.engine.rejected[r];
                let ev = format!(
                    "{{\"type\":\"rejected\",\"order\":{}}}",
                    json::encode_order(&ord)
                );
                self.push_event(ev);
            }
            self.seen_rejected = total;
        }
    }

    /// Builds one SSE JSON payload for a subscriber tracking `last_seq` (updating `last_seq`).
    pub fn build_stream_payload(&self, now_ms: u64, last_seq: &mut u64) -> String {
        let mut s = String::with_capacity(1024);
        s.push_str("{\"t\":");
        s.push_str(&now_ms.to_string());
        s.push_str(",\"quotes\":[");
        for (i, m) in self.markets.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let (bid, ask) = quote(m);
            s.push_str(&format!(
                "{{\"id\":{},\"last\":{:.6},\"bid\":{:.6},\"ask\":{:.6},\"change24h\":{:.4},\"replay\":\"{}\"}}",
                m.instrument.id,
                json::safe(m.last_price),
                json::safe(bid),
                json::safe(ask),
                json::safe(change_24h(m)),
                m.replay.state.label()
            ));
        }
        s.push_str("],\"account\":");
        s.push_str(&json::encode_snapshot(&self.engine.account_snapshot()));
        s.push_str(",\"events\":[");
        let mut first = true;
        for ev in &self.events {
            if ev.seq > *last_seq {
                if !first {
                    s.push(',');
                }
                first = false;
                s.push_str(&ev.json);
                *last_seq = ev.seq;
            }
        }
        s.push_str("]}");
        s
    }

    /// Dispatches one parsed HTTP/1.x request with full upstream security gates & API compatibility.
    pub fn dispatch_http(&mut self, req: &HttpRequest, cfg: &Config, now_ms: u64) -> HttpAction {
        let head_only = req.method == "HEAD";
        if cfg.token.is_empty() && !host_allowed(&req.host) {
            return HttpAction::Error {
                status: "403 Forbidden",
                message: String::from(
                    "Open OpenTick by localhost or an IP address, or set OPENTICK_TOKEN to serve it under a domain name",
                ),
                head_only,
            };
        }
        let is_get = req.method == "GET" || head_only;
        let is_post = req.method == "POST";
        if !is_get && !is_post {
            return HttpAction::Error {
                status: "405 Method Not Allowed",
                message: String::from("Only GET and POST are supported"),
                head_only,
            };
        }
        let path = req.path.as_str();
        let q = req.query.as_str();

        if is_get && (path == "/" || path == "/index.html") {
            return HttpAction::ServeHtml { head_only };
        }
        if is_get && path == "/api/health" {
            return HttpAction::Json {
                body: String::from(
                    "{\"ok\":true,\"name\":\"opentick\",\"server\":\"native\",\"platform\":\"cellos-rust\"}",
                ),
                head_only,
            };
        }
        if !cfg.token.is_empty() && path.starts_with("/api/") && !token_ok(req, q, &cfg.token) {
            return HttpAction::Error {
                status: "401 Unauthorized",
                message: String::from(
                    "This server needs its access token: open the page with ?token=YOUR_TOKEN",
                ),
                head_only,
            };
        }
        if is_post && !same_origin_post(req) {
            return HttpAction::Error {
                status: "403 Forbidden",
                message: String::from("Cross-site requests are not allowed"),
                head_only,
            };
        }
        if is_get && path == "/api/stream" {
            return HttpAction::StartSseStream {
                initial_last_seq: self.next_seq.saturating_sub(1),
            };
        }

        let res = match (is_get, is_post, path) {
            (true, _, "/api/instruments") => Ok(self.api_instruments()),
            (true, _, "/api/candles") => self.api_candles(q),
            (true, _, "/api/dom") => self.api_dom(q),
            (true, _, "/api/account") => Ok(self.api_account()),
            (true, _, "/api/alerts") => self.api_alert_list(q),
            (true, _, "/api/replay") => self.api_replay(q, false),
            (_, true, "/api/orders") => self.api_place_order(q, now_ms),
            (_, true, "/api/orders/cancel") => self.api_cancel_order(q),
            (_, true, "/api/positions/close") => self.api_close_position(q, now_ms),
            (_, true, "/api/positions/modify") => self.api_modify_position(q),
            (_, true, "/api/account/reset") => {
                self.engine.reset();
                self.seen_rejected = self.engine.rejected_total;
                Ok(String::from("{\"ok\":true}"))
            }
            (_, true, "/api/alerts") => self.api_alert_create(q),
            (_, true, "/api/alerts/delete") => self.api_alert_delete(q),
            (_, true, "/api/replay") => self.api_replay(q, true),
            _ => Err(("404 Not Found", String::from("Not found"))),
        };

        match res {
            Ok(body) => HttpAction::Json { body, head_only },
            Err((status, message)) => HttpAction::Error {
                status,
                message,
                head_only,
            },
        }
    }

    fn api_instruments(&self) -> String {
        let mut s = String::from("[");
        for (i, m) in self.markets.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let (bid, ask) = quote(m);
            s.push_str(&json::encode_instrument(
                &m.instrument,
                m.last_price,
                bid,
                ask,
                change_24h(m),
            ));
        }
        s.push(']');
        s
    }

    fn api_candles(&self, query: &str) -> Result<String, (&'static str, String)> {
        let sym = symbol_param(query).map_err(bad)?;
        let tf = match http::query_param(query, "tf") {
            Some(v) => Timeframe::from_label(&v).ok_or((
                "400 Bad Request",
                String::from("Unknown timeframe; use 1m, 5m, 15m, 30m, 1h, 4h, 1d or 1w"),
            ))?,
            None => Timeframe::M1,
        };
        let limit = (http::param_u64(query, "limit", 500).map_err(bad)? as usize).clamp(10, 5_000);
        let idx = self
            .market_index(sym)
            .ok_or(("404 Not Found", String::from("Unknown symbol")))?;
        let m = &self.markets[idx];
        let cutoff = replay_cutoff(m);
        let bars = tail(&bars_for(m, tf, cutoff), limit + 1_500);
        let shown = tail(&bars, limit);
        let from = shown.first().map_or(0, |c| c.time);

        let sma_p = period(query, "sma", 20).map_err(bad)?;
        let ema_p = period(query, "ema", 50).map_err(bad)?;
        let bb_p = period(query, "bb", 20).map_err(bad)?;
        let bb_k = match http::opt_amount(query, "bbk").map_err(bad)? {
            Some(k) if k > 0.0 && k <= 10.0 => k,
            Some(_) => {
                return Err((
                    "400 Bad Request",
                    String::from("Parameter 'bbk' must be above 0 and at most 10"),
                ));
            }
            None => 2.0,
        };
        let rsi_p = period(query, "rsi", 14).map_err(bad)?;
        let atr_p = period(query, "atr", 14).map_err(bad)?;
        let st_k = period(query, "stochk", 14).map_err(bad)?;
        let st_d = period(query, "stochd", 3).map_err(bad)?;
        let session = if matches!(tf, Timeframe::D1 | Timeframe::W1) {
            0
        } else {
            86_400
        };

        let s20 = sma(&bars, sma_p);
        let e50 = ema(&bars, ema_p);
        let r = rsi(&bars, rsi_p);
        let bb = bollinger_bands(&bars, bb_p, bb_k);
        let vw = vwap(&bars, session);
        let md = macd(&bars, 12, 26, 9);
        let at = atr(&bars, atr_p);
        let so = stochastic(&bars, st_k, st_d);

        let mut s = String::with_capacity(shown.len() * 400);
        s.push_str("{\"symbolId\":");
        s.push_str(&sym.to_string());
        s.push_str(",\"tf\":\"");
        s.push_str(tf.label());
        s.push_str("\",\"replay\":\"");
        s.push_str(m.replay.state.label());
        s.push_str("\",\"candles\":");
        s.push_str(&json::encode_candles(&shown));
        s.push_str(",\"sma\":");
        s.push_str(&json::encode_indicator(&s20, from));
        s.push_str(",\"ema\":");
        s.push_str(&json::encode_indicator(&e50, from));
        s.push_str(",\"bbUpper\":");
        s.push_str(&json::encode_indicator(&bb.upper, from));
        s.push_str(",\"bbMiddle\":");
        s.push_str(&json::encode_indicator(&bb.middle, from));
        s.push_str(",\"bbLower\":");
        s.push_str(&json::encode_indicator(&bb.lower, from));
        s.push_str(",\"vwap\":");
        s.push_str(&json::encode_indicator(&vw, from));
        s.push_str(",\"rsi\":");
        s.push_str(&json::encode_indicator(&r, from));
        s.push_str(",\"macd\":");
        s.push_str(&json::encode_indicator(&md.macd, from));
        s.push_str(",\"macdSignal\":");
        s.push_str(&json::encode_indicator(&md.signal, from));
        s.push_str(",\"macdHist\":");
        s.push_str(&json::encode_indicator(&md.histogram, from));
        s.push_str(",\"atr\":");
        s.push_str(&json::encode_indicator(&at, from));
        s.push_str(",\"stochK\":");
        s.push_str(&json::encode_indicator(&so.k, from));
        s.push_str(",\"stochD\":");
        s.push_str(&json::encode_indicator(&so.d, from));
        s.push('}');
        Ok(s)
    }

    fn api_dom(&self, query: &str) -> Result<String, (&'static str, String)> {
        let sym = symbol_param(query).map_err(bad)?;
        let levels = (http::param_u64(query, "levels", 12).map_err(bad)? as usize).clamp(1, 50);
        let idx = self
            .market_index(sym)
            .ok_or(("404 Not Found", String::from("Unknown symbol")))?;
        let m = &self.markets[idx];
        let book = OrderBook::synthetic_from_mid(
            sym,
            to_micro(m.last_price),
            m.instrument.tick_size_micro,
            levels,
        );
        Ok(json::encode_dom(&book))
    }

    fn api_account(&self) -> String {
        let e = &self.engine;
        json::encode_account(
            &e.account_snapshot(),
            &e.positions,
            &e.orders,
            &e.fills,
            &e.closed,
            &e.rejected,
        )
    }

    fn api_place_order(
        &mut self,
        query: &str,
        now_ms: u64,
    ) -> Result<String, (&'static str, String)> {
        let sym = symbol_param(query).map_err(bad)?;
        let side = parse_side(query).map_err(bad)?;
        let kind = parse_kind(query).map_err(bad)?;
        let qty = match http::opt_amount(query, "qty").map_err(bad)? {
            Some(q) => to_micro(q),
            None => return Err(bad(String::from("Parameter 'qty' is required"))),
        };
        if qty <= 0 {
            return Err(bad(String::from("Quantity must be greater than zero")));
        }
        let price = to_micro(http::amount_or_zero(query, "price").map_err(bad)?);
        let stop = to_micro(http::amount_or_zero(query, "stop").map_err(bad)?);
        let sl = to_micro(http::amount_or_zero(query, "sl").map_err(bad)?);
        let tp = to_micro(http::amount_or_zero(query, "tp").map_err(bad)?);

        let idx = self
            .market_index(sym)
            .ok_or(("404 Not Found", String::from("Unknown symbol")))?;
        let tick = self.markets[idx].instrument.tick_size_micro;
        if !on_tick(price, tick) || !on_tick(stop, tick) || !on_tick(sl, tick) || !on_tick(tp, tick)
        {
            return Err(bad(tick_error(tick)));
        }
        match self
            .engine
            .place_order(sym, side, kind, qty, price, stop, sl, tp, now_ms)
        {
            Ok(o) => {
                let filled = o.status == OrderStatus::Filled;
                Ok(format!(
                    "{{\"ok\":true,\"orderId\":{},\"filled\":{}}}",
                    o.id, filled
                ))
            }
            Err(e) => Err(bad(String::from(e.message()))),
        }
    }

    fn api_close_position(
        &mut self,
        query: &str,
        now_ms: u64,
    ) -> Result<String, (&'static str, String)> {
        let id = http::opt_u64(query, "id")
            .map_err(bad)?
            .ok_or_else(|| bad(String::from("Parameter 'id' is required")))?;
        let qty = match http::opt_amount(query, "qty").map_err(bad)? {
            None => 0,
            Some(q) => {
                let micro = to_micro(q);
                if micro <= 0 {
                    return Err(bad(String::from(
                        "Parameter 'qty' must be greater than zero; leave it out to close the whole position",
                    )));
                }
                micro
            }
        };
        match self.engine.close_position(id, qty, now_ms) {
            Ok(c) => Ok(format!(
                "{{\"ok\":true,\"realizedPnl\":{:.2},\"fee\":{:.2},\"partial\":{}}}",
                json::micro(c.realized_pnl_micro),
                json::micro(c.fee_micro),
                c.partial
            )),
            Err(e) => Err(bad(String::from(e.message()))),
        }
    }

    fn api_modify_position(&mut self, query: &str) -> Result<String, (&'static str, String)> {
        let id = http::opt_u64(query, "id")
            .map_err(bad)?
            .ok_or_else(|| bad(String::from("Parameter 'id' is required")))?;
        let sl = to_micro(http::amount_or_zero(query, "sl").map_err(bad)?);
        let tp = to_micro(http::amount_or_zero(query, "tp").map_err(bad)?);
        let mut tick = 0i64;
        for pos in &self.engine.positions {
            if pos.id == id {
                if let Some(mi) = self.market_index(pos.symbol_id) {
                    tick = self.markets[mi].instrument.tick_size_micro;
                }
            }
        }
        if !on_tick(sl, tick) || !on_tick(tp, tick) {
            return Err(bad(tick_error(tick)));
        }
        match self.engine.modify_position(id, sl, tp) {
            Ok(()) => Ok(String::from("{\"ok\":true}")),
            Err(e) => Err(bad(String::from(e.message()))),
        }
    }

    fn api_cancel_order(&mut self, query: &str) -> Result<String, (&'static str, String)> {
        let id = http::opt_u64(query, "id")
            .map_err(bad)?
            .ok_or_else(|| bad(String::from("Parameter 'id' is required")))?;
        match self.engine.cancel_order(id) {
            Ok(_) => Ok(String::from("{\"ok\":true}")),
            Err(e) => Err(("404 Not Found", String::from(e.message()))),
        }
    }

    fn api_alert_create(&mut self, query: &str) -> Result<String, (&'static str, String)> {
        let sym = symbol_param(query).map_err(bad)?;
        let p1 = match http::opt_amount(query, "p1").map_err(bad)? {
            Some(p) if p > 0.0 => p,
            _ => return Err(bad(String::from("Parameter 'p1' must be a positive price"))),
        };
        let kind = match http::query_param(query, "kind") {
            Some(v) => match v.as_str() {
                "horizontal" => DrawingKind::Horizontal,
                "trendline" => DrawingKind::Trendline,
                "ray" => DrawingKind::Ray,
                "extended" => DrawingKind::Extended,
                _ => {
                    return Err(bad(String::from(
                        "Parameter 'kind' must be horizontal, trendline, ray or extended",
                    )));
                }
            },
            None => DrawingKind::Horizontal,
        };
        let t1 = http::param_u64(query, "t1", 0).map_err(bad)?;
        let t2 = http::param_u64(query, "t2", 0).map_err(bad)?;
        let p2 = match http::opt_amount(query, "p2").map_err(bad)? {
            Some(p) if p > 0.0 => p,
            Some(_) => return Err(bad(String::from("Parameter 'p2' must be a positive price"))),
            None => p1,
        };
        let mut label = http::query_param(query, "label").unwrap_or_default();
        if label.len() > 80 {
            label = String::from("Alert");
        }
        if self.market_index(sym).is_none() {
            return Err(("404 Not Found", String::from("Unknown symbol")));
        }
        if self.alerts.len() >= MAX_ALERTS {
            return Err(bad(String::from(
                "Too many alerts (the limit is 200); delete some first",
            )));
        }
        if kind != DrawingKind::Horizontal && t1 == t2 {
            return Err(bad(String::from(
                "A sloped alert needs two different times",
            )));
        }
        let id = self.next_alert_id;
        self.next_alert_id += 1;
        let line = if kind == DrawingKind::Horizontal {
            AlertLine::horizontal(id, sym, p1, label)
        } else {
            AlertLine::trendline(id, sym, t1, p1, t2, p2, kind, label)
        };
        let body = format!("{{\"ok\":true,\"alert\":{}}}", json::encode_alert(&line));
        self.alerts.push(line);
        Ok(body)
    }

    fn api_alert_list(&self, query: &str) -> Result<String, (&'static str, String)> {
        let sym = http::param_u64(query, "symbol", 0).map_err(bad)? as u32;
        let mut s = String::from("[");
        let mut first = true;
        for a in &self.alerts {
            if sym == 0 || a.symbol_id == sym {
                if !first {
                    s.push(',');
                }
                first = false;
                s.push_str(&json::encode_alert(a));
            }
        }
        s.push(']');
        Ok(s)
    }

    fn api_alert_delete(&mut self, query: &str) -> Result<String, (&'static str, String)> {
        let id = http::opt_u64(query, "id")
            .map_err(bad)?
            .ok_or_else(|| bad(String::from("Parameter 'id' is required")))?;
        if let Some(idx) = self.alerts.iter().position(|a| a.id == id) {
            self.alerts.remove(idx);
            Ok(String::from("{\"ok\":true}"))
        } else {
            Err(("404 Not Found", String::from("Alert not found")))
        }
    }

    fn api_replay(&mut self, query: &str, is_post: bool) -> Result<String, (&'static str, String)> {
        let sym = symbol_param(query).map_err(bad)?;
        let idx = self
            .market_index(sym)
            .ok_or(("404 Not Found", String::from("Unknown symbol")))?;
        if is_post {
            let action = http::query_param(query, "action").unwrap_or_default();
            let index = http::opt_u64(query, "index").map_err(bad)?;
            let value = http::param_u64(query, "value", 1).map_err(bad)?;
            let m = &mut self.markets[idx];
            match action.as_str() {
                "start" => {
                    let tf = match http::query_param(query, "tf") {
                        Some(v) => Timeframe::from_label(&v)
                            .ok_or(("400 Bad Request", String::from("Unknown timeframe")))?,
                        None => Timeframe::M1,
                    };
                    let len = bars_for(m, tf, None).len();
                    m.replay_tf = tf;
                    m.replay.len = len;
                    let start = index
                        .map(|i| i as usize)
                        .unwrap_or_else(|| len.saturating_sub(100));
                    m.replay.start(start);
                }
                "play" => m.replay.play(),
                "pause" => m.replay.pause(),
                "step" => {
                    if m.replay.state == ReplayState::Playing {
                        m.replay.pause();
                    }
                    m.replay.step();
                }
                "speed" => m
                    .replay
                    .set_speed(if value > 10 { 0 } else { value as u32 }),
                "seek" => m.replay.seek(index.map_or(0, |i| i as usize)),
                "stop" => {
                    let len = bars_for(m, m.replay_tf, None).len();
                    m.replay.len = len;
                    m.replay.stop();
                }
                _ => return Err(bad(String::from("Unknown replay action"))),
            }
            remember_replay_time(m);
        }
        Ok(replay_json(&self.markets[idx]))
    }
}

pub fn bars_for(m: &Market, tf: Timeframe, cutoff_sec: Option<u64>) -> Vec<Candle> {
    let all = &m.minutes.bars;
    let visible = match cutoff_sec {
        Some(c) => find_bar_index(all, c).map_or(0, |i| i + 1),
        None => all.len(),
    };
    let mins = &all[..visible];
    match tf {
        Timeframe::M1 => mins.to_vec(),
        Timeframe::D1 => daily_bars(m, mins, cutoff_sec),
        Timeframe::W1 => resample(&daily_bars(m, mins, cutoff_sec), Timeframe::W1),
        _ => resample(mins, tf),
    }
}

fn daily_bars(m: &Market, mins: &[Candle], cutoff_sec: Option<u64>) -> Vec<Candle> {
    let mut out = Vec::with_capacity(m.daily_old.len() + 40);
    for &c in &m.daily_old {
        if cutoff_sec.is_none_or(|cut| c.time <= cut) {
            out.push(c);
        }
    }
    let recent = resample(mins, Timeframe::D1);
    out.extend_from_slice(&recent);
    out
}

pub fn replay_cutoff(m: &Market) -> Option<u64> {
    if m.replay.state == ReplayState::Off {
        return None;
    }
    let bars = bars_for(m, m.replay_tf, None);
    if bars.is_empty() {
        return None;
    }
    let idx = m.replay.cursor.min(bars.len() - 1);
    Some(bars[idx].time + m.replay_tf.interval_secs() - 1)
}

pub fn advance_replay(m: &mut Market) {
    if m.replay.state == ReplayState::Off {
        return;
    }
    let bars = bars_for(m, m.replay_tf, None);
    m.replay.len = bars.len();
    let idx = find_bar_index(&bars, m.replay_time).unwrap_or(0);
    m.replay.seek(idx);
    m.replay.tick();
    if !bars.is_empty() {
        let c = m.replay.cursor.min(bars.len() - 1);
        m.replay_time = bars[c].time;
    }
}

pub fn remember_replay_time(m: &mut Market) {
    let bars = bars_for(m, m.replay_tf, None);
    if !bars.is_empty() {
        let idx = m.replay.cursor.min(bars.len() - 1);
        m.replay_time = bars[idx].time;
    }
}

pub fn quote(m: &Market) -> (f64, f64) {
    let tick = m.instrument.tick_size_micro;
    let book = OrderBook::synthetic_from_mid(m.instrument.id, to_micro(m.last_price), tick, 1);
    let bid = book
        .bids
        .first()
        .map_or(m.last_price, |b| json::micro(b.price_micro));
    let ask = book
        .asks
        .first()
        .map_or(m.last_price, |a| json::micro(a.price_micro));
    (bid, ask)
}

pub fn change_24h(m: &Market) -> f64 {
    let bars = &m.minutes.bars;
    let Some(last_bar) = bars.last() else {
        return 0.0;
    };
    let then = last_bar.time.saturating_sub(86_400);
    match find_bar_index(bars, then) {
        Some(i) if bars[i].close > 0.0 => (m.last_price - bars[i].close) / bars[i].close * 100.0,
        _ => 0.0,
    }
}

fn trim_history(m: &mut Market, max_history_minutes: usize) {
    let n = m.minutes.bars.len();
    if n <= max_history_minutes + 1_440 {
        return;
    }
    let first_day = m.minutes.bars[0].time / 86_400;
    let boundary = (first_day + 1) * 86_400;
    let mut cut = 0usize;
    while cut < n && m.minutes.bars[cut].time < boundary {
        cut += 1;
    }
    if cut == 0 || cut >= n {
        return;
    }
    let old_day = resample(&m.minutes.bars[..cut], Timeframe::D1);
    m.daily_old.extend_from_slice(&old_day);
    m.minutes.bars.drain(..cut);
    let d = m.daily_old.len();
    if d > MAX_DAILY_BARS {
        m.daily_old.drain(..(d - MAX_DAILY_BARS));
    }
}

fn replay_json(m: &Market) -> String {
    let bars = bars_for(m, m.replay_tf, None);
    let time = if !bars.is_empty() && m.replay.cursor < bars.len() {
        bars[m.replay.cursor].time
    } else {
        0
    };
    format!(
        "{{\"ok\":true,\"state\":\"{}\",\"tf\":\"{}\",\"cursor\":{},\"len\":{},\"speed\":{},\"time\":{},\"chartOnly\":true}}",
        m.replay.state.label(),
        m.replay_tf.label(),
        m.replay.cursor,
        bars.len(),
        m.replay.speed,
        time
    )
}

fn period(query: &str, key: &str, default: u64) -> Result<usize, String> {
    let v = http::param_u64(query, key, default)?;
    Ok((v as usize).clamp(1, 500))
}

fn symbol_param(query: &str) -> Result<u32, String> {
    let v = http::param_u64(query, "symbol", 1)?;
    if v > 1_000_000 {
        return Err(String::from("Unknown symbol"));
    }
    Ok(v as u32)
}

fn bad(e: String) -> (&'static str, String) {
    ("400 Bad Request", e)
}

fn parse_side(query: &str) -> Result<Side, String> {
    match http::query_param(query, "side") {
        Some(v) => {
            let lower = v.to_ascii_lowercase();
            if lower == "long" || lower == "buy" {
                Ok(Side::Long)
            } else if lower == "short" || lower == "sell" {
                Ok(Side::Short)
            } else {
                Err(String::from(
                    "Parameter 'side' must be LONG, SHORT, BUY or SELL",
                ))
            }
        }
        None => Err(String::from("Parameter 'side' is required (LONG or SHORT)")),
    }
}

fn parse_kind(query: &str) -> Result<OrderKind, String> {
    match http::query_param(query, "kind") {
        None => Ok(OrderKind::Market),
        Some(v) => match v.to_ascii_lowercase().as_str() {
            "market" => Ok(OrderKind::Market),
            "limit" => Ok(OrderKind::Limit),
            "stop" => Ok(OrderKind::Stop),
            "stop_limit" => Ok(OrderKind::StopLimit),
            _ => Err(String::from(
                "Parameter 'kind' must be MARKET, LIMIT, STOP or STOP_LIMIT",
            )),
        },
    }
}

#[inline]
pub const fn on_tick(price_micro: i64, tick_micro: i64) -> bool {
    price_micro == 0 || tick_micro <= 0 || price_micro % tick_micro == 0
}

fn tick_error(tick_micro: i64) -> String {
    format!(
        "Prices must be multiples of the tick size {}",
        json::micro(tick_micro)
    )
}

/// DNS-rebinding guard: without `OPENTICK_TOKEN`, only `localhost`, IPv4, or bracketed IPv6 `Host` is allowed.
pub fn host_allowed(host: &str) -> bool {
    let b = host.as_bytes();
    if b.is_empty() {
        return false;
    }
    if b[0] == b'[' {
        return b[1..].contains(&b']');
    }
    let end = b.iter().position(|&c| c == b':').unwrap_or(b.len());
    if &host[..end] == "localhost" {
        return true;
    }
    let mut dots = 0usize;
    let mut digits = 0usize;
    for &c in &b[..end] {
        if c == b'.' {
            if digits == 0 {
                return false;
            }
            dots += 1;
            digits = 0;
        } else if c.is_ascii_digit() {
            digits += 1;
            if digits > 3 {
                return false;
            }
        } else {
            return false;
        }
    }
    dots == 3 && digits > 0
}

/// CSRF guard: every `POST` must carry `X-OpenTick` and same-origin `Origin` / `Sec-Fetch-Site`.
pub fn same_origin_post(req: &HttpRequest) -> bool {
    if !req.opentick_header {
        return false;
    }
    if !req.origin.is_empty()
        && req.origin != format!("http://{}", req.host)
        && req.origin != format!("https://{}", req.host)
    {
        return false;
    }
    if !req.fetch_site.is_empty() && req.fetch_site != "same-origin" && req.fetch_site != "none" {
        return false;
    }
    true
}

/// Constant-time token comparison.
pub fn same_secret(a: &str, b: &str) -> bool {
    let x = a.as_bytes();
    let y = b.as_bytes();
    if x.len() != y.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..x.len() {
        diff |= x[i] ^ y[i];
    }
    diff == 0
}

pub fn token_ok(req: &HttpRequest, query: &str, token: &str) -> bool {
    if same_secret(&req.token, token) {
        return true;
    }
    http::query_param(query, "token").is_some_and(|t| same_secret(&t, token))
}
