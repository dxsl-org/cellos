"""One hostile session against /bin/python, independent of the target.

A console (python_hostile_rv64.Serial, python_hostile_desktop.Desktop) offers:
  shell(line)                       run a shell line and wait for the prompt
  python(line, interrupt) -> (status, lines)
                                    one python run; `lines` is None where the
                                    target cannot show program output
  repl(lines, end, pause) -> status the interactive prompt, ended by `eof`
                                    (Ctrl-D) or `interrupt` (Ctrl-C)
  concurrent(count, setup, line)    `line` in `count` shells at once (only
                                    where `parallel_shells`)
  free_kib() -> int | None          free physical memory, where `free` shows
  listing(path) -> list | None      the shell's `ls PATH`, where output shows
  log() -> str                      kernel lines only, anchored at line start
and the attributes `target` ("rv64" | "desktop"), `parallel_shells` and
`types_slowly`.
Verdicts come from exit statuses and kernel lines, never from text a script
could print (the marker_spoof case prints the runner's and kernel's markers).
"""
import re

import python_hostile_corpus as corpus

FAULT = re.compile(r"^(\[[ A-Z]+\] )?(KERNEL PANIC|panicked at|\[fault\] Cell)", re.M)
ADMITTED = re.compile(r"^\[ WARN\] \[domain\] admitted cell 'python'", re.M)
REFUSED = re.compile(r"^\[[ A-Z]+\] \[loader\] /bin/python: 4 of 4 instances hold an image", re.M)
LONG_LINE = 64 * 1024 + 16


def run_corpus(console, report) -> None:
    cases = []
    for case in corpus.load():
        if case.targets is None or console.target in case.targets:
            cases.append(case)
        else:
            report(case.name, None, f"not on {console.target} (targets: {'|'.join(sorted(case.targets))})")
    for cwd in sorted({case.cwd for case in cases} - {"/"}):
        console.shell(f"mkdir {cwd}")
    current = None
    for case in cases:
        if case.cwd != current:
            console.shell(f"cd {case.cwd}")
            current = case.cwd
        console.shell(case.copy_line())
        status, lines = console.python(case.command(), case.interrupt)
        report(case.name, case.accepts(status, lines), f"exit {status}")


def run_repl(console, report) -> None:
    console.shell(f"cd {corpus.DEFAULT_CWD}")
    status = console.repl(["def f():"], "eof", 3)
    report("repl-ctrl-d-mid-block", status == 0, f"exit {status}")
    status = console.repl(["while True:", "    pass", ""], "interrupt", 4)
    report("repl-ctrl-c-busy-loop", status == 130, f"exit {status}")


def run_repl_long_line(console, report) -> None:
    """Last: it floods the input path more than any other case."""
    if console.types_slowly:
        report("repl-64k-line", None, "64 KiB of key events; the shared line reader is covered on RV64")
        return
    status = console.repl([f"x = '{'a' * LONG_LINE}'", "print('long', 'line', len(x) > 0)"], "eof", 5)
    report("repl-64k-line", status == 0, f"exit {status}")


def run_concurrency(console, report) -> None:
    """Five instances at once, each in its own shell: four run, the loader
    refuses the fifth. The instances are interactive prompts, which wait for
    input without a deadline or CPU, so window start-up time does not matter.
    Last: the four prompts keep their slots until the machine stops. A session
    shell runs no external command in the background, so this needs a target
    with several shells."""
    if not console.parallel_shells:
        for name in ("fifth-instance-refused", "four-instances-admitted"):
            report(name, None, "one shell only; session shells refuse `&`")
        return
    refused = len(REFUSED.findall(console.log()))
    admitted = len(ADMITTED.findall(console.log()))
    console.concurrent(5, f"cd {corpus.DEFAULT_CWD}", "python")
    log = console.log()
    report("fifth-instance-refused", len(REFUSED.findall(log)) == refused + 1,
           f"refusals +{len(REFUSED.findall(log)) - refused}")
    report("four-instances-admitted", len(ADMITTED.findall(log)) == admitted + 4,
           f"admissions +{len(ADMITTED.findall(log)) - admitted}")


# A leaked python domain holds its ~24 MB image; RamFS files the session
# leaves in /tmp/hostile cost far less than this.
MEMORY_SLACK_KIB = 2048
# Directories a case may change only below its own working directory; the
# runner itself adds /srv/hostile (fill_srv's cwd).
WATCHED = ("/", "/tmp", "/srv")
RUNNER_DIRS = {"/srv": {"hostile"}}


def snapshot(console) -> dict | None:
    listings = {path: console.listing(path) for path in WATCHED}
    return None if any(entries is None for entries in listings.values()) else listings


def unexpected_writes(before: dict, after: dict) -> list:
    changes = []
    for path in WATCHED:
        added = set(after[path]) - set(before[path]) - RUNNER_DIRS.get(path, set())
        removed = set(before[path]) - set(after[path])
        changes += [f"{path} +{name}" for name in sorted(added)]
        changes += [f"{path} -{name}" for name in sorted(removed)]
    return changes


def run(console) -> list:
    """Results are (name, ok, detail); ok None is a check the target cannot make."""
    results = []

    def report(name, ok, detail=""):
        results.append((name, ok, detail))
        verdict = "SKIP" if ok is None else "PASS" if ok else "FAIL"
        print(f"[python-hostile] {name}: {verdict} {detail}", flush=True)

    console.shell(f"mkdir {corpus.DEFAULT_CWD}")
    console.shell(f"cd {corpus.DEFAULT_CWD}")
    console.shell(f"cp {corpus.IMAGE_DIR}/sleeper.py sleeper.py")
    warm, _ = console.python("python --timeout 1 sleeper.py", None)
    report("warm-up-run", warm is not None, f"exit {warm}")
    free_before = console.free_kib()
    tree_before = snapshot(console)
    run_corpus(console, report)
    run_repl(console, report)
    free_after = console.free_kib()
    if free_before is None or free_after is None:
        report("memory-returned", None, "the target shows no `free` output")
    else:
        report("memory-returned", free_after >= free_before - MEMORY_SLACK_KIB,
               f"free {free_before} -> {free_after} KiB")
    run_repl_long_line(console, report)
    tree_after = snapshot(console)
    if tree_before is None or tree_after is None:
        report("no-unexpected-writes", None, "the target shows no `ls` output")
    else:
        changes = unexpected_writes(tree_before, tree_after)
        report("no-unexpected-writes", not changes, ", ".join(changes))
    report("every-run-exited", console.all_exited(), "")
    run_concurrency(console, report)
    report("no-fault", not FAULT.search(console.log()), "")
    return results
