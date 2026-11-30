//! `open()`, `pathlib` and `os` file calls, answered from the cwd grant.
//!
//! Monty keeps no OS handle open: `open()` performs the open-time effect and
//! returns a `MontyFileHandle` naming the path, and each later read or write
//! arrives as its own call. Every path goes through `policy` first.

use monty_types::{
    dir_stat, file_stat, normalize_virtual_path, ExcType, ExtFunctionResult, FileMode,
    MontyException, MontyObject, OsFunctionCall,
};

use crate::cwd_fs::{CwdFs, FsError, Write};
use crate::fs_errors::{error, fs_error, handle, refusal};
use crate::limits;
use crate::policy::Policy;

pub struct Files {
    pub policy: Policy,
    pub fs: CwdFs,
}

type Reply = Result<MontyObject, MontyException>;

impl Files {
    /// Answer a filesystem call, or hand back a call that is not one.
    pub fn answer(&mut self, call: OsFunctionCall) -> Result<ExtFunctionResult, OsFunctionCall> {
        use OsFunctionCall as C;
        let reply = match call {
            C::Exists(p) => self.probe(&p, |found| found.is_some()),
            C::IsFile(p) => self.probe(&p, |found| matches!(found, Some((_, false)))),
            C::IsDir(p) => self.probe(&p, |found| matches!(found, Some((_, true)))),
            C::IsSymlink(_) => Ok(MontyObject::bool(false)),
            C::ReadText(p) => self.read(&p).and_then(|bytes| {
                String::from_utf8(bytes)
                    .map(MontyObject::string)
                    .map_err(|_| error(ExcType::UnicodeDecodeError, &p, "invalid UTF-8"))
            }),
            C::ReadBytes(p) => self.read(&p).map(MontyObject::bytes),
            C::Stat(p) => self.stat(&p),
            C::Iterdir(p) => self.iterdir(&p),
            C::Resolve(p) | C::Absolute(p) => Ok(MontyObject::path(normalize_virtual_path(&p))),
            C::WriteText(a) => self.write(&a.path, a.data.as_bytes(), Write::Replace),
            C::WriteBytes(a) => self.write(&a.path, &a.data, Write::Replace),
            C::AppendText(a) => self.write(&a.path, a.data.as_bytes(), Write::Append),
            C::AppendBytes(a) => self.write(&a.path, &a.data, Write::Append),
            C::WriteBytesAt(a) => match a.validate() {
                Ok(()) => self.write(&a.path, &a.data, Write::At(a.offset)),
                Err(why) => Err(MontyException::new(
                    ExcType::ValueError,
                    Some(why.to_owned()),
                )),
            },
            C::Open(a) => self.open(&a.path, a.mode),
            C::CreateExclusive(a) => self.create_exclusive(&a.path, a.mode),
            C::Mkdir(a) => self.mutate(&a.path, |fs, c| fs.mkdir(c, a.parents, a.exist_ok)),
            C::Unlink(p) => self.mutate(&p, CwdFs::unlink),
            C::Rmdir(p) => self.mutate(&p, CwdFs::rmdir),
            C::Rename(a) => self.rename(&a.src, &a.dst),
            other => return Err(other),
        };
        Ok(match reply {
            Ok(value) => ExtFunctionResult::Return(value),
            Err(exc) => ExtFunctionResult::Error(exc),
        })
    }

    fn probe(&mut self, path: &str, test: impl Fn(Option<(u64, bool)>) -> bool) -> Reply {
        // A path outside the cwd is simply not there for the script.
        let Ok(components) = self.policy.read(path) else {
            return Ok(MontyObject::bool(false));
        };
        let found = self.fs.stat(&components).map_err(|e| fs_error(e, path))?;
        Ok(MontyObject::bool(test(found)))
    }

    fn read(&mut self, path: &str) -> Result<Vec<u8>, MontyException> {
        let components = self
            .policy
            .read(path)
            .map_err(|r| refusal(r, &self.policy, path))?;
        self.fs
            .read(&components, limits::memory_left())
            .map_err(|e| fs_error(e, path))
    }

    fn stat(&mut self, path: &str) -> Reply {
        let components = self
            .policy
            .read(path)
            .map_err(|r| refusal(r, &self.policy, path))?;
        match self.fs.stat(&components).map_err(|e| fs_error(e, path))? {
            Some((_, true)) => Ok(dir_stat(0o755, 0.0)),
            Some((size, false)) => Ok(file_stat(0o644, size.min(i64::MAX as u64) as i64, 0.0)),
            None => Err(fs_error(FsError::NotFound, path)),
        }
    }

    fn iterdir(&mut self, path: &str) -> Reply {
        let components = self
            .policy
            .read(path)
            .map_err(|r| refusal(r, &self.policy, path))?;
        let entries = self.fs.list(&components).map_err(|e| fs_error(e, path))?;
        let dir = normalize_virtual_path(path);
        let dir = dir.trim_end_matches('/');
        Ok(MontyObject::list(entries.into_iter().map(|(name, _)| {
            MontyObject::path(format!("{dir}/{name}"))
        })))
    }

    fn write(&mut self, path: &str, data: &[u8], how: Write) -> Reply {
        self.mutate(path, |fs, c| fs.write(c, data, how))?;
        Ok(MontyObject::int(data.len().min(i64::MAX as usize) as i64))
    }

    /// `open()`'s effect: read modes need an existing file, write modes
    /// truncate or create it, append modes create it if missing.
    fn open(&mut self, path: &str, mode: FileMode) -> Reply {
        match mode {
            FileMode::Read(_) | FileMode::ReadUpdate(_) => {
                let components = self
                    .policy
                    .read(path)
                    .map_err(|r| refusal(r, &self.policy, path))?;
                match self.fs.stat(&components).map_err(|e| fs_error(e, path))? {
                    Some((_, false)) => {}
                    Some((_, true)) => return Err(fs_error(FsError::IsDir, path)),
                    None => return Err(fs_error(FsError::NotFound, path)),
                }
            }
            FileMode::Write(_) | FileMode::WriteUpdate(_) => {
                self.write(path, &[], Write::Replace)?;
            }
            FileMode::Append(_) | FileMode::AppendUpdate(_) => {
                self.write(path, &[], Write::Append)?;
            }
        }
        Ok(handle(path, mode))
    }

    fn create_exclusive(&mut self, path: &str, mode: FileMode) -> Reply {
        self.mutate(path, |fs, c| match fs.stat(c)? {
            Some(_) => Err(FsError::Exists),
            None => fs.write(c, &[], Write::Replace),
        })?;
        Ok(handle(path, mode))
    }

    fn rename(&mut self, src: &str, dst: &str) -> Reply {
        let to = self
            .policy
            .write(dst)
            .map_err(|r| refusal(r, &self.policy, dst))?;
        self.mutate(src, |fs, from| fs.rename(from, &to))?;
        Ok(MontyObject::none())
    }

    fn mutate(
        &mut self,
        path: &str,
        op: impl FnOnce(&mut CwdFs, &[String]) -> Result<(), FsError>,
    ) -> Reply {
        let components = self
            .policy
            .write(path)
            .map_err(|r| refusal(r, &self.policy, path))?;
        op(&mut self.fs, &components).map_err(|e| fs_error(e, path))?;
        Ok(MontyObject::none())
    }
}
