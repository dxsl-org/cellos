//! `man [-k KEYWORD] [NAME...]`: the built-in manual of the cellbox commands.
//!
//! Every page is compiled in ([`PAGES`]): one row per builtin, semantic alias and typed
//! stage, so the manual can never name a command the shell lacks (a host test checks the
//! table against `executor::BUILTINS`). `man NAME` shows the page through the pager
//! ([`crate::pager`]) at an interactive terminal and prints it anywhere else; `man -k
//! WORD` (`apropos`) lists the pages whose name or summary contains WORD, ignoring case.
//! Status: 0 every page found, 16 a page was missing (as man-db), 2 usage.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// One manual page: name, one-line summary, synopsis, description lines.
pub struct Page {
    pub name: &'static str,
    pub summary: &'static str,
    pub synopsis: &'static str,
    pub description: &'static [&'static str],
}

const fn p(
    name: &'static str,
    summary: &'static str,
    synopsis: &'static str,
    description: &'static [&'static str],
) -> Page {
    Page {
        name,
        summary,
        synopsis,
        description,
    }
}

pub const USAGE: &str = "usage: man NAME... | man -k KEYWORD";
const USAGE_STATUS: i32 = 2;
/// A requested page does not exist (man-db's status).
pub const NOT_FOUND: i32 = 16;

/// Pages, sorted by name.
pub const PAGES: &[Page] = &[
    p(".", "run a script in the current shell", ". PATH", &["Same as source."]),
    p("[", "evaluate a condition", "[ EXPRESSION ]", &["Same as test; the closing ] is optional."]),
    p("alias", "define or list command aliases", "alias [NAME=VALUE]", &[
        "Without an operand, lists the aliases. NAME=VALUE makes NAME expand to VALUE",
        "as the first word of a command; outer quotes are stripped.",
    ]),
    p("awk", "pattern scanning and field processing", "awk [-F SEP] PROGRAM [FILE]", &[
        "Runs a bounded awk program over one UTF-8 file or stdin. Status 0, 2 on error.",
    ]),
    p("basename", "strip directory and suffix from a path", "basename PATH [SUFFIX]", &[]),
    p("bg", "resume a stopped job in the background", "bg [%JOB]", &[
        "Resumes a stopped job (default: %+) without keyboard focus via ContinueOperation.",
        "If a foreground-born job reads terminal input while in the background, the kernel",
        "auto-stops it with Stopped (tty input) until resumed with fg. Status 1 if no job.",
    ]),
    p("blktest", "check that raw block access is denied", "blktest", &[
        "Attempts a raw sector read and reports `denied` (expected) or `ALLOWED (BUG)`.",
    ]),
    p("break", "leave the innermost loop", "break", &[]),
    p("c2c", "introspect and call declarative Cell-to-Cell interfaces", "c2c list | c2c info URI | c2c introspect URI [--varlink] | c2c call [FLAGS] URI METHOD [KEY=VAL... | --json JSON]", &[
        "URIs are locality-explicit: local:<service>, node:<peer>/<service>, ssh://<user>@<host>[:port]/<service>, guest:<vm>/<service>.",
        "c2c list, info and call emit typed rows directly into Cellos pipelines (| where ... | take N).",
        "Exit status: 0 Reply(Ok), 1 AppError, 2 usage/schema error, 75 Refused (never ran), 78 Uncertain (may have run).",
    ]),
    p("cat", "print files", "cat [FILE...]", &[
        "Prints each FILE (or stdin, or `-`) exactly, at most 1 MiB per file.",
    ]),
    p("cd", "change the working directory", "cd DIR", &[]),
    p("chmod", "set permission bits (advisory labels)", "chmod [-Rvf] MODE FILE...", &[
        "MODE is octal (755) or symbolic (u+x, go-w, a=rX). Bits are stored on CellosFS",
        "(/srv, /data) and /tmp, shown by ls -l and stat; elsewhere: not supported.",
        "Nothing checks them: authority comes from capabilities and VFS path policy.",
    ]),
    p("clear", "clear the terminal screen", "clear", &[]),
    p("cmp", "compare two files byte by byte", "cmp [-s] FILE1 [FILE2]", &[
        "Prints the first differing byte and line. Status 0 same, 1 different, 2 trouble.",
        "-s prints nothing.",
    ]),
    p("column", "columnate lists", "column [-t] [-s SEPS] [-o SEP] [-c WIDTH] [FILE...]", &[
        "-t aligns fields (split on blanks, or on any -s character) into a table;",
        "without it the lines fill columns within WIDTH (80).",
    ]),
    p("comm", "compare two sorted files line by line", "comm [-123] FILE1 FILE2", &[
        "Column 1: lines only in FILE1, 2: only in FILE2, 3: in both. -N hides column N.",
    ]),
    p("command", "run a command or describe it", "command [-v|-V] NAME [ARG...]", &[
        "-v prints the name of a builtin or function or the path of a program; -V describes it like type. Otherwise runs NAME skipping a shell function of the same name.",
    ]),
    p("completion", "show the last ssh completion record", "completion", &[]),
    p("continue", "start the next loop iteration", "continue", &[]),
    p("cp", "copy files and directories", "cp [-r|-a] [-f|-i|-n] [-v] [-p] SOURCE... TARGET", &[
        "-r/-R/-a copy directories; -n never replaces, -i asks (no answer without a terminal), -f replaces.",
        "-v names each copy. -p and -a keep modification times (modes are not kept).",
    ]),
    p("cut", "select bytes, characters or fields of each line", "cut -b LIST | -c LIST | -f LIST [-d DELIM] [-s] [FILE...]", &[]),
    p("date", "print the date and time (UTC)", "date", &[
        "Without a real-time clock, prints the uptime instead.",
    ]),
    p("df", "report volume space", "df [-h] [PATH...]", &[
        "Without an operand lists /tmp, /data, /srv, /mnt/sd and each /mnt/disk/*.",
        "-h prints human units.",
    ]),
    p("diff", "compare two files line by line", "diff [-u] FILE1 FILE2", &[
        "-u prints a unified diff. Status 0 same, 1 different, 2 trouble.",
    ]),
    p("dirname", "strip the last component of a path", "dirname PATH...", &[]),
    p("du", "estimate file space usage", "du [-a | -s] [-h] [PATH...]", &[
        "Apparent sizes rounded up to 1 KiB, at most 16 levels and 4096 entries.",
    ]),
    p("echo", "print arguments", "echo [-n] [-e] [ARG...]", &[
        "-n omits the newline; -e interprets \\n \\t \\\\ \\r.",
    ]),
    p("edit", "full-screen text editor", "edit [PATH]", &[
        "Ctrl-S save, Ctrl-O save as, Ctrl-Q quit, Ctrl-H help. Saves publish only",
        "when the file is unchanged since it was read. Needs an interactive terminal.",
    ]),
    p("env", "print the environment", "env", &[
        "Shows the effective PATH search order, then the exported variables.",
    ]),
    p("exec", "run a program and wait for it", "exec PATH [ARG...]", &[
        "Spawn-and-wait, not process replacement.",
    ]),
    p("exit", "leave the shell", "exit [STATUS]", &[]),
    p("export", "pass variables to programs", "export [-n] NAME[=VALUE]...  |  export [-p]", &[
        "Marks variables for the environment of every launched program (at most 64",
        "entries, 4 KiB); NAME=VALUE also writes the shared Config key. -n removes the",
        "mark, no operand lists them. NAME=VALUE CMD sets NAME for CMD only. PATH and OS",
        "are immutable system keys: set PATH as a shell variable (PATH=/data/bin:/home/u/bin).",
    ]),
    p("expr", "evaluate an expression", "expr EXPRESSION", &[
        "Operators | & < <= = != >= > + - * / % and STRING : REGEX (basic regex anchored at the start: the first \\(group\\) or the matched length); length, substr, index, match. Status 1 when the value is null or 0, 2 on an error.",
    ]),
    p("false", "do nothing, unsuccessfully", "false", &[]),
    p("fg", "bring a background or stopped job to the foreground", "fg [%JOB]", &[
        "Resumes and waits for %JOB (default: %+; accepts %N, %+, %%, %-). For a job",
        "suspended from the foreground via Ctrl-Z, restores keyboard focus, terminal modes,",
        "DECSET screen state, and RESIZE. Ctrl-C cancels (130); Ctrl-Z suspends (148).",
        "Status 1 when there is no such job.",
    ]),
    p("file", "determine file type", "file [-b] FILE...", &[
        "Looks at the first 1 KiB: ELF (class, byte order, type, machine), gzip, tar, zip, PNG, PDF, JPEG, wasm, scripts by their #! line, ASCII or UTF-8 text, else data.",
    ]),
    p("find", "walk directories and act on what matches", "find [PATH...] [EXPRESSION]", &[
        "Tests: -name/-iname/-path/-ipath GLOB, -type f|d|l, -size [+-]N[cwbkMG], -empty, -true, -false.",
        "Actions: -print (default), -print0, -prune, -quit, -delete, -exec CMD {} ; and -exec CMD {} +.",
        "Options: -maxdepth N, -mindepth N, -depth. Operators: ! -not, -a -and, -o -or, ( ).",
        "-exec runs builtins and /bin commands in the interactive shell, not in one-shot mode.",
        "Times: -mtime [+-]N (days), -mmin [+-]N (minutes), -newer FILE; unknown times never match.",
        "Walks at most 32 levels.",
    ]),
    p("fold", "wrap lines to a width", "fold [-s] [-w WIDTH] [FILE...]", &[
        "Width 80 by default; -s breaks after the last blank that fits.",
    ]),
    p("free", "show physical memory", "free", &[]),
    p("from", "typed stage: parse JSON input into records", "... | from json|jsonl [--typed]", &[]),
    p("git", "version control (local and network, git repository format)", "git COMMAND [ARGS]", &[
        "Commands: init [--bare] clone config remote fetch pull push add rm mv restore status diff log show commit branch [-r|-a] switch checkout merge rebase reset tag stash rev-parse cat-file ls-files hash-object.",
        "Transports: ssh://, user@host:path (via /bin/cellbox-ssh + KMS), http://, https:// (service-net TLS), git:// (read-only), file:// and local paths. Received packs are indexed as .git/objects/pack/*.{pack,idx}.",
        "Auth env/config: GIT_SSH_IDENTITY / ssh.identity (KMS key name, default 'default'), GIT_SSH_AUTH=password, GIT_HTTP_TOKEN / GIT_HTTP_USER+GIT_HTTP_PASSWORD / http.extraHeader.",
        "No editor starts: commit and tag -a need -m MESSAGE (or commit -F FILE; commit --no-edit uses MERGE_MSG/SQUASH_MSG). Identity: GIT_AUTHOR_NAME/EMAIL or git config [--global] user.name/user.email (global file /data/.gitconfig).",
        "merge supports --ff/--no-ff/--ff-only/--squash/--continue/--abort and 3-way conflicts (stages 1..3, checkout/restore --ours|--theirs). rebase supports [--onto BASE] UPSTREAM [BRANCH] and --continue/--skip/--abort (non-interactive). pull supports --ff-only, --no-ff and --rebase.",
        "Cellos keeps no execute bit: a file committed as 100755 stays 100755, new files are 100644. No interactive rebase, submodules or hooks.",
    ]),
    p("grep", "print lines that match a pattern", "grep [-E|-F] [-ivnwxcqloLhH] [-A N] [-B N] [-C N] [-m N] [-r [--include=GLOB] [--exclude=GLOB] [--exclude-dir=GLOB]] [-e PAT | -f FILE] PATTERN [FILE...]", &[
        "-A/-B/-C print N lines of context (groups split by --), -o only the matched",
        "parts, -w whole words only, -l/-L the names of files with/without a match,",
        "-m stop after N matches, -h/-H drop/force the file name. --include/--exclude",
        "filter the files of an -r walk by base name. Status 0 a line matched (-L: a",
        "file was listed), 1 none, 2 error.",
    ]),
    p("gunzip", "decompress .gz files", "gunzip [-c] [-k] [-f] [FILE...]", &["Same as gzip -d."]),
    p("gzip", "compress or decompress files", "gzip [-d] [-c] [-k] [-f] [-1..-9] [FILE...]", &[
        "Replaces FILE with FILE.gz (-d: the reverse; .tgz becomes .tar). -c writes to",
        "stdout, -k keeps the input, -f overwrites. Without FILE, filters stdin to",
        "stdout. Input and output are held in memory, at most 2 MiB each.",
    ]),
    p("head", "print the first lines of a file", "head [-n [-]N] [-c [-]N] [-q|-v] [FILE...]", &[
        "N defaults to 10 lines; -nN and -N also work, -n -N prints all but the last N.",
        "-c counts bytes (suffix k, M or b). Several files get ==> NAME <== headers. Without FILE, reads stdin.",
    ]),
    p("help", "list the built-in commands", "help", &["See also man -k."]),
    p("hexdump", "show bytes in hexadecimal", "hexdump [-C] [FILE...]", &[
        "-C adds the canonical ASCII column.",
    ]),
    p("history", "show or clear the command history", "history [-c] [N]", &[]),
    p("hostname", "print the machine name", "hostname", &[
        "Always cellos: there is no network naming service.",
    ]),
    p("hv", "start the hypervisor cell", "hv [start]", &[]),
    p("id", "print user and group ids", "id [-u|-g|-G] [-n]", &[
        "Cellos has no user database: the session is uid and gid 1000, named after $USER (dev).",
    ]),
    p("ifconfig", "show the network address", "ifconfig", &["Same as ip."]),
    p("ip", "show the network address", "ip", &[]),
    p("jobs", "list background and stopped jobs", "jobs [-l|-p]", &[
        "Lists active jobs with + (current) and - (previous) markers and state",
        "(Running, Stopped, Stopped (tty input)). -l adds root TIDs; -p prints TIDs only.",
    ]),
    p("join", "join lines of two files on a common field", "join [-t CHAR] [-1 FIELD] [-2 FIELD] [-a 1|2] [-v 1|2] FILE1 FILE2", &[
        "Both files must be sorted on the join field. -a also prints unpaired lines",
        "of that file, -v only those.",
    ]),
    p("kill", "signal or stop background jobs", "kill [-s SIG | -SIG] %JOB...", &[
        "Supports -STOP/-19, -TSTP/-20, -CONT/-18, -TERM/-15, -KILL/-9, -INT/-2 on the",
        "shell's own jobs (%N, %+, %%, %-, or active job root TIDs). Other Cells require",
        "lifecycle authority and are refused without IPC.",
    ]),
    p("less", "page through text", "less [FILE...]", &[
        "Shows FILE (or piped input) full screen: q quit, Space/b page, j/k line,",
        "g/G start/end, /PATTERN search, n/N next/previous match, h help. When the",
        "output is not the terminal (a pipe, a redirect) the text is copied through.",
    ]),
    p("ln", "make symbolic links", "ln -s [-f] TARGET [LINK]  |  ln -s TARGET... DIR", &[
        "Stores a link on CellosFS mounts (/srv, /data). Links are never followed;",
        "hard links do not exist.",
    ]),
    p("local", "make a function variable local", "local NAME[=VALUE]...", &[
        "The variable gets its previous value back when the function returns.",
    ]),
    p("ls", "list directory contents", "ls [-aAlFSrthd1] [PATH...]", &[
        "-l type, size, modification time (UTC) and name; -t newest first; -S largest first; -r reverse.",
        "-h human sizes with -l, -d the directory itself, -1 one per line (always). --records emits typed rows.",
    ]),
    p("machine", "pin this machine's identity", "machine pin [--confirm]", &[]),
    p("man", "show manual pages", "man NAME...  |  man -k KEYWORD", &[
        "-k lists the pages whose name or summary contains KEYWORD (any case).",
        "Status 16 when a page is missing.",
    ]),
    p("md5sum", "compute or check MD5 checksums", "md5sum [-c] [FILE...]", &[
        "Like sha256sum. MD5 is for compatibility only, not for security.",
    ]),
    p("mkdir", "make directories", "mkdir [-p] [-v] DIR...", &[]),
    p("mktemp", "create a unique temporary file or directory", "mktemp [-d] [-q] [-u] [-p DIR | -t] [TEMPLATE]", &[
        "TEMPLATE ends in at least three X, replaced by random letters and digits. Default /tmp/tmp.XXXXXXXXXX; -p DIR or $TMPDIR sets the directory. -d makes a directory, -u only prints the name.",
    ]),
    p("more", "page through text", "more [FILE...]", &["Same as less."]),
    p("mv", "move or rename files", "mv [-f|-i|-n] [-v] SOURCE... TARGET", &[
        "-n never replaces, -i asks (no answer without a terminal), -f replaces; -v names each move.",
    ]),
    p("netstat", "list network sockets", "netstat [-tulanp]", &[
        "Shows this Cell's sockets and every TCP listener: Proto, Recv-Q, Send-Q, local and foreign address, state, Cell (id/name of the owner; - when none).",
        "-t TCP, -u UDP (both by default); -l listeners only; -a, -n, -p accepted (addresses are always numeric).",
        "Other Cells' connections are listed only on a dev image (service-net built with dev-netstat-all).",
        "Same as ss.",
    ]),
    p("nl", "number lines", "nl [-b a|t|n] [-w N] [-s SEP] [-v N] [-i N] [FILE...]", &[
        "Default -b t: number non-empty lines, width 6, a tab after the number.",
    ]),
    p("nproc", "print the number of processors", "nproc [--all]", &[]),
    p("od", "dump bytes in octal, hex, decimal or characters", "od [-A o|x|d|n] [-t TYPE] [-b|-c|-x|-d|-o] [-v] [FILE...]", &[
        "TYPE is o, x, d or u with a size 1, 2, 4 or 8 (x1, u2...), or c.",
        "Default -t o2 with octal addresses; repeated lines print as * unless -v.",
    ]),
    p("paste", "merge lines of files", "paste [-s] [-d LIST] FILE...", &[
        "Joins the Nth lines of each FILE with tabs (or the -d characters in turn;",
        "\\0 is none). -s joins all lines of each FILE instead. - is stdin.",
    ]),
    p("patch", "apply a unified diff", "patch [-pN] [-R] [--dry-run] [-i PATCHFILE] [FILE]", &[
        "Reads a unified diff (diff -u, git diff) from -i or stdin and applies each hunk, searching nearby lines when the file moved. /dev/null as a name creates or deletes a file. Fails with status 1 when a hunk does not apply; the file is then left unchanged.",
    ]),
    p("pkg", "install user programs into /data/bin", "pkg install FILE [NAME] | pkg remove NAME | pkg list | pkg info NAME|FILE", &[
        "Installed programs run with an empty capability ceiling.",
    ]),
    p("printf", "format and print data", "printf FORMAT [ARG...]", &[]),
    p("ps", "list tasks", "ps [-p TID] [-s] [--records]", &[]),
    p("pwd", "print the working directory", "pwd", &[]),
    p("read", "read a line into a variable", "read [-s] [VAR]", &["-s does not echo."]),
    p("readlink", "print the target of symbolic links", "readlink PATH...", &[]),
    p("realpath", "print the resolved absolute path", "realpath [-e|-m] [-s] [-q] PATH...", &[
        "Folds . and .. and follows symbolic links (at most 40). -e: every component must exist; -m: none need to; default: all but the last. -s: do not follow links.",
    ]),
    p("return", "end a function, script or sourced file", "return [N]", &[
        "N defaults to the last status.",
    ]),
    p("rev", "reverse the characters of each line", "rev [FILE...]", &[]),
    p("rg", "search files recursively (ripgrep)", "rg [OPTIONS] PATTERN [PATH...]", &[
        "See rg --help for every option. Rows are typed search records; --text prints",
        "PATH:LINE:TEXT when not at the terminal.",
    ]),
    p("rm", "remove files", "rm [-r] [-f] [-i] PATH...", &["Recursive removal only below /data/."]),
    p("rmdir", "remove empty directories", "rmdir [-p] [-v] DIR...", &[]),
    p("sed", "stream editor", "sed [-n] [-E] [-s] [-i[SUFFIX]] (-e SCRIPT | -f FILE)... | SCRIPT [FILE...]", &[
        "Commands, separated by ; or newlines: s/RE/REPL/[g][p][N][I] (\\1-\\9, &),",
        "p d = y/abc/xyz/ a/i/c TEXT q/Q [CODE] h H g G x n and { ... } blocks.",
        "Addresses: N, $, /RE/[I], ADDR1,ADDR2, ADDR,+N, and ! to negate.",
        "-i edits each FILE in place (FILE+SUFFIX keeps the original). Regexes are",
        "ERE-lite: groups are ( ), not \\( \\).",
    ]),
    p("select", "typed stage: keep some fields", "... | select FIELD...", &[]),
    p("seq", "print a sequence of numbers", "seq [FIRST [INCR]] LAST", &[]),
    p("set", "shell options and positional parameters", "set [-e|+e] [-x|+x] [-- ARG...]", &[
        "-e ends a script at the first failing command outside a condition; -x prints",
        "each command (+ argv) on stderr. `set --` replaces $1 ...; `set` alone lists",
        "the variables.",
    ]),
    p("sh", "run a shell script", "sh [-e] [-x] FILE [ARG...]  |  sh -c COMMAND [NAME [ARG...]]", &[
        "The script gets its own variables, functions, $0 and $@; the working directory",
        "is shared. exit N ends only the script. ./FILE runs a script whose first line is",
        "#!/bin/sh or #!/bin/cellbox (or that has no #! line) the same way.",
    ]),
    p("sha256sum", "compute or check SHA-256 checksums", "sha256sum [-c] [FILE...]", &[
        "Prints HASH  FILE per file (- or none: stdin). -c reads such lines and checks",
        "each file: status 1 when one does not match.",
    ]),
    p("shift", "drop positional parameters", "shift [N]", &[]),
    p("shutdown", "power off (use /bin/shutdown)", "shutdown", &[]),
    p("sleep", "wait for some seconds", "sleep SECONDS", &[]),
    p("snapshot", "save a whole-machine snapshot", "snapshot", &[]),
    p("sort", "sort lines", "sort [-bfhnrsuVz] [-c] [-k KEY]... [-t SEP] [-o FILE] [FILE...]", &[
        "-n numeric, -h human sizes (2K < 1G), -V versions, -f fold case, -b skip blanks, -r reverse.",
        "-k F1[.C1][OPTS][,F2[.C2][OPTS]] sorts by fields (from 1) split at -t SEP or blank runs.",
        "-u keeps the first of equal keys, -s keeps input order of ties, -c checks only, -z NUL records,",
        "-o FILE writes the result (FILE may be an input).",
    ]),
    p("sort-by", "typed stage: order records", "... | sort-by [--reverse] FIELD", &[]),
    p("source", "run a script in the current shell", "source PATH", &[
        "Variables, functions and cd stay; return N ends the file. Also `. PATH`.",
    ]),
    p("split", "split a file into pieces", "split [-l LINES | -b SIZE] [-d] [-a LEN] [FILE [PREFIX]]", &[
        "Writes PREFIXaa, PREFIXab... (default prefix x, 1000 lines each; -d numeric",
        "suffixes, -a suffix length, SIZE may end in K or M).",
    ]),
    p("ss", "list network sockets", "ss [-tulanp]", &[
        "Same as netstat.",
    ]),
    p("ssh", "outbound SSH client", "ssh --user USER --auth password|publickey [--identity KEY_ID] [-p PORT] HOST [--command COMMAND]", &[]),
    p("stat", "show file status", "stat PATH...", &["Size, type and modification time (UTC; - when unknown)."]),
    p("strings", "print printable character runs", "strings [-n MIN] [FILE...]", &[
        "Runs of at least MIN (4) printable ASCII characters, one per line.",
    ]),
    p("tac", "print lines in reverse order", "tac [FILE...]", &[]),
    p("tail", "print the last lines of a file", "tail [-n [+]N] [-c [+]N] [-f] [-s SECS] [-q|-v] [FILE...]", &[
        "N defaults to 10 lines; -n +N starts at line N. -c counts bytes. Without FILE, reads stdin.",
        "-f keeps printing what is appended (polling every SECS, 1) until Ctrl-C; terminal only.",
    ]),
    p("take", "typed stage: keep the first N records", "... | take N", &[]),
    p("tar", "create, extract or list archives", "tar -c|-x|-t [-v] [-z] -f ARCHIVE [-C DIR] [PATH...]", &[
        "POSIX ustar with files, directories and symbolic links; -f - is stdin/stdout.",
        "-z gzips a created archive; a gzip archive is read with or without -z. At most",
        "2 MiB, 4096 members, 16 levels. Extraction refuses absolute and .. names.",
    ]),
    p("tee", "copy stdin to a file and stdout", "tee [-a] PATH", &[]),
    p("test", "evaluate a condition", "test -f|-d|-e PATH  |  test -z|-n STRING  |  test A = B | A != B", &[
        "Status 0 true, 1 false.",
    ]),
    p("time", "time a command", "time COMMAND [ARG...]", &[
        "Prints the wall time (real) on stderr after the command ends; its status is kept.",
    ]),
    p("timeout", "run a command with a time limit", "timeout [-s SIG] [-k D] DURATION COMMAND [ARG...]", &[
        "DURATION is a number with an optional s, m, h or d suffix. When it passes, the command is stopped as Ctrl-C would stop it and the status is 124. 0 disables the limit.",
    ]),
    p("to", "typed stage: encode records", "... | to json|jsonl [--typed]  |  to text [--field NAME]", &[]),
    p("top", "live task and cell monitor", "top [-a] [-b] [-n COUNT] [-d SECS] [-o FIELD] [--tasks | --cell ID:GEN]", &[
        "-b prints text frames instead of the full-screen view; q quits.",
    ]),
    p("touch", "create files or set their time", "touch [-c] [-d DATE|-t STAMP|-r FILE] PATH...", &[
        "Sets the modification time (now, -d YYYY-MM-DD[ HH:MM[:SS]] or @SECONDS, -t [[CC]YY]MMDDhhmm[.ss], -r another file's).",
        "-c never creates. Times are UTC; /tmp and CellosFS keep them, FAT to 2 s.",
    ]),
    p("tr", "translate or delete characters", "tr [-d] [-s] SET1 [SET2]", &[]),
    p("tree", "list a directory tree", "tree [-a] [-d] [-L LEVEL] [DIR...]", &[
        "-a: show dotfiles; -d: directories only; -L: depth limit (at most 16).",
    ]),
    p("true", "do nothing, successfully", "true", &[]),
    p("type", "describe how a name would run", "type [-t|-p] NAME...", &[
        "Shell keyword, builtin, function or program file, in the order the shell looks. -t prints only the kind, -p only a file's path.",
    ]),
    p("unalias", "remove an alias", "unalias NAME", &[]),
    p("uname", "print system information", "uname [-a]", &[]),
    p("uniq", "drop repeated adjacent lines", "uniq [-c] [-d] [-u] [FILE]", &[]),
    p("unset", "remove shell variables", "unset NAME...", &[]),
    p("uptime", "show how long the system has run", "uptime", &[]),
    p("vappend", "append text to a file", "vappend PATH TEXT...", &[]),
    p("vcat", "print a file through the VFS", "vcat PATH", &[]),
    p("verify", "CellProof formal verification & proof-receipt tools", "verify init|lock-spec|scan|pack-job|check|submit|inspect-reply|receipt ...", &[
        "Locks specification digests, runs anti-cheat/subset preflight, packs and submits",
        "CPW1 C2C verification requests (verify check/submit delegate TCP to /bin/cellbox-ssh),",
        "emits typed pipeline rows (--records) or JSON (--json), and inspects .note.cellproof",
        "ELF sections, CPW1 replies, or *.proof.json receipts (V1..V4, <100% PartialVerified + residuals).",
    ]),
    p("vwrite", "write text to a file", "vwrite PATH TEXT...", &[]),
    p("watch", "run a command repeatedly, full screen", "watch [-n SECONDS] [-t] COMMAND", &[
        "Redraws the command's output every 2 seconds (-n) until Ctrl-C. -t hides the title line. Needs the interactive terminal.",
    ]),
    p("wc", "count lines, words and bytes", "wc [-l] [-w] [-c] [FILE]", &[]),
    p("where", "typed stage: keep matching records", "... | where FIELD OP VALUE", &[
        "OP is ==, !=, <, <=, > or >=.",
    ]),
    p("which", "show where a command comes from", "which NAME...", &[]),
    p("whoami", "print the session user", "whoami", &[
        "$USER, or dev when unset.",
    ]),
    p("xargs", "build and run commands from stdin", "xargs [-0] [-r] [-n MAX] [COMMAND [ARG...]]", &[
        "Status 123 a run failed, 124 a run was 255, 126/127 stop.",
    ]),
    p("yes", "repeat a line", "yes [STRING...]", &[
        "At a terminal repeats until Ctrl-C. Into a pipe or file it stops after",
        "64 KiB, since a builtin stage finishes before the next one starts.",
    ]),
    p("zcat", "print decompressed .gz files", "zcat [FILE...]", &["Same as gzip -dc."]),
];

/// The page called `name`.
pub fn find(name: &str) -> Option<&'static Page> {
    PAGES.iter().find(|page| page.name == name)
}

/// The text of `page`.
pub fn render(page: &Page) -> String {
    let mut text = format!(
        "NAME\n    {} - {}\n\nSYNOPSIS\n    {}\n",
        page.name, page.summary, page.synopsis
    );
    if !page.description.is_empty() {
        text.push_str("\nDESCRIPTION\n");
        for line in page.description {
            text.push_str("    ");
            text.push_str(line);
            text.push('\n');
        }
    }
    text
}

/// `man -k`: pages whose name or summary contains `keyword`, ignoring ASCII case.
pub fn apropos(keyword: &str) -> Vec<&'static Page> {
    let keyword = keyword.to_ascii_lowercase();
    PAGES
        .iter()
        .filter(|page| {
            page.name.to_ascii_lowercase().contains(&keyword)
                || page.summary.to_ascii_lowercase().contains(&keyword)
        })
        .collect()
}

/// What one `man` invocation asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Request<'a> {
    Help,
    Apropos(&'a str),
    Pages(Vec<&'a str>),
}

/// Parse `man` arguments.
///
/// # Errors
/// The usage text.
pub fn parse(args: &[String]) -> Result<Request<'_>, &'static str> {
    match args {
        [only] if only == "-h" || only == "--help" => Ok(Request::Help),
        [flag, keyword] if flag == "-k" => Ok(Request::Apropos(keyword)),
        [] => Err(USAGE),
        names
            if names
                .iter()
                .all(|n| !n.starts_with('-') || n == "-" || n == "--") =>
        {
            Ok(Request::Pages(
                names
                    .iter()
                    .map(String::as_str)
                    .filter(|n| *n != "--")
                    .collect(),
            ))
        }
        _ => Err(USAGE),
    }
}

/// `man` and `apropos`.
pub fn cmd_man(args: &[String]) -> i32 {
    let request = match parse(args) {
        Ok(request) => request,
        Err(usage) => {
            crate::executor::shell_stderrln(usage);
            return USAGE_STATUS;
        }
    };
    match request {
        Request::Help => {
            crate::executor::shell_println(USAGE);
            0
        }
        Request::Apropos(keyword) => {
            let hits = apropos(keyword);
            if hits.is_empty() {
                crate::executor::shell_stderrln(&format!("{keyword}: nothing appropriate."));
                return NOT_FOUND;
            }
            for page in hits {
                crate::executor::shell_println(&format!("{:<10} - {}", page.name, page.summary));
            }
            0
        }
        Request::Pages(names) => {
            let mut text = String::new();
            let mut status = 0;
            for name in &names {
                match find(name) {
                    Some(page) => {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(&render(page));
                    }
                    None => {
                        crate::executor::shell_stderrln(&format!("No manual entry for {name}"));
                        status = NOT_FOUND;
                    }
                }
            }
            if text.is_empty() {
                return status;
            }
            let title = format!("man {}", names.join(" "));
            match crate::pager::page_or_print(text.into_bytes(), &title) {
                0 => status,
                other => other,
            }
        }
    }
}

#[cfg(test)]
mod tests;
