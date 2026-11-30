//! Which paths a script may touch: the cell's own check, before any VFS call.
//!
//! Monty resolves relative paths against the cwd it was given (the shell's), so
//! every path arrives absolute. It must lie at or below that cwd, the directory
//! the shell granted; the VFS refuses anything else anyway (the cell is sealed
//! to handle requests), this check gives the script a clear `PermissionError`.
//! The shell starts at `/`, where a write could reach `/data`, `/srv` or
//! `/etc/cellos`: there writes need `--write`.

use monty_types::normalize_virtual_path;

/// Directory levels below the cwd one path may name. Each level holds a VFS
/// handle during a walk, and a cell may hold 32 (`MAX_HANDLES_PER_CELL`).
pub const MAX_DEPTH: usize = 16;

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not at or below the working directory.
    Outside,
    /// A write while the working directory is `/` and `--write` was not given.
    ReadOnlyRoot,
    /// More than [`MAX_DEPTH`] levels below the working directory.
    TooDeep,
}

pub struct Policy {
    cwd: String,
    writable: bool,
}

impl Policy {
    /// `cwd` is the shell's working directory (absolute).
    pub fn new(cwd: &str, write_flag: bool) -> Self {
        let cwd = normalize_virtual_path(cwd).into_owned();
        let writable = write_flag || cwd != "/";
        Self { cwd, writable }
    }

    pub fn cwd(&self) -> &str {
        &self.cwd
    }

    /// The components of `path` below the cwd, for reading. Empty means the
    /// cwd itself.
    pub fn read(&self, path: &str) -> Result<Vec<String>, Refusal> {
        let path = normalize_virtual_path(path);
        let rest = if self.cwd == "/" {
            Some(path.as_ref())
        } else {
            path.strip_prefix(self.cwd.as_str())
                .filter(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        let components: Vec<String> = rest
            .ok_or(Refusal::Outside)?
            .split('/')
            .filter(|c| !c.is_empty())
            .map(str::to_owned)
            .collect();
        if components.len() > MAX_DEPTH {
            return Err(Refusal::TooDeep);
        }
        Ok(components)
    }

    /// As [`read`](Self::read), for an operation that changes the filesystem.
    /// The cwd itself is never a write target.
    pub fn write(&self, path: &str) -> Result<Vec<String>, Refusal> {
        let components = self.read(path)?;
        if !self.writable {
            return Err(Refusal::ReadOnlyRoot);
        }
        if components.is_empty() {
            return Err(Refusal::Outside);
        }
        Ok(components)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_below_the_cwd_and_nothing_else() {
        let policy = Policy::new("/home/u", false);
        assert_eq!(policy.read("/home/u").unwrap(), Vec::<String>::new());
        assert_eq!(
            policy.read("/home/u/a/./b/../c.txt").unwrap(),
            ["a", "c.txt"]
        );
        assert_eq!(policy.write("/home/u/out.txt").unwrap(), ["out.txt"]);
        for escape in [
            "/home",
            "/home/user/x",
            "/home/u/../v/x",
            "/etc/passwd",
            "/home/u/../../etc",
        ] {
            assert_eq!(policy.read(escape), Err(Refusal::Outside), "{escape}");
        }
        assert_eq!(policy.write("/home/u"), Err(Refusal::Outside));
    }

    #[test]
    fn the_root_is_read_only_without_the_flag() {
        let policy = Policy::new("/", false);
        assert_eq!(policy.read("/data/x").unwrap(), ["data", "x"]);
        assert_eq!(policy.write("/data/x"), Err(Refusal::ReadOnlyRoot));
        assert_eq!(
            Policy::new("/", true).write("/tmp/x").unwrap(),
            ["tmp", "x"]
        );
        // Only `/` is read-only by default; `..` cannot climb above it.
        assert_eq!(Policy::new("/tmp/", false).write("/tmp/x").unwrap(), ["x"]);
        assert_eq!(policy.read("/../../x").unwrap(), ["x"]);
    }

    #[test]
    fn depth_is_capped() {
        let policy = Policy::new("/", false);
        let deep = "/d".repeat(MAX_DEPTH);
        assert_eq!(policy.read(&deep).unwrap().len(), MAX_DEPTH);
        assert_eq!(policy.read(&format!("{deep}/x")), Err(Refusal::TooDeep));
    }
}
