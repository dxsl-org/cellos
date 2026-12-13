use super::*;
use alloc::string::String;
use alloc::vec::Vec;

fn s(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| String::from(*w)).collect()
}

#[test]
fn durations_take_fractions_and_units() {
    assert_eq!(parse_duration_ns("2"), Some(2_000_000_000));
    assert_eq!(parse_duration_ns("0.5"), Some(500_000_000));
    assert_eq!(parse_duration_ns(".25s"), Some(250_000_000));
    assert_eq!(parse_duration_ns("2m"), Some(120_000_000_000));
    assert_eq!(parse_duration_ns("1h"), Some(3_600_000_000_000));
    assert_eq!(parse_duration_ns("1d"), Some(86_400_000_000_000));
    assert_eq!(parse_duration_ns("0"), Some(0));
    for bad in ["", "s", ".", "-1", "1x", "1.2.3", "1e3", "0.0000000001"] {
        assert_eq!(parse_duration_ns(bad), None, "{bad}");
    }
    assert_eq!(parse_duration_ns("99999999999999999999d"), None);
}

#[test]
fn elapsed_reads_like_bash_time() {
    assert_eq!(format_elapsed(0), "real\t0m0.000s");
    assert_eq!(format_elapsed(1_234_567_890), "real\t0m1.234s");
    assert_eq!(format_elapsed(61_500_000_000), "real\t1m1.500s");
}

#[test]
fn timeout_arguments() {
    let args = s(&["5", "sleep", "10"]);
    let (ns, cmd) = parse_timeout(&args).unwrap();
    assert_eq!((ns, cmd), (5_000_000_000, &args[1..]));
    let args = s(&["-s", "KILL", "-k", "1", "0.1", "yes"]);
    let (ns, cmd) = parse_timeout(&args).unwrap();
    assert_eq!((ns, cmd[0].as_str()), (100_000_000, "yes"));
    assert!(parse_timeout(&s(&["5"])).is_err());
    assert!(parse_timeout(&s(&["x", "ls"])).is_err());
    assert!(parse_timeout(&s(&["-z", "1", "ls"])).is_err());
    assert!(parse_timeout(&s(&["-s"])).is_err());
}

#[test]
fn watch_arguments() {
    assert_eq!(
        parse_watch(&s(&["ls", "-l"])).unwrap(),
        (2_000_000_000, true, String::from("ls -l"))
    );
    assert_eq!(
        parse_watch(&s(&["-n", "0.5", "-t", "df"])).unwrap(),
        (500_000_000, false, String::from("df"))
    );
    assert_eq!(parse_watch(&s(&["-n0", "df"])).unwrap().0, 100_000_000);
    assert!(parse_watch(&s(&["-n", "x", "df"])).is_err());
    assert!(parse_watch(&s(&["-n", "1"])).is_err());
    assert_eq!(watch_header(2_000_000_000, "ls"), "Every 2.0s: ls\n\n");
    assert_eq!(watch_header(500_000_000, "df"), "Every 0.5s: df\n\n");
}

#[test]
fn type_and_command_v_follow_dispatch_order() {
    let mut program = |name: &str| (name == "hello").then(|| String::from("/data/bin/hello"));
    assert_eq!(
        find_command("if", false, false, &mut program),
        Found::Keyword
    );
    assert_eq!(find_command("ls", true, true, &mut program), Found::Builtin);
    assert_eq!(
        find_command("f", false, true, &mut program),
        Found::Function
    );
    assert_eq!(
        find_command("hello", false, false, &mut program),
        Found::File(String::from("/data/bin/hello"))
    );
    assert_eq!(
        find_command("nope", false, false, &mut program),
        Found::Missing
    );

    let file = Found::File(String::from("/bin/x"));
    assert_eq!(
        type_line("ls", &Found::Builtin, None).as_deref(),
        Some("ls is a shell builtin")
    );
    assert_eq!(type_line("x", &file, None).as_deref(), Some("x is /bin/x"));
    assert_eq!(
        type_line("f", &Found::Function, Some('t')).as_deref(),
        Some("function")
    );
    assert_eq!(type_line("x", &file, Some('p')).as_deref(), Some("/bin/x"));
    assert_eq!(
        type_line("ls", &Found::Builtin, Some('p')).as_deref(),
        Some("")
    );
    assert_eq!(type_line("n", &Found::Missing, None), None);
    assert_eq!(command_v_line("ls", &Found::Builtin).as_deref(), Some("ls"));
    assert_eq!(command_v_line("x", &file).as_deref(), Some("/bin/x"));
    assert_eq!(command_v_line("n", &Found::Missing), None);
}
