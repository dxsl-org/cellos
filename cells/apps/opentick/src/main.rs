// SPDX-License-Identifier: MIT
// Ported from https://github.com/RitOnchain/opentick (MIT License, Copyright (c) 2026 RitOnchain).
//! `opentick` — Native Cellos HTTP/1.1 + Server-Sent Events trading terminal Cell.
//!
//! Usage on Cellos (`cellbox sh`):
//!   `opentick`                       (listens on :8080, full 30-day 1m + 2-year 1d history)
//!   `opentick 9000 --token SECRET`   (listens on :9000, requires `X-OpenTick-Token` or `?token=`)
//!   `opentick 8080 --compact`        (3-day 1m + 180-day 1d history for low-RAM boards)

#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]
#![forbid(unsafe_code)]

extern crate alloc;
extern crate ostd;

mod reactor;

use abi::syscall::service;
use alloc::string::String;
use opentick_core::state::{AppState, Config};
use ostd::io::{print, print_usize, println};
use ostd::service::provider_tid;
use ostd::syscall::sys_yield;

// Zero raw hardware capabilities: talks exclusively to `service-net` via capability-gated IPC.
abi::declare_manifest!(block_io = false, network = false, spawn = false);
abi::declare_syscalls![Send, Recv, Log, LookupServiceBound, StateRestore, GetTime];

// 16 MiB Cell heap accommodates 30 days x 4 markets of 1m candles (~8.04 MiB) + HTTP/SSE buffers.
#[cfg(target_os = "none")]
ostd::declare_custom_heap!(16 * 1024 * 1024);

const DEFAULT_PORT: u16 = 8080;

#[cfg(not(test))]
ostd::cell_main!(cell_main);

fn parse_u16(s: &str) -> Option<u16> {
    if s.is_empty() {
        return None;
    }
    let mut n = 0u32;
    for ch in s.bytes() {
        if !ch.is_ascii_digit() {
            return None;
        }
        n = n * 10 + (ch - b'0') as u32;
        if n > 65535 {
            return None;
        }
    }
    Some(n as u16)
}

fn wait_for_net_service() -> usize {
    for _ in 0..200 {
        if let Some(tid) = provider_tid(service::NET) {
            return tid;
        }
        sys_yield();
    }
    println("opentick: service-net not found, parking");
    loop {
        sys_yield();
    }
}

fn cell_main() {
    #[cfg(target_os = "none")]
    init_custom_heap();

    let argv = ostd::args();
    let mut port = DEFAULT_PORT;
    let mut token = String::new();
    let mut compact = false;

    let mut i = 0usize;
    while i < argv.len() {
        let arg = argv[i].as_str();
        if arg == "--token" {
            if let Some(tok) = argv.get(i + 1) {
                token = tok.clone();
                i += 2;
                continue;
            }
            println("opentick: --token requires a non-empty secret value");
            return;
        } else if arg == "--compact" {
            compact = true;
        } else if let Some(p) = parse_u16(arg).filter(|&p| p > 0) {
            port = p;
        }
        i += 1;
    }

    println("opentick: initializing market engine (BTCUSD, ETHUSD, SOLUSD, XRPUSD)...");
    let now_ms = reactor::wall_ms();
    let state = if compact {
        AppState::with_history(now_ms, 3 * 1_440, 180)
    } else {
        AppState::new(now_ms)
    };
    let cfg = Config::new(token);

    let net_ep = wait_for_net_service();
    let Some(listen_cap) = reactor::listen(net_ep, port) else {
        println("opentick: failed to open TCP listener");
        return;
    };

    print("opentick: native Cellos server listening on :");
    print_usize(port as usize);
    println(" (embedded 134 KB terminal UI + SSE stream)");
    if cfg.token.is_empty() {
        println("opentick: DNS-rebinding & X-OpenTick CSRF protection active");
    } else {
        println("opentick: X-OpenTick-Token authentication required");
    }

    reactor::Reactor::new(listen_cap, net_ep, state, cfg).run();
}
