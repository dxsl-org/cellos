// SPDX-License-Identifier: MIT
// Ported from https://github.com/RitOnchain/opentick (MIT License, Copyright (c) 2026 RitOnchain).
//! Bar replay controller: play, pause, step, seek, and 1x/2x/5x/10x speed.

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ReplayState {
    Off,
    Paused,
    Playing,
}

impl ReplayState {
    pub const fn label(self) -> &'static str {
        match self {
            ReplayState::Off => "off",
            ReplayState::Paused => "paused",
            ReplayState::Playing => "playing",
        }
    }
}

#[derive(Copy, Clone, Debug)]
pub struct ReplayController {
    pub symbol_id: u32,
    pub state: ReplayState,
    /// Index of the last visible bar.
    pub cursor: usize,
    /// Bars advanced per step: 1, 2, 5, or 10.
    pub speed: u32,
    pub len: usize,
}

impl ReplayController {
    pub fn new(symbol_id: u32, len: usize) -> Self {
        Self {
            symbol_id,
            state: ReplayState::Off,
            cursor: len.saturating_sub(1),
            speed: 1,
            len,
        }
    }

    pub fn set_len(&mut self, len: usize) {
        self.len = len;
        if self.state == ReplayState::Off {
            self.cursor = len.saturating_sub(1);
        }
    }

    pub fn start(&mut self, index: usize) {
        self.state = ReplayState::Paused;
        self.seek(index);
    }

    pub fn stop(&mut self) {
        self.state = ReplayState::Off;
        self.cursor = self.len.saturating_sub(1);
    }

    pub fn play(&mut self) {
        if self.state != ReplayState::Off {
            self.state = ReplayState::Playing;
        }
    }

    pub fn pause(&mut self) {
        if self.state != ReplayState::Off {
            self.state = ReplayState::Paused;
        }
    }

    pub fn set_speed(&mut self, speed: u32) {
        if matches!(speed, 1 | 2 | 5 | 10) {
            self.speed = speed;
        }
    }

    pub fn seek(&mut self, index: usize) {
        if self.len == 0 {
            self.cursor = 0;
        } else if index >= self.len {
            self.cursor = self.len - 1;
        } else {
            self.cursor = index;
        }
    }

    pub fn step(&mut self) {
        if self.state == ReplayState::Off || self.len == 0 {
            return;
        }
        let target = self.cursor.saturating_add(self.speed as usize);
        if target >= self.len - 1 {
            self.cursor = self.len - 1;
            self.state = ReplayState::Paused;
        } else {
            self.cursor = target;
        }
    }

    pub fn tick(&mut self) {
        if self.state == ReplayState::Playing {
            self.step();
        }
    }

    pub fn visible(&self) -> usize {
        if self.state == ReplayState::Off {
            self.len
        } else {
            self.cursor + 1
        }
    }
}
