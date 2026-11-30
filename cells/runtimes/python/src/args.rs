//! `python [--write] [--timeout SECS] (FILE.py | -c CODE)` and the bare REPL.
//!
//! Arguments come from `ostd::args()`, which keeps quoted arguments whole; the
//! PAL's `std::env::args` splits on whitespace.

use std::time::Duration;

use crate::limits::DEFAULT_TIMEOUT;

pub const USAGE: &str = "usage: python [--write] [--timeout SECS] [FILE.py | -c CODE]
  FILE.py         run a script (relative to the working directory)
  -c CODE         run CODE
  (none)          interactive prompt; Ctrl-D exits
  --write         allow writes when the working directory is /
  --timeout SECS  stop a run after SECS seconds (default 60, 0 = no limit)
Files are reachable only at or below the working directory.
";

#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    Script(String),
    Command(String),
    Repl,
    Help,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Invocation {
    pub mode: Mode,
    pub write: bool,
    /// Per script, `-c` run or REPL line; `None` means no limit.
    pub timeout: Option<Duration>,
}

/// Parse the arguments after the program name. `Err` is the usage message to
/// print before exiting 2.
pub fn parse(argv: &[String]) -> Result<Invocation, String> {
    let mut write = false;
    let mut timeout = Some(DEFAULT_TIMEOUT);
    let mut mode = None;
    let mut rest = argv.iter();
    while let Some(arg) = rest.next() {
        if mode.is_some() {
            return Err(format!(
                "python: script arguments are not supported (got {arg:?})"
            ));
        }
        match arg.as_str() {
            "-h" | "--help" => mode = Some(Mode::Help),
            "--write" => write = true,
            "--timeout" => {
                let value = rest.next().ok_or("python: --timeout needs SECS")?;
                let secs: u64 = value
                    .parse()
                    .map_err(|_| format!("python: --timeout {value:?} is not a whole number"))?;
                timeout = (secs != 0).then(|| Duration::from_secs(secs));
            }
            "-c" => {
                let code = rest.next().ok_or("python: -c needs CODE")?;
                mode = Some(Mode::Command(code.clone()));
            }
            flag if flag.starts_with('-') && flag != "-" => {
                return Err(format!("python: unknown option {flag:?}"));
            }
            script => mode = Some(Mode::Script(script.to_owned())),
        }
    }
    Ok(Invocation {
        mode: mode.unwrap_or(Mode::Repl),
        write,
        timeout,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(args: &[&str]) -> Result<Invocation, String> {
        parse(&args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn modes_and_flags() {
        let repl = parse_str(&[]).unwrap();
        assert_eq!(
            (repl.mode, repl.write, repl.timeout),
            (Mode::Repl, false, Some(DEFAULT_TIMEOUT))
        );
        let script = parse_str(&["--write", "--timeout", "0", "a b.py"]).unwrap();
        assert_eq!(
            (script.mode, script.write, script.timeout),
            (Mode::Script("a b.py".into()), true, None)
        );
        let command = parse_str(&["--timeout", "5", "-c", "print('x y')"]).unwrap();
        assert_eq!(command.mode, Mode::Command("print('x y')".into()));
        assert_eq!(command.timeout, Some(Duration::from_secs(5)));
        assert_eq!(parse_str(&["--help"]).unwrap().mode, Mode::Help);
    }

    #[test]
    fn refusals() {
        for args in [
            &["x.py", "arg"][..],
            &["-c", "1", "x.py"],
            &["-c"],
            &["--timeout"],
            &["--timeout", "-1"],
            &["--timeout", "1.5"],
            &["-v"],
        ] {
            assert!(parse_str(args).is_err(), "{args:?} must be refused");
        }
    }
}
