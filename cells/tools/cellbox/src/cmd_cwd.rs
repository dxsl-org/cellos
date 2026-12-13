//! Current working directory built-ins: cd and pwd.

use alloc::{string::String, vec::Vec};
use ostd::prelude::*;

const MAX_SHELL_CWD_BYTES: usize = 4096;

/// The user's home: `cd` without an operand, `~` and `~/…` (D6 of the CLI dev-parity
/// plan). `/data` is the persistent, user-writable volume.
pub const HOME: &str = "/data";

/// `$HOME` when it is an absolute path, else [`HOME`].
pub fn home() -> String {
    crate::shell_state::get_var("HOME")
        .filter(|home| home.starts_with('/'))
        .unwrap_or_else(|| String::from(HOME))
}

/// `~` or `~/rest` with the home directory substituted; anything else unchanged
/// (`~user` is not supported and stays literal).
pub fn expand_tilde(word: &str) -> Option<String> {
    tilde_with(&home(), word)
}

fn tilde_with(home: &str, word: &str) -> Option<String> {
    let rest = word.strip_prefix('~')?;
    if !(rest.is_empty() || rest.starts_with('/')) {
        return None;
    }
    let mut out = String::from(home);
    out.push_str(rest);
    Some(out)
}

/// Retrieve the current task's working directory.
///
/// Returns a validated UTF-8 path no longer than [`MAX_SHELL_CWD_BYTES`].
/// Returns `ViError::OutOfMemory`, `ViError::IO`, or `ViError::InvalidInput`
/// without inventing a fallback directory.
pub fn get_shell_cwd() -> ViResult<String> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(MAX_SHELL_CWD_BYTES)
        .map_err(|_| ViError::OutOfMemory)?;
    buf.resize(MAX_SHELL_CWD_BYTES, 0);
    let len = ostd::syscall::sys_getcwd(&mut buf).map_err(|_| ViError::IO)?;
    buf.truncate(len);
    String::from_utf8(buf).map_err(|_| ViError::InvalidInput)
}

/// `pwd` — print the current working directory.
pub fn cmd_pwd(_args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let cwd = get_shell_cwd()?;
    crate::executor::shell_println(&cwd);
    Ok(())
}

/// The directory `cd` goes to: the home without an operand, `$OLDPWD` for `-`, `~`
/// expanded, otherwise the operand. `Err` is the diagnostic.
fn cd_target(operand: Option<&str>) -> Result<String, &'static str> {
    cd_target_with(operand, &home(), crate::shell_state::get_var("OLDPWD"))
}

fn cd_target_with(
    operand: Option<&str>,
    home: &str,
    oldpwd: Option<String>,
) -> Result<String, &'static str> {
    match operand {
        None => Ok(String::from(home)),
        Some("-") => oldpwd
            .filter(|old| !old.is_empty())
            .ok_or("cd: OLDPWD not set"),
        Some(word) => Ok(tilde_with(home, word).unwrap_or_else(|| String::from(word))),
    }
}

/// `cd [DIR | -]` — change the current working directory; `$OLDPWD` keeps the previous
/// one, and `cd -` goes there and prints it.
pub fn cmd_cd(mut args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let operand = args.next();
    if args.next().is_some() {
        crate::executor::shell_stderrln("cd: too many arguments");
        return Err(ViError::InvalidArgument);
    }
    let target = match cd_target(operand) {
        Ok(target) => target,
        Err(message) => {
            crate::executor::shell_stderrln(message);
            return Err(ViError::NotFound);
        }
    };
    let resolved = crate::cmd_fs::resolve_shell_path(&target);
    let is_vfs_subpath = (resolved.starts_with("/tmp/") && resolved != "/tmp/")
        || (resolved.starts_with("/data/") && resolved != "/data/")
        || (resolved.starts_with("/srv/") && resolved != "/srv/")
        || (resolved.starts_with("/mnt/") && resolved != "/mnt/" && resolved != "/mnt/sd");
    let refuse = || {
        crate::executor::shell_stderr("cd: cannot change directory to '");
        crate::executor::shell_stderr(&target);
        crate::executor::shell_stderrln("'");
        Err(ViError::NotFound)
    };
    if is_vfs_subpath && !matches!(crate::cmd_fs::stat_file_vfs(&resolved), Some((_, true))) {
        return refuse();
    }
    let previous = get_shell_cwd().ok();
    match ostd::syscall::sys_chdir(&resolved) {
        Ok(()) => {
            if let Some(previous) = previous {
                crate::shell_state::set_var("OLDPWD", &previous);
            }
            if operand == Some("-") {
                crate::executor::shell_println(&resolved);
            }
            Ok(())
        }
        Err(_) => refuse(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_expands_only_alone_or_before_a_slash() {
        assert_eq!(tilde_with(HOME, "~").as_deref(), Some("/data"));
        assert_eq!(tilde_with(HOME, "~/src/x").as_deref(), Some("/data/src/x"));
        assert_eq!(tilde_with(HOME, "~root"), None);
        assert_eq!(tilde_with(HOME, "a~"), None);
    }

    #[test]
    fn cd_targets_home_oldpwd_and_operands() {
        let old = || Some(String::from("/tmp/x"));
        assert_eq!(cd_target_with(None, HOME, None).as_deref(), Ok("/data"));
        assert_eq!(
            cd_target_with(Some("-"), HOME, None),
            Err("cd: OLDPWD not set")
        );
        assert_eq!(
            cd_target_with(Some("-"), HOME, old()).as_deref(),
            Ok("/tmp/x")
        );
        assert_eq!(
            cd_target_with(Some("~/p"), HOME, old()).as_deref(),
            Ok("/data/p")
        );
        assert_eq!(
            cd_target_with(Some("rel"), HOME, old()).as_deref(),
            Ok("rel")
        );
    }
}
