// SPDX-License-Identifier: Apache-2.0
//! Dynamic sysfs / `/proc/iomem` discovery for VirtIO-MMIO Slot 7 (`0xd000_0e00` -> `/dev/hvcN`)
//! and zero-dependency Linux x86_64 `ioctl(TCGETS2/TCSETS2)` raw-mode configuration.
//!
//! On `Console`/`Fixture` profiles (no Slot 2 clipboard port), Slot 7 becomes `/dev/hvc0`;
//! on `Chrome` (Slot 2 present), Slot 7 becomes `/dev/hvc1`. And Linux's default `N_TTY`
//! discipline enables `ECHO | ICANON | ICRNL | ONLCR | IXON | ISIG | OPOST`, which corrupts
//! and echoes binary `C2CB` frames unless switched to raw mode and kept open for the
//! daemon's lifetime.

use std::fs;
use std::io;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};

/// VirtIO-MMIO physical base of Cellos C2C Bridge Slot 7 (`0xd000_0000 + 7 * 0x200`).
pub const SLOT7_MMIO_HEX: &str = "d0000e00";
/// Explicit platform device ID assigned on x86 PVH cmdline (`virtio_mmio.device=512@0xd0000e00:3:7`).
pub const SLOT7_PLATFORM_DEV: &str = "virtio-mmio.7";

// Linux x86_64 UAPI `asm-generic/ioctls.h` & `asm-generic/termbits.h` constants.
const TCGETS2: u64 = 0x802c_542a;
const TCSETS2: u64 = 0x402c_542b;

const IGNBRK: u32 = 0o000_001;
const BRKINT: u32 = 0o000_002;
const PARMRK: u32 = 0o000_010;
const ISTRIP: u32 = 0o000_040;
const INLCR: u32 = 0o000_100;
const IGNCR: u32 = 0o000_200;
const ICRNL: u32 = 0o000_400;
const IXON: u32 = 0o002_000;
const IXOFF: u32 = 0o010_000;

const OPOST: u32 = 0o000_001;

const CSIZE: u32 = 0o000_060;
const CS8: u32 = 0o000_060;
const CREAD: u32 = 0o000_200;
const PARENB: u32 = 0o000_400;
const CLOCAL: u32 = 0o004_000;

const ISIG: u32 = 0o000_001;
const ICANON: u32 = 0o000_002;
const ECHO: u32 = 0o000_010;
const ECHONL: u32 = 0o000_100;
const IEXTEN: u32 = 0o100_000;

const VTIME: usize = 5;
const VMIN: usize = 6;

/// Exact 44-byte Linux `struct termios2` (`NCCS = 19`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Termios2 {
    pub c_iflag: u32,
    pub c_oflag: u32,
    pub c_cflag: u32,
    pub c_lflag: u32,
    pub c_line: u8,
    pub c_cc: [u8; 19],
    pub c_ispeed: u32,
    pub c_ospeed: u32,
}

const _: () = assert!(core::mem::size_of::<Termios2>() == 44);

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
extern "C" {
    fn ioctl(fd: i32, request: u64, ...) -> i32;
    fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
}

/// Bind a Unix socket atomically without a `bind` -> `chmod` permission race window
/// and without mutating process-global `umask`: binds inside a private `0700` staging
/// directory, applies `mode`, and atomically `rename`s the socket into `socket_path`.
#[cfg(target_os = "linux")]
pub fn bind_unix_listener_restricted(
    socket_path: &Path,
    mode: u32,
) -> io::Result<std::os::unix::net::UnixListener> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::sync::atomic::{AtomicU64, Ordering};

    static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
    let parent = socket_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage_dir = parent.join(format!(".c2c-bind-{}-{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&stage_dir);
    fs::DirBuilder::new().mode(0o700).create(&stage_dir)?;
    let staged_sock = stage_dir.join("s");
    let bind_res = (|| -> io::Result<std::os::unix::net::UnixListener> {
        let listener = std::os::unix::net::UnixListener::bind(&staged_sock)?;
        fs::set_permissions(&staged_sock, fs::Permissions::from_mode(mode))?;
        fs::rename(&staged_sock, socket_path)?;
        Ok(listener)
    })();
    let _ = fs::remove_dir_all(&stage_dir);
    bind_res
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

const POLLIN: i16 = 0x0001;
const POLLERR: i16 = 0x0008;
const POLLHUP: i16 = 0x0010;

/// Open `/dev/hvcN` with `O_RDWR | O_NOCTTY | O_NONBLOCK` and configure raw `termios2`.
#[cfg(target_os = "linux")]
pub fn open_raw_nonblocking_tty(path: &Path) -> io::Result<fs::File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    const O_NOCTTY: i32 = 0o000_400;
    const O_NONBLOCK: i32 = 0o004_000;

    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(O_NOCTTY | O_NONBLOCK)
        .open(path)?;
    configure_raw_termios2(file.as_raw_fd())?;
    Ok(file)
}

/// Non-blocking `poll(2)` check distinguishing `shutdown(SHUT_WR)` (peer still reading,
/// `POLLHUP` clear) from full socket close / `SIGKILL` (`POLLHUP` or `POLLERR` set).
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn is_peer_fully_closed(fd: RawFd) -> bool {
    let mut pfd = PollFd {
        fd,
        events: POLLIN,
        revents: 0,
    };
    // SAFETY: `pfd` points to 1 valid `struct pollfd` on the stack with `timeout == 0`.
    let rc = unsafe { poll(&mut pfd as *mut PollFd, 1, 0) };
    if rc < 0 {
        return true;
    }
    (pfd.revents & (POLLHUP | POLLERR)) != 0
}

/// Configure `fd` (`TTY` / `/dev/hvcN` / PTY) into full 8-bit transparent raw mode
/// via Linux `TCGETS2`/`TCSETS2`, disabling all `N_TTY` echo, signal, flow-control,
/// and newline translation.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn configure_raw_termios2(fd: RawFd) -> io::Result<()> {
    let mut tio = Termios2::default();
    // SAFETY: `TCGETS2` reads exactly `sizeof(struct termios2) == 44` bytes into `tio`
    // when `fd` refers to a valid Linux tty character device.
    let rc_get = unsafe { ioctl(fd, TCGETS2, &mut tio as *mut Termios2) };
    if rc_get != 0 {
        return Err(io::Error::last_os_error());
    }

    tio.c_iflag &= !(IGNBRK | BRKINT | PARMRK | ISTRIP | INLCR | IGNCR | ICRNL | IXON | IXOFF);
    tio.c_oflag &= !OPOST;
    tio.c_lflag &= !(ECHO | ECHONL | ICANON | ISIG | IEXTEN);
    tio.c_cflag &= !(CSIZE | PARENB);
    tio.c_cflag |= CS8 | CREAD | CLOCAL;
    tio.c_cc[VMIN] = 1;
    tio.c_cc[VTIME] = 0;

    // SAFETY: `TCSETS2` reads `sizeof(struct termios2) == 44` bytes from `tio`
    // without retaining the pointer after the syscall returns.
    let rc_set = unsafe { ioctl(fd, TCSETS2, &tio as *const Termios2) };
    if rc_set != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Extract the Linux platform device name (e.g. `virtio-mmio.7` or `d0000e00.virtio_mmio`)
/// mapped at physical base `d0000e00` from `/proc/iomem` text, if present.
pub fn parse_iomem_slot7_device(iomem_text: &str) -> Option<String> {
    for raw_line in iomem_text.lines() {
        let line = raw_line.trim();
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("d0000e00-") {
            if let Some((_, rhs)) = line.split_once(':') {
                let dev = rhs.trim();
                if !dev.is_empty() {
                    return Some(dev.to_string());
                }
            }
        }
    }
    None
}

/// Discover `/dev/hvcN` corresponding to VirtIO-MMIO Slot 7 (`0xd000_0e00`).
///
/// Inspects both:
/// 1. `<sys_class_tty>/hvc*` (`device` symlink when populated), and
/// 2. Linux's `<sys_root>/bus/virtio/devices/virtio*` (`device == "0x0003"` for
///    `VIRTIO_ID_CONSOLE`, where `drivers/tty/hvc/hvc_console.c` registers `hvc0`,
///    `hvc1`, ... in `virtio<M>` probe order without setting a `/sys/class/tty/hvcN/device`
///    parent pointer!).
pub fn discover_slot7_hvc_in(
    sys_class_tty: &Path,
    proc_iomem: Option<&Path>,
    dev_dir: &Path,
) -> Result<PathBuf, String> {
    let iomem_dev = proc_iomem
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|txt| parse_iomem_slot7_device(&txt));

    let entries = fs::read_dir(sys_class_tty).map_err(|e| {
        format!(
            "cannot read sysfs tty dir '{}': {e}",
            sys_class_tty.display()
        )
    })?;

    let mut hvc_names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| name.starts_with("hvc"))
        .collect();
    hvc_names.sort();

    for name in &hvc_names {
        let tty_entry = sys_class_tty.join(name);
        let dev_link = tty_entry.join("device");
        let mut haystacks = Vec::new();
        if let Ok(link_target) = fs::read_link(&dev_link) {
            haystacks.push(link_target.to_string_lossy().into_owned());
        }
        if let Ok(canon) = fs::canonicalize(&dev_link) {
            haystacks.push(canon.to_string_lossy().into_owned());
        }
        if let Ok(entry_link) = fs::read_link(&tty_entry) {
            haystacks.push(entry_link.to_string_lossy().into_owned());
        }
        if let Ok(uevent) = fs::read_to_string(dev_link.join("uevent")) {
            haystacks.push(uevent);
        }

        if haystacks
            .iter()
            .any(|h| matches_slot7_haystack(h, iomem_dev.as_deref()))
        {
            return Ok(dev_dir.join(name));
        }
    }

    // Fallback for real Linux `hvc_console` (`tty_port_register_device(..., NULL)`):
    // walk `<sys_root>/bus/virtio/devices/virtio*` sorted by numeric virtio index,
    // counting `VIRTIO_ID_CONSOLE` (`0x0003`) devices in probe order -> `hvc0`, `hvc1`, ...
    if let Some(sys_root) = sys_class_tty.parent().and_then(Path::parent) {
        let virtio_bus_dir = sys_root.join("bus/virtio/devices");
        if let Some(found) = discover_via_virtio_bus(&virtio_bus_dir, iomem_dev.as_deref(), dev_dir)
        {
            return Ok(found);
        }
    }

    Err(format!(
        "no /dev/hvc* port matched VirtIO-MMIO Slot 7 (0x{SLOT7_MMIO_HEX}) under {}",
        sys_class_tty.display()
    ))
}

fn matches_slot7_haystack(h: &str, iomem_dev: Option<&str>) -> bool {
    let lower = h.to_ascii_lowercase();
    lower.contains(SLOT7_MMIO_HEX)
        || h.contains(SLOT7_PLATFORM_DEV)
        || iomem_dev.is_some_and(|plat| contains_path_segment(h, plat))
}

fn discover_via_virtio_bus(
    virtio_bus_dir: &Path,
    iomem_dev: Option<&str>,
    dev_dir: &Path,
) -> Option<PathBuf> {
    let entries = fs::read_dir(virtio_bus_dir).ok()?;
    let mut virtio_devs: Vec<(u32, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let idx: u32 = name.strip_prefix("virtio")?.parse().ok()?;
            Some((idx, e.path()))
        })
        .collect();
    virtio_devs.sort_by_key(|(idx, _)| *idx);

    let mut console_ordinal = 0usize;
    for (_idx, vpath) in virtio_devs {
        let dev_id = fs::read_to_string(vpath.join("device")).unwrap_or_default();
        if dev_id.trim() != "0x0003" && dev_id.trim() != "3" {
            continue;
        }
        let mut haystacks = Vec::new();
        if let Ok(link) = fs::read_link(&vpath) {
            haystacks.push(link.to_string_lossy().into_owned());
        }
        if let Ok(canon) = fs::canonicalize(&vpath) {
            haystacks.push(canon.to_string_lossy().into_owned());
        }
        if let Ok(uevent) = fs::read_to_string(vpath.join("uevent")) {
            haystacks.push(uevent);
        }
        if haystacks
            .iter()
            .any(|h| matches_slot7_haystack(h, iomem_dev))
        {
            return Some(dev_dir.join(format!("hvc{console_ordinal}")));
        }
        console_ordinal += 1;
    }
    None
}

fn contains_path_segment(path_str: &str, segment: &str) -> bool {
    path_str.split('/').any(|part| part == segment)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd};

    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    extern "C" {
        fn posix_openpt(flags: i32) -> i32;
        fn grantpt(fd: i32) -> i32;
        fn unlockpt(fd: i32) -> i32;
        fn ptsname_r(fd: i32, buf: *mut u8, buflen: usize) -> i32;
    }

    #[test]
    fn sysfs_discovery_selects_hvc0_on_console_and_hvc1_on_chrome() {
        let base =
            std::env::temp_dir().join(format!("cellos-sysfs-hvc-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);

        // Profile 1: Console / Fixture (no Slot 2 -> Slot 7 is hvc0, discovered via /proc/iomem)
        let p1_sys = base.join("console/sys_tty");
        let p1_plat = base.join("console/devices/platform/virtio-mmio.3/virtio3");
        let p1_dev = base.join("console/dev");
        fs::create_dir_all(p1_sys.join("hvc0")).unwrap();
        fs::create_dir_all(&p1_plat).unwrap();
        fs::create_dir_all(&p1_dev).unwrap();
        std::os::unix::fs::symlink(&p1_plat, p1_sys.join("hvc0/device")).unwrap();
        let p1_iomem = base.join("console/iomem");
        fs::write(
            &p1_iomem,
            "d0000000-d00001ff : virtio-mmio.0\n\
             d0000e00-d0000fff : virtio-mmio.3\n",
        )
        .unwrap();
        assert_eq!(
            discover_slot7_hvc_in(&p1_sys, Some(&p1_iomem), &p1_dev).unwrap(),
            p1_dev.join("hvc0")
        );

        // Profile 2: Chrome (Slot 2 clipboard is hvc0 @ d0000400, Slot 7 bridge is hvc1 @ d0000e00)
        let p2_sys = base.join("chrome/sys_tty");
        let p2_clip = base.join("chrome/devices/platform/d0000400.virtio_mmio/virtio2");
        let p2_c2c = base.join("chrome/devices/platform/d0000e00.virtio_mmio/virtio7");
        let p2_dev = base.join("chrome/dev");
        fs::create_dir_all(p2_sys.join("hvc0")).unwrap();
        fs::create_dir_all(p2_sys.join("hvc1")).unwrap();
        fs::create_dir_all(&p2_clip).unwrap();
        fs::create_dir_all(&p2_c2c).unwrap();
        fs::create_dir_all(&p2_dev).unwrap();
        std::os::unix::fs::symlink(&p2_clip, p2_sys.join("hvc0/device")).unwrap();
        std::os::unix::fs::symlink(&p2_c2c, p2_sys.join("hvc1/device")).unwrap();
        assert_eq!(
            discover_slot7_hvc_in(&p2_sys, None, &p2_dev).unwrap(),
            p2_dev.join("hvc1")
        );

        // Profile 3: Real Linux `hvc_console` layout (no `tty/hvcN/device` symlink;
        // resolved via `/sys/bus/virtio/devices/virtio*` with `device == 0x0003`)
        let p3_sys_root = base.join("real_linux/sys");
        let p3_tty = p3_sys_root.join("class/tty");
        let p3_vbus = p3_sys_root.join("bus/virtio/devices");
        let p3_blk = p3_sys_root.join("devices/platform/virtio-mmio.0/virtio0");
        let p3_clip = p3_sys_root.join("devices/platform/virtio-mmio.2/virtio1");
        let p3_c2c = p3_sys_root.join("devices/platform/virtio-mmio.7/virtio4");
        let p3_dev = base.join("real_linux/dev");
        fs::create_dir_all(p3_tty.join("hvc0")).unwrap();
        fs::create_dir_all(p3_tty.join("hvc1")).unwrap();
        fs::create_dir_all(&p3_vbus).unwrap();
        fs::create_dir_all(&p3_blk).unwrap();
        fs::create_dir_all(&p3_clip).unwrap();
        fs::create_dir_all(&p3_c2c).unwrap();
        fs::create_dir_all(&p3_dev).unwrap();
        fs::write(p3_blk.join("device"), "0x0002\n").unwrap();
        fs::write(p3_clip.join("device"), "0x0003\n").unwrap();
        fs::write(p3_c2c.join("device"), "0x0003\n").unwrap();
        std::os::unix::fs::symlink(&p3_blk, p3_vbus.join("virtio0")).unwrap();
        std::os::unix::fs::symlink(&p3_clip, p3_vbus.join("virtio1")).unwrap();
        std::os::unix::fs::symlink(&p3_c2c, p3_vbus.join("virtio4")).unwrap();
        assert_eq!(
            discover_slot7_hvc_in(&p3_tty, None, &p3_dev).unwrap(),
            p3_dev.join("hvc1")
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    #[test]
    fn real_pty_raw_termios2_transmits_all_256_bytes_without_ntty_corruption_or_echo() {
        const O_RDWR: i32 = 2;
        const O_NOCTTY: i32 = 0o400;
        // SAFETY: standard POSIX PTY allocation with valid flags and checked return codes.
        let master_fd = unsafe { posix_openpt(O_RDWR | O_NOCTTY) };
        assert!(master_fd >= 0, "posix_openpt failed");
        // SAFETY: take RAII ownership of `master_fd` immediately so any failure closes it.
        let mut master = unsafe { fs::File::from_raw_fd(master_fd) };
        // SAFETY: `master_fd` is a valid open PTY master descriptor.
        assert_eq!(unsafe { grantpt(master.as_raw_fd()) }, 0);
        // SAFETY: `master_fd` is a valid open PTY master descriptor.
        assert_eq!(unsafe { unlockpt(master.as_raw_fd()) }, 0);

        let mut name_buf = [0u8; 128];
        // SAFETY: `name_buf` is 128 writable bytes on stack.
        assert_eq!(
            unsafe { ptsname_r(master.as_raw_fd(), name_buf.as_mut_ptr(), name_buf.len()) },
            0
        );
        let nul = name_buf.iter().position(|&b| b == 0).unwrap();
        let slave_path = core::str::from_utf8(&name_buf[..nul]).unwrap();

        let mut slave = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(slave_path)
            .expect("open slave pty");

        // Switch BOTH ends to raw mode (slave has default Linux N_TTY discipline!)
        configure_raw_termios2(master.as_raw_fd()).expect("TCSETS2 on master");
        configure_raw_termios2(slave.as_raw_fd()).expect("TCSETS2 on slave");

        let all_bytes: Vec<u8> = (0u8..=255u8).collect();
        master.write_all(&all_bytes).expect("write 0x00..=0xFF");

        let mut received = vec![0u8; 256];
        slave
            .read_exact(&mut received)
            .expect("read exact 256 bytes without N_TTY EOF/newline mangling");
        assert_eq!(received, all_bytes);

        // Verify reverse direction and ensure slave did NOT echo anything back to master!
        slave.write_all(b"C2CB\x03\x04\x0a\x0d\x11\x13").unwrap();
        let mut rev = [0u8; 10];
        master.read_exact(&mut rev).unwrap();
        assert_eq!(&rev, b"C2CB\x03\x04\x0a\x0d\x11\x13");
    }
}
