//! `xargs` argument building (B4): the pure half, host-tested.
//!
//! Input is split POSIX-style: blanks and newlines separate arguments, `'…'` and
//! `"…"` quote (no newline inside), `\` escapes the next character; `-0` splits
//! on NUL only and takes every byte literally. The executor runs each batch as
//! one command (`executor::cmd_xargs`).

extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Arguments one invocation receives when `-n` is not given.
pub const DEFAULT_BATCH: usize = 1024;

/// What `xargs` was asked to do.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    /// The command and its leading arguments (`echo` when none was given).
    pub command: Vec<String>,
    /// At most this many input arguments per invocation.
    pub batch: usize,
    /// `-r`: run nothing when the input holds no argument.
    pub no_run_if_empty: bool,
    /// `-0`: NUL-separated literal input.
    pub nul: bool,
}

/// Parse `xargs [-0] [-r] [-n N] [COMMAND [ARG...]]`. `Err` is the usage text.
pub fn parse(args: &[String]) -> Result<Plan, String> {
    let usage = || String::from("Usage: xargs [-0] [-r] [-n MAX] [COMMAND [ARG...]]");
    let mut plan = Plan {
        command: Vec::new(),
        batch: DEFAULT_BATCH,
        no_run_if_empty: false,
        nul: false,
    };
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "-0" | "--null" => plan.nul = true,
            "-r" | "--no-run-if-empty" => plan.no_run_if_empty = true,
            "-n" => {
                i += 1;
                plan.batch = args
                    .get(i)
                    .and_then(|n| n.parse::<usize>().ok())
                    .filter(|n| *n > 0)
                    .ok_or_else(usage)?;
            }
            "--" => {
                i += 1;
                break;
            }
            _ if a.starts_with("-n") && a.len() > 2 => {
                plan.batch = a[2..]
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(usage)?;
            }
            _ if a.starts_with('-') && a.len() > 1 => return Err(usage()),
            _ => break,
        }
        i += 1;
    }
    plan.command = args[i..].to_vec();
    if plan.command.is_empty() {
        plan.command.push(String::from("echo"));
    }
    Ok(plan)
}

/// Split `input` into arguments. `Err` names an unmatched quote.
pub fn split(input: &[u8], nul: bool) -> Result<Vec<String>, String> {
    if nul {
        return Ok(input
            .split(|b| *b == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect());
    }
    let text = String::from_utf8_lossy(input);
    let mut out = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\n' | '\r' => {
                if in_word {
                    out.push(core::mem::take(&mut word));
                    in_word = false;
                }
            }
            '\\' => {
                if let Some(next) = chars.next() {
                    word.push(next);
                }
                in_word = true;
            }
            '\'' | '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some(q) if q == c => break,
                        Some('\n') | None => {
                            let kind = if c == '\'' { "single" } else { "double" };
                            return Err(format!("xargs: unmatched {kind} quote"));
                        }
                        Some(other) => word.push(other),
                    }
                }
            }
            _ => {
                word.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        out.push(word);
    }
    Ok(out)
}

/// The command lines to run, in order: `plan.command` followed by each batch of
/// `inputs`. One bare invocation for empty input unless `-r`. A batch also ends
/// before its arguments (all but `argv[0]`, `\0`-terminated, plus the 7-byte
/// header) would outgrow `ostd::args::MAX_SPAWN_ARGV_BYTES`, the most an
/// external command can receive; a single argument too long for that still
/// gets its own invocation, whose spawn then reports the limit.
pub fn invocations(plan: &Plan, inputs: &[String]) -> Vec<Vec<String>> {
    if inputs.is_empty() {
        return if plan.no_run_if_empty {
            Vec::new()
        } else {
            alloc::vec![plan.command.clone()]
        };
    }
    let encoded = |arg: &String| arg.len() + 1;
    let base = ARGV_HEADER + plan.command.iter().skip(1).map(encoded).sum::<usize>();
    let mut out = Vec::new();
    let mut argv = plan.command.clone();
    let (mut taken, mut bytes) = (0, base);
    for input in inputs {
        if taken > 0 && (taken == plan.batch || bytes + encoded(input) > ARGV_BYTES) {
            out.push(core::mem::replace(&mut argv, plan.command.clone()));
            (taken, bytes) = (0, base);
        }
        argv.push(input.clone());
        taken += 1;
        bytes += encoded(input);
    }
    out.push(argv);
    out
}

/// `ostd::args::MAX_SPAWN_ARGV_BYTES` (`ostd` is not a host dependency here).
const ARGV_BYTES: usize = 512;
/// The structured-argv header `\0argv1\0`.
const ARGV_HEADER: usize = 7;

/// The status of the whole run from each invocation's status, GNU-style: 127/126
/// stop the run and are returned as is, 255 stops it with 124, any other failure
/// makes the result 123.
pub fn fold_status(statuses: &[i32]) -> i32 {
    let mut result = 0;
    for &status in statuses {
        match status {
            0 => {}
            126 | 127 => return status,
            255 => return 124,
            _ => result = 123,
        }
    }
    result
}

/// Whether a run must stop after `status` (see [`fold_status`]).
pub fn stops(status: i32) -> bool {
    matches!(status, 126 | 127 | 255)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn s(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| String::from(*w)).collect()
    }

    #[test]
    fn parse_reads_options_then_the_command() {
        let plan = parse(&s(&["-n", "2", "-r", "rm", "-f"])).unwrap();
        assert_eq!(plan.command, s(&["rm", "-f"]));
        assert_eq!(
            (plan.batch, plan.no_run_if_empty, plan.nul),
            (2, true, false)
        );
        assert_eq!(parse(&s(&["-n3"])).unwrap().batch, 3);
        assert_eq!(parse(&s(&[])).unwrap().command, s(&["echo"]));
        assert!(parse(&s(&["-0"])).unwrap().nul);
        // Options of the command are not xargs options.
        assert_eq!(
            parse(&s(&["grep", "-n", "x"])).unwrap().command,
            s(&["grep", "-n", "x"])
        );
        for bad in [&["-n"][..], &["-n", "0"], &["-n", "x"], &["-q"]] {
            assert!(parse(&s(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn split_honours_blanks_quotes_and_escapes() {
        assert_eq!(split(b"a  b\n\tc\r\n", false).unwrap(), s(&["a", "b", "c"]));
        assert_eq!(
            split(br#"'one two' "three four" five\ six ''"#, false).unwrap(),
            s(&["one two", "three four", "five six", ""])
        );
        assert_eq!(split(br"a\'b", false).unwrap(), s(&["a'b"]));
        assert!(split(b"'open", false).is_err());
        assert!(split(b"\"a\nb\"", false).is_err());
        assert_eq!(split(b"", false).unwrap(), Vec::<String>::new());
        assert_eq!(split(b"x y\0'z'\0\0", true).unwrap(), s(&["x y", "'z'"]));
    }

    #[test]
    fn invocations_batch_the_input() {
        let plan = parse(&s(&["-n", "2", "echo", "-"])).unwrap();
        assert_eq!(
            invocations(&plan, &s(&["a", "b", "c"])),
            vec![s(&["echo", "-", "a", "b"]), s(&["echo", "-", "c"])]
        );
        assert_eq!(invocations(&plan, &[]), vec![s(&["echo", "-"])]);
        let quiet = parse(&s(&["-r", "echo"])).unwrap();
        assert!(invocations(&quiet, &[]).is_empty());
        let all = parse(&s(&["echo"])).unwrap();
        let many: Vec<String> = (0..DEFAULT_BATCH + 1).map(|n| format!("{n}")).collect();
        let runs = invocations(&all, &many);
        assert_eq!(runs.iter().map(|r| r.len() - 1).sum::<usize>(), many.len());
        // Every batch fits what an external command can receive.
        for run in &runs {
            let bytes: usize = 7 + run[1..].iter().map(|a| a.len() + 1).sum::<usize>();
            assert!(bytes <= 512, "{bytes}");
        }
        // 100-byte arguments: five fill a batch exactly (7 + 5 * 101 = 512).
        let long: Vec<String> = (0..6).map(|_| "x".repeat(100)).collect();
        let runs = invocations(&all, &long);
        assert_eq!(runs.iter().map(Vec::len).collect::<Vec<_>>(), [6, 2]);
        // One argument above the limit still runs alone.
        let huge = vec!["y".repeat(600), String::from("z")];
        assert_eq!(invocations(&all, &huge).len(), 2);
    }

    #[test]
    fn statuses_fold_like_gnu() {
        assert_eq!(fold_status(&[0, 0]), 0);
        assert_eq!(fold_status(&[0, 1, 0]), 123);
        assert_eq!(fold_status(&[2, 127]), 127);
        assert_eq!(fold_status(&[255]), 124);
        assert!(stops(127) && stops(126) && stops(255) && !stops(1));
    }
}
