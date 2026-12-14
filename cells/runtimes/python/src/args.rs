//! `python [--write] [--timeout SECS] [--name NAME] (FILE.py | -c CODE | -) [ARG...]`
//! and the bare REPL.
//!
//! As in CPython, everything after the program (`FILE.py`, `-c CODE` or `-`)
//! is its own argument list, `sys.argv[1:]`. Arguments come from
//! `ostd::args()`, which keeps quoted arguments whole; the PAL's
//! `std::env::args` splits on whitespace.

use std::time::Duration;

use crate::limits::DEFAULT_TIMEOUT;

pub const USAGE: &str = "usage: python [--write] [--timeout SECS] [--name NAME] [FILE.py | -c CODE | -] [ARG...]
  FILE.py         run a script (relative to the working directory)
  -c CODE         run CODE
  -               run the program read from stdin (how `#!` scripts run)
  (none)          interactive prompt; Ctrl-D exits
  ARG...          the program's arguments: sys.argv[1:]
  --write         allow writes when the working directory is /
  --timeout SECS  stop a run after SECS seconds (default 60, 0 = no limit)
  --name NAME     the program's name (sys.argv[0], tracebacks) for `-`
Files are reachable only at or below the working directory.
";

#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    Script(String),
    Command(String),
    /// The program text is stdin.
    Stdin,
    Repl,
    Help,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Invocation {
    pub mode: Mode,
    pub write: bool,
    /// Per script, `-c` run or REPL line; `None` means no limit.
    pub timeout: Option<Duration>,
    /// `--name`: what a stdin program is called (default `<stdin>`).
    pub name: Option<String>,
    /// The program's arguments, `sys.argv[1:]`.
    pub args: Vec<String>,
}

/// Parse the arguments after the program name. `Err` is the usage message to
/// print before exiting 2.
pub fn parse(argv: &[String]) -> Result<Invocation, String> {
    let mut write = false;
    let mut timeout = Some(DEFAULT_TIMEOUT);
    let mut name = None;
    let mut mode = None;
    let mut rest = argv.iter();
    while let Some(arg) = rest.next() {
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
            "--name" => {
                name = Some(rest.next().ok_or("python: --name needs NAME")?.clone());
            }
            "-c" => {
                let code = rest.next().ok_or("python: -c needs CODE")?;
                mode = Some(Mode::Command(code.clone()));
            }
            "-" => mode = Some(Mode::Stdin),
            flag if flag.starts_with('-') => {
                return Err(format!("python: unknown option {flag:?}"));
            }
            script => mode = Some(Mode::Script(script.to_owned())),
        }
        if mode.is_some() {
            break;
        }
    }
    let mode = mode.unwrap_or(Mode::Repl);
    let args: Vec<String> = rest.cloned().collect();
    if !args.is_empty() && matches!(mode, Mode::Repl | Mode::Help) {
        return Err(format!("python: unexpected argument {:?}", args[0]));
    }
    if name.is_some() && mode != Mode::Stdin {
        return Err("python: --name applies to `-` only".to_owned());
    }
    Ok(Invocation {
        mode,
        write,
        timeout,
        name,
        args,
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
    fn arguments_after_the_program_are_its_own() {
        let script = parse_str(&["x.py", "a", "--write", "-c"]).unwrap();
        assert_eq!(script.mode, Mode::Script("x.py".into()));
        assert_eq!(script.args, ["a", "--write", "-c"]);
        assert!(!script.write);
        let command = parse_str(&["-c", "1", "x.py"]).unwrap();
        assert_eq!(command.args, ["x.py"]);
        let stdin = parse_str(&["--name", "./t.py", "-", "1", "two"]).unwrap();
        assert_eq!(
            (stdin.mode, stdin.name.as_deref(), stdin.args),
            (Mode::Stdin, Some("./t.py"), vec!["1".to_owned(), "two".to_owned()])
        );
    }

    #[test]
    fn refusals() {
        for args in [
            &["-c"][..],
            &["--timeout"],
            &["--timeout", "-1"],
            &["--timeout", "1.5"],
            &["-v"],
            &["--name"],
            &["--name", "n", "x.py"],
            &["--help", "x"],
        ] {
            assert!(parse_str(args).is_err(), "{args:?} must be refused");
        }
    }
}
