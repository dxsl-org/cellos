//! The SFTP v3 server against an in-memory file system, as OpenSSH `sftp`/`scp` drive it.

use super::*;
use alloc::collections::BTreeMap;

/// Files and directories by normalised path.
#[derive(Default)]
struct MemFs {
    files: BTreeMap<String, Vec<u8>>,
    dirs: Vec<String>,
    /// Symbolic links: path → stored target.
    links: BTreeMap<String, String>,
    /// Paths the "VFS policy" refuses.
    denied: Vec<&'static str>,
    released: Vec<String>,
    /// Modification times (seconds) the server set.
    times: BTreeMap<String, u32>,
    /// Permission bits the server set.
    perms: BTreeMap<String, u16>,
}

impl MemFs {
    fn new() -> Self {
        let mut fs = Self {
            dirs: vec![
                "/".into(),
                "/data".into(),
                "/srv".into(),
                "/srv/sshd".into(),
            ],
            ..Self::default()
        };
        fs.files.insert(
            "/srv/sshd/authorized_keys".into(),
            b"ssh-ed25519 AAAA".to_vec(),
        );
        fs.files
            .insert("/data/hello.txt".into(), b"hello world".to_vec());
        fs
    }
    fn check(&self, path: &str) -> Result<(), FsError> {
        if self.denied.iter().any(|d| path.starts_with(d)) {
            Err(FsError::Denied)
        } else {
            Ok(())
        }
    }
    fn parent_exists(&self, path: &str) -> bool {
        let parent = match path.rfind('/') {
            Some(0) => "/",
            Some(i) => &path[..i],
            None => return false,
        };
        self.dirs.iter().any(|d| d == parent)
    }
}

impl Fs for MemFs {
    fn stat(&mut self, path: &str) -> Result<Stat, FsError> {
        if self.dirs.iter().any(|d| d == path) {
            return Ok(Stat {
                perm: self.perms.get(path).copied(),
                ..Stat::dir()
            });
        }
        if let Some(target) = self.links.get(path) {
            return Ok(Stat {
                size: target.len() as u64,
                dir: false,
                link: true,
                mtime: 0,
                perm: None,
            });
        }
        let mtime = self.times.get(path).copied().unwrap_or(0);
        let perm = self.perms.get(path).copied();
        self.files
            .get(path)
            .map(|f| Stat {
                perm,
                ..Stat::file(f.len() as u64).at(mtime)
            })
            .ok_or(FsError::NotFound)
    }
    fn read(&mut self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let file = self.files.get(path).ok_or(FsError::NotFound)?;
        let start = (offset as usize).min(file.len());
        let n = buf.len().min(file.len() - start);
        buf[..n].copy_from_slice(&file[start..start + n]);
        Ok(n)
    }
    fn create(&mut self, path: &str) -> Result<(), FsError> {
        self.check(path)?;
        if !self.parent_exists(path) {
            return Err(FsError::NotFound);
        }
        self.files.insert(path.into(), Vec::new());
        Ok(())
    }
    fn append(&mut self, path: &str, bytes: &[u8]) -> Result<(), FsError> {
        self.check(path)?;
        self.files
            .get_mut(path)
            .ok_or(FsError::NotFound)?
            .extend_from_slice(bytes);
        Ok(())
    }
    fn truncate(&mut self, path: &str, len: u64) -> Result<(), FsError> {
        self.check(path)?;
        self.files
            .get_mut(path)
            .ok_or(FsError::NotFound)?
            .resize(len as usize, 0);
        Ok(())
    }
    fn set_mtime(&mut self, path: &str, mtime: u32) -> Result<(), FsError> {
        self.check(path)?;
        if !path.starts_with("/data/") {
            return Err(FsError::Unsupported);
        }
        if !self.files.contains_key(path) {
            return Err(FsError::NotFound);
        }
        self.times.insert(path.into(), mtime);
        Ok(())
    }
    fn set_perm(&mut self, path: &str, perm: u16) -> Result<(), FsError> {
        self.check(path)?;
        if !path.starts_with("/data") {
            return Err(FsError::Unsupported);
        }
        if self.links.contains_key(path) {
            return Err(FsError::Failure);
        }
        if !self.files.contains_key(path) && !self.dirs.iter().any(|d| d == path) {
            return Err(FsError::NotFound);
        }
        self.perms.insert(path.into(), perm);
        Ok(())
    }
    fn write_at(&mut self, path: &str, offset: u64, bytes: &[u8]) -> Result<(), FsError> {
        self.check(path)?;
        let file = self.files.get_mut(path).ok_or(FsError::NotFound)?;
        let (start, end) = (offset as usize, offset as usize + bytes.len());
        assert!(start <= file.len(), "write_at past the end");
        if file.len() < end {
            file.resize(end, 0);
        }
        file[start..end].copy_from_slice(bytes);
        Ok(())
    }
    fn list(&mut self, path: &str) -> Result<Vec<(String, Stat)>, FsError> {
        if !self.dirs.iter().any(|d| d == path) {
            return Err(FsError::NotFound);
        }
        let prefix = if path == "/" {
            String::from("/")
        } else {
            format!("{path}/")
        };
        let children: Vec<String> = self
            .dirs
            .iter()
            .chain(self.files.keys())
            .chain(self.links.keys())
            .filter_map(|p| p.strip_prefix(&prefix))
            .filter(|rest| !rest.is_empty() && !rest.contains('/'))
            .map(String::from)
            .collect();
        children
            .into_iter()
            .map(|name| {
                let stat = self.stat(&format!("{prefix}{name}"))?;
                Ok((name, stat))
            })
            .collect()
    }
    fn mkdir(&mut self, path: &str) -> Result<(), FsError> {
        self.check(path)?;
        if self.stat(path).is_ok() {
            return Err(FsError::Failure);
        }
        self.dirs.push(path.into());
        Ok(())
    }
    fn remove(&mut self, path: &str) -> Result<(), FsError> {
        self.check(path)?;
        if self.links.remove(path).is_some() {
            return Ok(());
        }
        self.files.remove(path).map(drop).ok_or(FsError::NotFound)
    }
    fn symlink(&mut self, path: &str, target: &str) -> Result<(), FsError> {
        self.check(path)?;
        if !path.starts_with("/data/") {
            return Err(FsError::Unsupported);
        }
        if self.stat(path).is_ok() {
            return Err(FsError::Failure);
        }
        self.links.insert(path.into(), target.into());
        Ok(())
    }
    fn read_link(&mut self, path: &str) -> Result<String, FsError> {
        self.links.get(path).cloned().ok_or(FsError::NotFound)
    }
    fn rmdir(&mut self, path: &str) -> Result<(), FsError> {
        self.check(path)?;
        if !self.list(path)?.is_empty() {
            return Err(FsError::Failure);
        }
        self.dirs.retain(|d| d != path);
        Ok(())
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<(), FsError> {
        self.check(to)?;
        if self.stat(to).is_ok() {
            return Err(FsError::Failure);
        }
        if self.dirs.iter().any(|d| d == from) {
            // Like the VFS: `/srv` moves files only; elsewhere a directory
            // moves with its subtree.
            if from.starts_with("/srv/") {
                return Err(FsError::Unsupported);
            }
            let below = format!("{from}/");
            let moved = |p: &String| -> Option<String> {
                if p == from {
                    Some(to.into())
                } else {
                    p.strip_prefix(&below).map(|rest| format!("{to}/{rest}"))
                }
            };
            for d in &mut self.dirs {
                if let Some(new) = moved(d) {
                    *d = new;
                }
            }
            let files = core::mem::take(&mut self.files);
            self.files = files
                .into_iter()
                .map(|(p, bytes)| (moved(&p).unwrap_or(p), bytes))
                .collect();
            return Ok(());
        }
        let bytes = self.files.remove(from).ok_or(FsError::NotFound)?;
        self.files.insert(to.into(), bytes);
        Ok(())
    }
    fn release(&mut self, path: &str) {
        self.released.push(path.into());
    }
}

/// One framed request.
fn frame(kind: u8, id: u32, body: impl FnOnce(&mut Out)) -> Vec<u8> {
    let mut w = Out(Vec::new());
    w.u8(kind);
    w.u32(id);
    body(&mut w);
    let mut out = (w.0.len() as u32).to_be_bytes().to_vec();
    out.extend(w.0);
    out
}

fn init() -> Vec<u8> {
    let mut out = 5u32.to_be_bytes().to_vec();
    out.push(FXP_INIT);
    out.extend(3u32.to_be_bytes());
    out
}

/// A started server.
fn started(fs: &mut MemFs) -> Server {
    let mut s = Server::new();
    s.feed(&init());
    let reply = s.step(fs, usize::MAX).unwrap();
    assert_eq!(reply, [0, 0, 0, 5, FXP_VERSION, 0, 0, 0, 3]);
    s
}

#[derive(Debug, PartialEq)]
enum R {
    Status(u32),
    Handle(Vec<u8>),
    Data(Vec<u8>),
    Names(Vec<(String, u64, bool)>),
    Attrs(u64, bool),
}

fn attrs(c: &mut Cursor) -> (u64, bool) {
    let flags = c.u32().unwrap();
    assert_eq!(flags & !ATTR_ACMODTIME, ATTR_SIZE | ATTR_PERMISSIONS);
    let size = c.u64().unwrap();
    let mode = c.u32().unwrap();
    if flags & ATTR_ACMODTIME != 0 {
        c.u64().unwrap();
    }
    (size, mode & 0o170_000 == 0o040_000)
}

/// Send one request, decode its one reply (checking the id).
fn call(s: &mut Server, fs: &mut MemFs, request: Vec<u8>) -> R {
    let id = u32::from_be_bytes(request[5..9].try_into().unwrap());
    s.feed(&request);
    let reply = s.step(fs, usize::MAX).unwrap();
    let mut c = Cursor { rest: &reply };
    let len = c.u32().unwrap() as usize;
    assert_eq!(len + 4, reply.len(), "exactly one reply");
    let kind = c.u8().unwrap();
    assert_eq!(c.u32(), Some(id));
    match kind {
        FXP_STATUS => R::Status(c.u32().unwrap()),
        FXP_HANDLE => R::Handle(c.string().unwrap().to_vec()),
        FXP_DATA => R::Data(c.string().unwrap().to_vec()),
        FXP_NAME => {
            let n = c.u32().unwrap();
            let mut names = Vec::new();
            for _ in 0..n {
                let name = String::from_utf8(c.string().unwrap().to_vec()).unwrap();
                c.string().unwrap();
                let flags = c.u32().unwrap();
                let (size, dir) = if flags == 0 {
                    (0, false)
                } else {
                    let size = c.u64().unwrap();
                    let mode = c.u32().unwrap();
                    if flags & ATTR_ACMODTIME != 0 {
                        c.u64().unwrap();
                    }
                    (size, mode & 0o170_000 == 0o040_000)
                };
                names.push((name, size, dir));
            }
            R::Names(names)
        }
        FXP_ATTRS => {
            let (size, dir) = attrs(&mut c);
            R::Attrs(size, dir)
        }
        other => panic!("unexpected reply {other}"),
    }
}

fn path_req(kind: u8, id: u32, path: &str) -> Vec<u8> {
    frame(kind, id, |w| w.string(path.as_bytes()))
}

fn open_req(id: u32, path: &str, flags: u32) -> Vec<u8> {
    frame(FXP_OPEN, id, |w| {
        w.string(path.as_bytes());
        w.u32(flags);
        w.u32(ATTR_PERMISSIONS);
        w.u32(0o644);
    })
}

fn handle_req(kind: u8, id: u32, handle: &[u8], body: impl FnOnce(&mut Out)) -> Vec<u8> {
    frame(kind, id, |w| {
        w.string(handle);
        body(w);
    })
}

/// SYMLINK as OpenSSH sends it: the target first, then the link path.
fn symlink_req(id: u32, target: &str, link: &str) -> Vec<u8> {
    frame(FXP_SYMLINK, id, |w| {
        w.string(target.as_bytes());
        w.string(link.as_bytes());
    })
}

#[test]
fn links_are_stored_read_back_and_never_followed() {
    let mut fs = MemFs::new();
    let mut s = started(&mut fs);
    assert_eq!(
        call(&mut s, &mut fs, symlink_req(1, "hello.txt", "/data/l")),
        R::Status(FX_OK)
    );
    assert_eq!(fs.links["/data/l"], "hello.txt");
    // READLINK answers the stored text.
    assert_eq!(
        call(&mut s, &mut fs, path_req(FXP_READLINK, 2, "/data/l")),
        R::Names(vec![("hello.txt".into(), 0, false)])
    );
    // LSTAT and STAT both describe the link: size of the target text, link mode.
    for (id, kind) in [(3, FXP_LSTAT), (4, FXP_STAT)] {
        s.feed(&path_req(kind, id, "/data/l"));
        let reply = s.step(&mut fs, usize::MAX).unwrap();
        assert_eq!(reply[4], FXP_ATTRS);
        let mut c = Cursor { rest: &reply[9..] };
        assert_eq!(c.u32(), Some(ATTR_SIZE | ATTR_PERMISSIONS));
        assert_eq!(c.u64(), Some(9));
        assert_eq!(c.u32(), Some(0o120_777));
    }
    // Opening a link is refused: it is never followed.
    assert_eq!(
        call(&mut s, &mut fs, open_req(5, "/data/l", PF_READ)),
        R::Status(FX_FAILURE)
    );
    assert_eq!(
        call(&mut s, &mut fs, open_req(6, "/data/l", PF_WRITE | PF_TRUNC)),
        R::Status(FX_FAILURE)
    );
    assert_eq!(fs.files["/data/hello.txt"], b"hello world");
    // An existing name; sshd's store as a target, absolute or relative.
    assert_eq!(
        call(&mut s, &mut fs, symlink_req(7, "x", "/data/l")),
        R::Status(FX_FAILURE)
    );
    assert_eq!(
        call(
            &mut s,
            &mut fs,
            symlink_req(8, "/srv/sshd/authorized_keys", "/data/k")
        ),
        R::Status(FX_PERMISSION_DENIED)
    );
    assert_eq!(
        call(&mut s, &mut fs, symlink_req(9, "../srv/sshd", "/data/k")),
        R::Status(FX_PERMISSION_DENIED)
    );
    assert!(!fs.links.contains_key("/data/k"));
    // A path that is not a link.
    assert_eq!(
        call(
            &mut s,
            &mut fs,
            path_req(FXP_READLINK, 10, "/data/hello.txt")
        ),
        R::Status(FX_NO_SUCH_FILE)
    );
    // A link lists with its own mode; REMOVE takes the link, not the target.
    let R::Handle(dir) = call(&mut s, &mut fs, path_req(FXP_OPENDIR, 11, "/data")) else {
        panic!("no dir handle");
    };
    s.feed(&handle_req(FXP_READDIR, 12, &dir, |_| {}));
    let listing = s.step(&mut fs, usize::MAX).unwrap();
    assert!(listing.windows(10).any(|w| w == b"lrwxrwxrwx"));
    assert_eq!(
        call(&mut s, &mut fs, path_req(FXP_REMOVE, 13, "/data/l")),
        R::Status(FX_OK)
    );
    assert!(fs.links.is_empty());
    assert_eq!(fs.files["/data/hello.txt"], b"hello world");
    // A store without links says so.
    assert_eq!(
        call(&mut s, &mut fs, symlink_req(14, "a", "/srv/l")),
        R::Status(FX_OP_UNSUPPORTED)
    );
}

#[test]
fn paths_normalise_against_home_and_never_climb_above_root() {
    assert_eq!(normalize("."), "/");
    assert_eq!(normalize(""), "/");
    assert_eq!(normalize("data//x/./y/.."), "/data/x");
    assert_eq!(normalize("/../../etc"), "/etc");
    assert_eq!(normalize("/data/"), "/data");
    assert!(protected("/srv/sshd"));
    assert!(protected("/SRV/SshD/authorized_keys"));
    assert!(!protected("/srv/sshdx"));
    assert!(!protected("/srv"));
}

#[test]
fn scp_upload_then_download_round_trips_the_bytes() {
    let mut fs = MemFs::new();
    let mut s = started(&mut fs);
    assert_eq!(
        call(&mut s, &mut fs, path_req(FXP_REALPATH, 1, ".")),
        R::Names(vec![("/".into(), 0, false)])
    );
    // Upload: OPEN write|creat|trunc, sequential WRITEs, CLOSE.
    let R::Handle(h) = call(
        &mut s,
        &mut fs,
        open_req(2, "data/up.bin", PF_WRITE | PF_CREAT | PF_TRUNC),
    ) else {
        panic!("no handle");
    };
    let payload: Vec<u8> = (0..70_000u32).map(|i| i as u8).collect();
    let mut offset = 0u64;
    for (i, chunk) in payload.chunks(32 * 1024).enumerate() {
        let req = handle_req(FXP_WRITE, 10 + i as u32, &h, |w| {
            w.u64(offset);
            w.string(chunk);
        });
        assert_eq!(call(&mut s, &mut fs, req), R::Status(FX_OK));
        offset += chunk.len() as u64;
    }
    assert_eq!(
        call(&mut s, &mut fs, handle_req(FXP_FSTAT, 20, &h, |_| {})),
        R::Attrs(70_000, false)
    );
    assert_eq!(
        call(&mut s, &mut fs, handle_req(FXP_CLOSE, 21, &h, |_| {})),
        R::Status(FX_OK)
    );
    assert_eq!(fs.files["/data/up.bin"], payload);
    // Download: OPEN read, READ until EOF; a large READ is answered short.
    let R::Handle(h) = call(&mut s, &mut fs, open_req(30, "/data/up.bin", PF_READ)) else {
        panic!("no handle");
    };
    let mut back = Vec::new();
    for id in 31.. {
        let req = handle_req(FXP_READ, id, &h, |w| {
            w.u64(back.len() as u64);
            w.u32(1 << 20);
        });
        match call(&mut s, &mut fs, req) {
            R::Data(d) => {
                assert!(d.len() <= READ_MAX as usize);
                back.extend(d);
            }
            R::Status(code) => {
                assert_eq!(code, FX_EOF);
                break;
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(back, payload);
    call(&mut s, &mut fs, handle_req(FXP_CLOSE, 99, &h, |_| {}));
    // Closing the upload handle and the download handle each release the path.
    assert_eq!(fs.released, ["/data/up.bin", "/data/up.bin"]);
}

#[test]
fn directory_listing_mkdir_rename_remove_rmdir() {
    let mut fs = MemFs::new();
    let mut s = started(&mut fs);
    assert_eq!(
        call(
            &mut s,
            &mut fs,
            frame(FXP_MKDIR, 1, |w| {
                w.string(b"/data/d");
                w.u32(0);
            })
        ),
        R::Status(FX_OK)
    );
    let R::Handle(h) = call(&mut s, &mut fs, path_req(FXP_OPENDIR, 2, "/data")) else {
        panic!("no handle");
    };
    let R::Names(mut names) = call(&mut s, &mut fs, handle_req(FXP_READDIR, 3, &h, |_| {})) else {
        panic!("no names");
    };
    names.sort();
    assert_eq!(
        names,
        [("d".into(), 0, true), ("hello.txt".into(), 11, false)]
    );
    assert_eq!(
        call(&mut s, &mut fs, handle_req(FXP_READDIR, 4, &h, |_| {})),
        R::Status(FX_EOF)
    );
    let rename = frame(FXP_RENAME, 5, |w| {
        w.string(b"/data/hello.txt");
        w.string(b"/data/d/hi.txt");
    });
    assert_eq!(call(&mut s, &mut fs, rename), R::Status(FX_OK));
    let rename_dir = frame(FXP_RENAME, 50, |w| {
        w.string(b"/data/d");
        w.string(b"/data/e");
    });
    assert_eq!(call(&mut s, &mut fs, rename_dir), R::Status(FX_OK));
    assert_eq!(
        call(&mut s, &mut fs, path_req(FXP_STAT, 51, "/data/e/hi.txt")),
        R::Attrs(11, false)
    );
    let rename_back = frame(FXP_RENAME, 52, |w| {
        w.string(b"/data/e");
        w.string(b"/data/d");
    });
    assert_eq!(call(&mut s, &mut fs, rename_back), R::Status(FX_OK));
    let rename_srv_dir = frame(FXP_RENAME, 53, |w| {
        w.string(b"/srv/sshd");
        w.string(b"/srv/other");
    });
    assert_ne!(call(&mut s, &mut fs, rename_srv_dir), R::Status(FX_OK));
    assert_eq!(
        call(&mut s, &mut fs, path_req(FXP_RMDIR, 6, "/data/d")),
        R::Status(FX_FAILURE),
        "not empty"
    );
    assert_eq!(
        call(&mut s, &mut fs, path_req(FXP_REMOVE, 7, "/data/d/hi.txt")),
        R::Status(FX_OK)
    );
    assert_eq!(
        call(&mut s, &mut fs, path_req(FXP_RMDIR, 8, "/data/d")),
        R::Status(FX_OK)
    );
    assert_eq!(
        call(&mut s, &mut fs, path_req(FXP_STAT, 9, "/data/d")),
        R::Status(FX_NO_SUCH_FILE)
    );
}

#[test]
fn sshds_own_store_is_never_served_whatever_the_spelling() {
    let mut fs = MemFs::new();
    let mut s = started(&mut fs);
    for (id, path) in [
        "/srv/sshd/authorized_keys",
        "/srv/sshd",
        "/SRV/SSHD/authorized_keys",
        "/data/../srv/sshd/authorized_keys",
        "../srv/./sshd",
    ]
    .into_iter()
    .enumerate()
    {
        let id = id as u32 * 10;
        assert_eq!(
            call(&mut s, &mut fs, open_req(id, path, PF_READ)),
            R::Status(FX_PERMISSION_DENIED),
            "{path}"
        );
        assert_eq!(
            call(
                &mut s,
                &mut fs,
                open_req(id + 1, path, PF_WRITE | PF_CREAT | PF_TRUNC)
            ),
            R::Status(FX_PERMISSION_DENIED)
        );
        for kind in [FXP_STAT, FXP_REMOVE, FXP_RMDIR, FXP_OPENDIR, FXP_REALPATH] {
            assert_eq!(
                call(&mut s, &mut fs, path_req(kind, id + 2, path)),
                R::Status(FX_PERMISSION_DENIED)
            );
        }
        let rename_in = frame(FXP_RENAME, id + 3, |w| {
            w.string(b"/data/hello.txt");
            w.string(path.as_bytes());
        });
        assert_eq!(
            call(&mut s, &mut fs, rename_in),
            R::Status(FX_PERMISSION_DENIED)
        );
    }
    // Listing /srv hides it.
    let R::Handle(h) = call(&mut s, &mut fs, path_req(FXP_OPENDIR, 100, "/srv")) else {
        panic!("no handle");
    };
    assert_eq!(
        call(&mut s, &mut fs, handle_req(FXP_READDIR, 101, &h, |_| {})),
        R::Status(FX_EOF)
    );
    assert_eq!(fs.files["/srv/sshd/authorized_keys"], b"ssh-ed25519 AAAA");
}

#[test]
fn the_vfs_verdict_and_unsupported_operations_become_status_codes() {
    let mut fs = MemFs::new();
    fs.denied.push("/bin");
    fs.dirs.push("/bin".into());
    let mut s = started(&mut fs);
    assert_eq!(
        call(
            &mut s,
            &mut fs,
            open_req(1, "/bin/evil", PF_WRITE | PF_CREAT | PF_TRUNC)
        ),
        R::Status(FX_PERMISSION_DENIED)
    );
    // A hole larger than GAP_MAX is refused, not faked.
    let R::Handle(h) = call(&mut s, &mut fs, open_req(2, "/data/f", PF_WRITE | PF_CREAT)) else {
        panic!("no handle");
    };
    let gap = handle_req(FXP_WRITE, 3, &h, |w| {
        w.u64(GAP_MAX + 1);
        w.string(b"x");
    });
    assert_eq!(call(&mut s, &mut fs, gap), R::Status(FX_OP_UNSUPPORTED));
    assert_eq!(fs.files["/data/f"], b"");
    // Append continues at the end; EXCL refuses an existing file.
    let R::Handle(a) = call(
        &mut s,
        &mut fs,
        open_req(5, "/data/hello.txt", PF_WRITE | PF_APPEND),
    ) else {
        panic!("no handle");
    };
    let more = handle_req(FXP_WRITE, 6, &a, |w| {
        w.u64(11);
        w.string(b"!");
    });
    assert_eq!(call(&mut s, &mut fs, more), R::Status(FX_OK));
    assert_eq!(fs.files["/data/hello.txt"], b"hello world!");
    assert_eq!(
        call(
            &mut s,
            &mut fs,
            open_req(7, "/data/hello.txt", PF_WRITE | PF_CREAT | PF_EXCL)
        ),
        R::Status(FX_FAILURE)
    );
    // Reading through a write handle, a stale handle, SETSTAT without changes, an
    // unknown request.
    let read_w = handle_req(FXP_READ, 8, &h, |w| {
        w.u64(0);
        w.u32(10);
    });
    assert_eq!(call(&mut s, &mut fs, read_w), R::Status(FX_FAILURE));
    call(&mut s, &mut fs, handle_req(FXP_CLOSE, 9, &h, |_| {}));
    assert_eq!(
        call(&mut s, &mut fs, handle_req(FXP_CLOSE, 10, &h, |_| {})),
        R::Status(FX_FAILURE)
    );
    assert_eq!(
        call(&mut s, &mut fs, handle_req(FXP_FSTAT, 11, b"xx", |_| {})),
        R::Status(FX_FAILURE)
    );
    let setstat = frame(9, 12, |w| {
        w.string(b"/data/f");
        w.u32(0);
    });
    assert_eq!(call(&mut s, &mut fs, setstat), R::Status(FX_OK));
    assert_eq!(
        call(&mut s, &mut fs, path_req(99, 13, "/data/l")),
        R::Status(FX_OP_UNSUPPORTED)
    );
    // A truncated request is a bad message, the session goes on.
    let short = {
        let mut w = Out(Vec::new());
        w.u8(FXP_OPEN);
        w.u32(14);
        w.u32(100);
        let mut out = (w.0.len() as u32).to_be_bytes().to_vec();
        out.extend(w.0);
        out
    };
    assert_eq!(call(&mut s, &mut fs, short), R::Status(FX_BAD_MESSAGE));
}

#[test]
fn handles_are_bounded_and_reused() {
    let mut fs = MemFs::new();
    let mut s = started(&mut fs);
    let mut handles = Vec::new();
    for id in 0..MAX_HANDLES as u32 {
        let R::Handle(h) = call(&mut s, &mut fs, open_req(id, "/data/hello.txt", PF_READ)) else {
            panic!("no handle");
        };
        handles.push(h);
    }
    assert_eq!(
        call(&mut s, &mut fs, open_req(100, "/data/hello.txt", PF_READ)),
        R::Status(FX_FAILURE)
    );
    call(
        &mut s,
        &mut fs,
        handle_req(FXP_CLOSE, 101, &handles[3], |_| {}),
    );
    assert_eq!(
        call(&mut s, &mut fs, open_req(102, "/data/hello.txt", PF_READ)),
        R::Handle(handles[3].clone())
    );
    s.close(&mut fs);
    assert_eq!(fs.released.len(), 1 + MAX_HANDLES);
}

#[test]
fn framing_violations_end_the_subsystem_and_partial_input_waits() {
    let mut fs = MemFs::new();
    // A request before INIT.
    let mut s = Server::new();
    s.feed(&path_req(FXP_STAT, 1, "/"));
    assert!(s.step(&mut fs, usize::MAX).is_err());
    // A second INIT.
    let mut s = started(&mut fs);
    s.feed(&init());
    assert!(s.step(&mut fs, usize::MAX).is_err());
    // Oversized and zero lengths.
    let mut s = started(&mut fs);
    s.feed(&((MAX_MESSAGE as u32 + 1).to_be_bytes()));
    assert!(s.step(&mut fs, usize::MAX).is_err());
    let mut s = started(&mut fs);
    s.feed(&[0, 0, 0, 0]);
    assert!(s.step(&mut fs, usize::MAX).is_err());
    // Split delivery: nothing until the message is whole; then two at once.
    let mut s = started(&mut fs);
    let a = path_req(FXP_STAT, 1, "/data");
    let b = path_req(FXP_STAT, 2, "/data/hello.txt");
    s.feed(&a[..3]);
    assert!(s.idle());
    assert!(s.accepts_input());
    assert!(s.step(&mut fs, usize::MAX).unwrap().is_empty());
    s.feed(&a[3..]);
    s.feed(&b);
    assert!(!s.idle());
    // Too little output room: the requests wait.
    assert!(s.step(&mut fs, REPLY_MAX - 1).unwrap().is_empty());
    let out = s.step(&mut fs, usize::MAX).unwrap();
    assert_eq!(out.iter().filter(|&&b| b == FXP_ATTRS).count(), 2);
    assert!(s.idle());
    // Undecoded input above the bound stops the socket reads.
    s.feed(&vec![0u8; INBOX_LIMIT]);
    assert!(!s.accepts_input());
}

#[test]
fn writes_at_any_offset_and_read_write_handles() {
    let mut fs = MemFs::new();
    let mut s = started(&mut fs);
    let write = |s: &mut Server, fs: &mut MemFs, id, h: &[u8], at: u64, data: &[u8]| {
        let req = handle_req(FXP_WRITE, id, h, |w| {
            w.u64(at);
            w.string(data);
        });
        call(s, fs, req)
    };
    // Overwrite inside, extend across the end, open a hole (zero-filled).
    let R::Handle(h) = call(
        &mut s,
        &mut fs,
        open_req(1, "/data/hello.txt", PF_READ | PF_WRITE),
    ) else {
        panic!("no handle");
    };
    assert_eq!(write(&mut s, &mut fs, 2, &h, 0, b"HE"), R::Status(FX_OK));
    assert_eq!(write(&mut s, &mut fs, 3, &h, 9, b"LD!"), R::Status(FX_OK));
    assert_eq!(fs.files["/data/hello.txt"], b"HEllo worLD!");
    assert_eq!(write(&mut s, &mut fs, 4, &h, 14, b"#"), R::Status(FX_OK));
    assert_eq!(fs.files["/data/hello.txt"], b"HEllo worLD!\0\0#");
    // The same handle reads what it wrote.
    let read = handle_req(FXP_READ, 5, &h, |w| {
        w.u64(0);
        w.u32(5);
    });
    assert_eq!(call(&mut s, &mut fs, read), R::Data(b"HEllo".to_vec()));
    assert_eq!(
        call(&mut s, &mut fs, handle_req(FXP_FSTAT, 6, &h, |_| {})),
        R::Attrs(15, false)
    );
    call(&mut s, &mut fs, handle_req(FXP_CLOSE, 7, &h, |_| {}));
    assert_eq!(fs.released, ["/data/hello.txt"]);
    // Out-of-order chunks of an upload land where they belong.
    let R::Handle(u) = call(
        &mut s,
        &mut fs,
        open_req(8, "/data/u", PF_WRITE | PF_CREAT | PF_TRUNC),
    ) else {
        panic!("no handle");
    };
    assert_eq!(write(&mut s, &mut fs, 9, &u, 4, b"5678"), R::Status(FX_OK));
    assert_eq!(write(&mut s, &mut fs, 10, &u, 0, b"1234"), R::Status(FX_OK));
    assert_eq!(fs.files["/data/u"], b"12345678");
    // A write-only handle still refuses READ; the VFS verdict still applies.
    let read_u = handle_req(FXP_READ, 11, &u, |w| {
        w.u64(0);
        w.u32(4);
    });
    assert_eq!(call(&mut s, &mut fs, read_u), R::Status(FX_FAILURE));
    fs.denied.push("/data/u");
    assert_eq!(
        write(&mut s, &mut fs, 12, &u, 0, b"x"),
        R::Status(FX_PERMISSION_DENIED)
    );
    assert_eq!(fs.files["/data/u"], b"12345678");
}

/// ATTRS with a size and the attributes `scp -p` / `sftp put` send.
fn set_attrs(w: &mut Out, size: Option<u64>, extended: bool) {
    let mut flags = ATTR_PERMISSIONS | ATTR_ACMODTIME;
    if size.is_some() {
        flags |= ATTR_SIZE;
    }
    if extended {
        flags |= ATTR_EXTENDED;
    }
    w.u32(flags);
    if let Some(size) = size {
        w.u64(size);
    }
    w.u32(0o100_600);
    w.u32(1_700_000_000);
    w.u32(1_700_000_000);
    if extended {
        w.u32(1);
        w.string(b"user.x");
        w.string(b"y");
    }
}

#[test]
fn setstat_applies_the_size_and_accepts_modes_and_times() {
    let mut fs = MemFs::new();
    let mut s = started(&mut fs);
    let setstat = |id, path: &str, size, extended| {
        frame(FXP_SETSTAT, id, |w| {
            w.string(path.as_bytes());
            set_attrs(w, size, extended);
        })
    };
    // What scp sends after an upload: mode and times, nothing to change.
    assert_eq!(
        call(&mut s, &mut fs, setstat(1, "/data/hello.txt", None, false)),
        R::Status(FX_OK)
    );
    assert_eq!(fs.files["/data/hello.txt"], b"hello world");
    // Same size, growth with zeros, truncate to zero.
    assert_eq!(
        call(
            &mut s,
            &mut fs,
            setstat(2, "/data/hello.txt", Some(11), false)
        ),
        R::Status(FX_OK)
    );
    assert_eq!(
        call(
            &mut s,
            &mut fs,
            setstat(3, "/data/hello.txt", Some(13), false)
        ),
        R::Status(FX_OK)
    );
    assert_eq!(fs.files["/data/hello.txt"], b"hello world\0\0");
    // Extended pairs are refused.
    assert_eq!(
        call(&mut s, &mut fs, setstat(6, "/data/hello.txt", None, true)),
        R::Status(FX_OP_UNSUPPORTED)
    );
    assert_eq!(fs.files["/data/hello.txt"], b"hello world\0\0");
    // A shrink to a nonzero size keeps the prefix in one truncate, no temporary.
    assert_eq!(
        call(
            &mut s,
            &mut fs,
            setstat(4, "/data/hello.txt", Some(5), false)
        ),
        R::Status(FX_OK)
    );
    assert_eq!(fs.files["/data/hello.txt"], b"hello");
    assert!(!fs.files.keys().any(|k| k.ends_with(".~t")));
    // Growth past the write-hole bound is one truncate too, not refused.
    assert_eq!(
        call(
            &mut s,
            &mut fs,
            setstat(5, "/data/hello.txt", Some(GAP_MAX + 14), false)
        ),
        R::Status(FX_OK)
    );
    assert_eq!(fs.files["/data/hello.txt"].len() as u64, GAP_MAX + 14);
    assert_eq!(&fs.files["/data/hello.txt"][..6], b"hello\0");
    assert_eq!(
        call(
            &mut s,
            &mut fs,
            setstat(7, "/data/hello.txt", Some(0), false)
        ),
        R::Status(FX_OK)
    );
    assert_eq!(fs.files["/data/hello.txt"], b"");
    // A directory takes modes but no size; a missing file and sshd's store fail.
    assert_eq!(
        call(&mut s, &mut fs, setstat(8, "/data", None, false)),
        R::Status(FX_OK)
    );
    assert_eq!(
        call(&mut s, &mut fs, setstat(9, "/data", Some(0), false)),
        R::Status(FX_FAILURE)
    );
    assert_eq!(
        call(&mut s, &mut fs, setstat(10, "/data/none", None, false)),
        R::Status(FX_NO_SUCH_FILE)
    );
    assert_eq!(
        call(
            &mut s,
            &mut fs,
            setstat(11, "/srv/sshd/authorized_keys", Some(0), false)
        ),
        R::Status(FX_PERMISSION_DENIED)
    );
    // The VFS verdict applies to a size change.
    fs.denied.push("/data/hello.txt");
    assert_eq!(
        call(
            &mut s,
            &mut fs,
            setstat(12, "/data/hello.txt", Some(3), false)
        ),
        R::Status(FX_PERMISSION_DENIED)
    );
}

#[test]
fn fsetstat_moves_the_write_handle_end() {
    let mut fs = MemFs::new();
    let mut s = started(&mut fs);
    let fsetstat =
        |id, h: &[u8], size| handle_req(FXP_FSETSTAT, id, h, |w| set_attrs(w, size, false));
    let R::Handle(h) = call(&mut s, &mut fs, open_req(1, "/data/hello.txt", PF_WRITE)) else {
        panic!("no handle");
    };
    // scp's fsetstat after the last write: modes and times only.
    assert_eq!(
        call(&mut s, &mut fs, fsetstat(2, &h, None)),
        R::Status(FX_OK)
    );
    assert_eq!(
        call(&mut s, &mut fs, fsetstat(3, &h, Some(0))),
        R::Status(FX_OK)
    );
    assert_eq!(fs.files["/data/hello.txt"], b"");
    // The handle now appends at offset 0, not at the old end.
    let write = handle_req(FXP_WRITE, 4, &h, |w| {
        w.u64(0);
        w.string(b"new");
    });
    assert_eq!(call(&mut s, &mut fs, write), R::Status(FX_OK));
    assert_eq!(fs.files["/data/hello.txt"], b"new");
    assert_eq!(
        call(&mut s, &mut fs, fsetstat(5, &h, Some(5))),
        R::Status(FX_OK)
    );
    assert_eq!(fs.files["/data/hello.txt"], b"new\0\0");
    // scp overwriting a longer file: open without TRUNC, write, then FSETSTAT
    // the new length.
    assert_eq!(
        call(&mut s, &mut fs, fsetstat(51, &h, Some(2))),
        R::Status(FX_OK)
    );
    assert_eq!(fs.files["/data/hello.txt"], b"ne");
    let write = handle_req(FXP_WRITE, 52, &h, |w| {
        w.u64(2);
        w.string(b"xt");
    });
    assert_eq!(call(&mut s, &mut fs, write), R::Status(FX_OK));
    assert_eq!(fs.files["/data/hello.txt"], b"next");
    // A read handle takes attributes it cannot keep, but no size.
    let R::Handle(r) = call(&mut s, &mut fs, open_req(6, "/data/hello.txt", PF_READ)) else {
        panic!("no handle");
    };
    assert_eq!(
        call(&mut s, &mut fs, fsetstat(7, &r, None)),
        R::Status(FX_OK)
    );
    assert_eq!(
        call(&mut s, &mut fs, fsetstat(8, &r, Some(0))),
        R::Status(FX_PERMISSION_DENIED)
    );
    assert_eq!(
        call(&mut s, &mut fs, fsetstat(9, b"zz", None)),
        R::Status(FX_FAILURE)
    );
    // SETSTAT on a path with an open write handle moves that handle's end too.
    let setstat = frame(FXP_SETSTAT, 10, |w| {
        w.string(b"/data/hello.txt");
        set_attrs(w, Some(0), false);
    });
    assert_eq!(call(&mut s, &mut fs, setstat), R::Status(FX_OK));
    let write = handle_req(FXP_WRITE, 11, &h, |w| {
        w.u64(0);
        w.string(b"z");
    });
    assert_eq!(call(&mut s, &mut fs, write), R::Status(FX_OK));
    assert_eq!(fs.files["/data/hello.txt"], b"z");
}

#[test]
fn setstat_keeps_the_modification_time_and_stat_reports_it() {
    let mut fs = MemFs::new();
    let mut s = started(&mut fs);
    let setstat = |id, path: &str| {
        frame(FXP_SETSTAT, id, |w| {
            w.string(path.as_bytes());
            set_attrs(w, None, false);
        })
    };
    assert_eq!(
        call(&mut s, &mut fs, setstat(1, "/data/hello.txt")),
        R::Status(FX_OK)
    );
    assert_eq!(fs.times["/data/hello.txt"], 1_700_000_000);
    // STAT carries ACMODTIME with that time.
    s.feed(&path_req(FXP_STAT, 2, "/data/hello.txt"));
    let reply = s.step(&mut fs, usize::MAX).unwrap();
    let mut c = Cursor { rest: &reply[9..] };
    assert_eq!(c.u32(), Some(ATTR_SIZE | ATTR_PERMISSIONS | ATTR_ACMODTIME));
    c.u64();
    c.u32();
    assert_eq!(
        (c.u32(), c.u32()),
        (Some(1_700_000_000), Some(1_700_000_000))
    );
    // A backend that keeps no times: still OK, nothing stored.
    fs.files.insert("/srv/f".into(), b"x".to_vec());
    assert_eq!(
        call(&mut s, &mut fs, setstat(3, "/srv/f")),
        R::Status(FX_OK)
    );
    assert!(!fs.times.contains_key("/srv/f"));
    // A refusal is reported.
    fs.denied.push("/data/hello.txt");
    assert_eq!(
        call(&mut s, &mut fs, setstat(4, "/data/hello.txt")),
        R::Status(FX_PERMISSION_DENIED)
    );
}

#[test]
fn fsetstat_sets_the_time_through_write_and_read_handles() {
    let mut fs = MemFs::new();
    let mut s = started(&mut fs);
    let R::Handle(w) = call(
        &mut s,
        &mut fs,
        open_req(1, "/data/new", PF_WRITE | PF_CREAT | PF_TRUNC),
    ) else {
        panic!("no handle");
    };
    let fset =
        |id, handle: &[u8]| handle_req(FXP_FSETSTAT, id, handle, |w| set_attrs(w, None, false));
    assert_eq!(call(&mut s, &mut fs, fset(2, &w)), R::Status(FX_OK));
    assert_eq!(fs.times["/data/new"], 1_700_000_000);
    fs.times.clear();
    let R::Handle(r) = call(&mut s, &mut fs, open_req(3, "/data/hello.txt", PF_READ)) else {
        panic!("no handle");
    };
    assert_eq!(call(&mut s, &mut fs, fset(4, &r)), R::Status(FX_OK));
    assert_eq!(fs.times["/data/hello.txt"], 1_700_000_000);
}

#[test]
fn long_names_carry_the_date() {
    assert!(long_name("f", Stat::file(3).at(1_700_000_000)).contains(" Nov 14  2023 f"));
    assert!(long_name("f", Stat::file(3)).contains(" Jan  1  1970 f"));
    assert!(long_name("f", Stat::file(3).at(951_827_696)).contains(" Feb 29  2000 f"));
}

#[test]
fn setstat_keeps_the_permission_bits_and_stat_reports_them() {
    let mut fs = MemFs::new();
    let mut s = started(&mut fs);
    let chmod = |id, path: &str, mode: u32| {
        frame(FXP_SETSTAT, id, |w| {
            w.string(path.as_bytes());
            w.u32(ATTR_PERMISSIONS);
            w.u32(mode);
        })
    };
    // Only the low nine bits are stored (setuid and type bits dropped).
    assert_eq!(
        call(&mut s, &mut fs, chmod(1, "/data/hello.txt", 0o104_755)),
        R::Status(FX_OK)
    );
    assert_eq!(fs.perms["/data/hello.txt"], 0o755);
    s.feed(&path_req(FXP_STAT, 2, "/data/hello.txt"));
    let reply = s.step(&mut fs, usize::MAX).unwrap();
    let mut c = Cursor { rest: &reply[9..] };
    assert_eq!(c.u32(), Some(ATTR_SIZE | ATTR_PERMISSIONS));
    c.u64();
    assert_eq!(c.u32(), Some(0o100_755));
    // The `scp -p` attributes (0600 and times) set it too.
    let fset = frame(FXP_SETSTAT, 3, |w| {
        w.string(b"/data/hello.txt");
        set_attrs(w, None, false);
    });
    assert_eq!(call(&mut s, &mut fs, fset), R::Status(FX_OK));
    assert_eq!(fs.perms["/data/hello.txt"], 0o600);
    // A directory; a backend that keeps none is still OK; a link is left alone.
    assert_eq!(
        call(&mut s, &mut fs, chmod(4, "/data", 0o700)),
        R::Status(FX_OK)
    );
    assert_eq!(Stat::dir().mode(), 0o040_755);
    fs.files.insert("/srv/f".into(), b"x".to_vec());
    assert_eq!(
        call(&mut s, &mut fs, chmod(5, "/srv/f", 0o600)),
        R::Status(FX_OK)
    );
    assert!(!fs.perms.contains_key("/srv/f"));
    fs.links.insert("/data/l".into(), "hello.txt".into());
    assert_eq!(
        call(&mut s, &mut fs, chmod(6, "/data/l", 0o600)),
        R::Status(FX_OK)
    );
    // A refusal and a missing path are reported.
    assert_eq!(
        call(&mut s, &mut fs, chmod(7, "/data/none", 0o600)),
        R::Status(FX_NO_SUCH_FILE)
    );
    fs.denied.push("/data/hello.txt");
    assert_eq!(
        call(&mut s, &mut fs, chmod(8, "/data/hello.txt", 0o600)),
        R::Status(FX_PERMISSION_DENIED)
    );
}

#[test]
fn long_names_show_the_stored_mode() {
    let stat = Stat {
        perm: Some(0o750),
        ..Stat::file(3)
    };
    assert!(long_name("f", stat).starts_with("-rwxr-x---    1 "));
    assert!(long_name("d", Stat::dir()).starts_with("drwxr-xr-x"));
}
