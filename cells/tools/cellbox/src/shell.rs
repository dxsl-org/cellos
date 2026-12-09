use crate::aliases::Aliases;
use crate::async_utils::AsyncStdin;
use crate::config_client::ConfigClient;
use crate::executor;
use crate::history::History;
use crate::jobs::Jobs;
use crate::parser;
use ostd::prelude::*;
use wire::config::ViConfig;

use alloc::collections::VecDeque;
use alloc::string::String;

pub struct ViShell<'a> {
    prompt: &'a str,
    // Held for its lifetime/connection side effects at construction; `export`
    // currently opens its own short-lived `ConfigClient` instead of reusing
    // this one (see `dispatch`). Reserved for a future shell-config feature
    // that reads config through the shell's own long-lived client.
    #[allow(dead_code)]
    config: ConfigClient,
    /// Legacy inline history (kept for AsyncStdin arrow-key compat).
    history: VecDeque<String>,
    /// New persistent history module.
    hist: History,
    jobs: Jobs,
    aliases: Aliases,
}

impl<'a> ViShell<'a> {
    pub fn new() -> Self {
        Self {
            prompt: "Cellos > ",
            config: ConfigClient::new(),
            history: VecDeque::with_capacity(32),
            hist: History::new(),
            jobs: Jobs::new(),
            aliases: Aliases::new(),
        }
    }

    pub async fn run(&mut self) {
        let stdin = AsyncStdin;

        // Boot quiet-down: after the shell starts, net DHCP and the supervisor
        // still emit a few messages on the SHARED UART for ~1-2s. Wait for the
        // console to settle so our first prompt is the LAST line on screen rather
        // than buried mid-scroll (which made the shell look dead). 200 × 10ms ≈ 2s.
        ostd::executor::sleep(200).await;
        executor::shell_println("");
        executor::shell_println("=== Cellos shell ready — type 'help' for commands ===");

        // The serial console is self-service (input `focus_routes`): until the shell
        // claims it, serial bytes follow the compositor's keyboard focus, so the first
        // window that takes focus would also receive every line typed at the console.
        // A claim from a non-compositor cell sets only the console route.
        let mut console_claimed = false;
        loop {
            if !console_claimed {
                console_claimed = ostd::input::request_focus();
            }
            // Show custom prompt if PATH set? Or USER?
            // For now static prompt.
            executor::shell_print(self.prompt);

            let buffer = stdin.read_line(128, &mut self.history).await;
            let len = buffer.len();

            if len > 0 {
                if let Ok(line) = core::str::from_utf8(&buffer) {
                    // Add to history if not empty and not repeat of last
                    let trim_line = line.trim();
                    // Skip comment lines (# prefix) without executing or adding to history.
                    if trim_line.starts_with('#') {
                        continue;
                    }
                    if !trim_line.is_empty()
                        && self.history.back().map(|s| s.as_str()) != Some(trim_line)
                    {
                        if self.history.len() >= 128 {
                            self.history.pop_front();
                        }
                        self.history.push_back(String::from(trim_line));
                        crate::history::record_history(trim_line);
                    }

                    let _ = self.dispatch(line).await;
                    // Check for `exit N` — built-in sets this flag. Terminate via an
                    // explicit clean `sys_exit` rather than returning up through
                    // `block_on`/the async stack: that unwind store-faults (scause=0xf)
                    // and would be reported as an ABNORMAL exit. A direct sys_exit yields
                    // a CLEAN exit (reason 0), which the supervisor's Transient policy
                    // treats as final (no restart) — `exit` means the user wants out.
                    if let Some(code) = crate::executor::take_exit_request() {
                        ostd::syscall::sys_exit(code as usize);
                    }
                }
            }
        }
    }

    /// Dispatch one shell line through the parser + executor.
    ///
    /// Alias expansion is applied before parsing.  Special built-ins that need
    /// direct shell state (`alias`, `unalias`, `export`, `echo`) are handled
    /// here before handing off to the executor.
    pub async fn dispatch(&mut self, line: &str) -> ViResult<()> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Ok(());
        }

        // ── Alias expansion ───────────────────────────────────────────────
        let expanded_storage;
        let effective = if let Some(exp) = self.aliases.expand(trimmed) {
            expanded_storage = exp;
            expanded_storage.as_str()
        } else {
            trimmed
        };

        // ── Shell-state built-ins (need &mut self) ────────────────────────
        let mut parts = effective.split_whitespace();
        let first = parts.next().unwrap_or("");

        match first {
            "history" if parts.next() == Some("-c") => {
                self.history.clear();
                crate::history::clear_history();
                return Ok(());
            }
            "alias" => {
                if let Some(arg) = parts.next() {
                    if let Some((k, v)) = arg.split_once('=') {
                        self.aliases.set(k, v.trim_matches('\'').trim_matches('"'));
                    }
                } else {
                    for (k, v) in self.aliases.list() {
                        executor::shell_print(k);
                        executor::shell_print("='");
                        executor::shell_print(v);
                        executor::shell_println("'");
                    }
                }
                return Ok(());
            }
            "unalias" => {
                if let Some(name) = parts.next() {
                    self.aliases.remove(name);
                }
                return Ok(());
            }
            "export" => {
                if let Some(arg) = parts.next() {
                    if let Some((k, v)) = arg.split_once('=') {
                        // service-config is the only decision point (Phase 01
                        // CP1, Q right): report its answer, never pre-filter.
                        let mut client = ConfigClient::new();
                        let (status, diagnostic) =
                            crate::config_client::export_outcome(k, client.set(k, v));
                        if let Some(message) = diagnostic {
                            executor::shell_stderrln(&message);
                        }
                        crate::shell_state::set_status(status);
                    }
                }
                return Ok(());
            }
            _ => {}
        }

        // ── Parse + execute ───────────────────────────────────────────────
        let ast = parser::parse(effective);
        // Finished background jobs show as Done in `jobs` once, then are dropped below.
        crate::bgjobs::report(&mut self.jobs);
        executor::execute(&ast, &mut self.jobs);
        self.hist.push(effective);
        self.jobs.reap_done();
        Ok(())
    }
}
