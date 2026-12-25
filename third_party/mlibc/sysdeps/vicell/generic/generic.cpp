// SPDX-License-Identifier: MIT
// Cellos (vicell) mlibc sysdeps, one `Sysdeps<Tag>::operator()` per tag listed in
// include/mlibc/sysdeps.hpp.
//
// Build with: -fno-exceptions -fno-rtti -Os
// Depends on: vicell/syscall.h (inline asm, no libc dependency)
//
// ABI contract (do not change without updating syscall.h and syscall.rs):
//   riscv64: a7=id, a0-a3=args, a0=ret, ecall
//   aarch64: x0=id, x1-x4=args, x0=ret, svc #0     <- non-Linux
//   x86_64:  rax=id, rdi/rsi/rdx/r10=args, rax=ret, syscall
//
// Return convention: 0 on success, otherwise an errno value that mlibc stores
// in `errno` for its caller.
//
// Arg order for Cellos Open (must mirror posix/sysio.rs::_open exactly):
//   vicell_syscall(101, path_ptr, path_len, flags, mode)

#include <abi-bits/fcntl.h>
#include <abi-bits/seek-whence.h>
#include <abi-bits/vm-flags.h>
#include <mlibc/all-sysdeps.hpp>
#include <mlibc/tcb.hpp>
#include <vicell/fd_provider_core.h>
#include <vicell/syscall.h>

// ─── Local helpers (avoid circular dependency on libc itself) ────────────

static size_t vi_strlen(const char *s) {
    size_t n = 0;
    while (s[n]) n++;
    return n;
}

static void vi_memset(void *dst, int val, size_t n) {
    unsigned char *p = (unsigned char *)dst;
    while (n--) *p++ = (unsigned char)val;
}

// ─── 8 MiB fallback static bump arena ────────────────────────────────────────
// Used only when AnonMemory (440) returns NotSupported (Tier-1 SAS, non-x86_64,
// or Cells whose anon_limit_mib is 0). Tier-2 x86_64 Cells with an anon budget
// bypass this arena completely via AnonMemory.
static constexpr size_t ARENA_SIZE = 8 * 1024 * 1024;
static unsigned char arena[ARENA_SIZE];
static size_t arena_offset = 0;

static bool vi_in_fallback_arena(const void *ptr) {
    uintptr_t p = reinterpret_cast<uintptr_t>(ptr);
    uintptr_t base = reinterpret_cast<uintptr_t>(arena);
    return p >= base && p < base + ARENA_SIZE;
}

static int vi_anon_err(unsigned long ret) {
    switch (ret) {
    case VI_ANON_ERR_PERM:   return EACCES;
    case VI_ANON_ERR_AGAIN:  return EAGAIN;
    case VI_ANON_ERR_INVAL:  return EINVAL;
    case VI_ANON_ERR_NOTSUP: return ENOSYS;
    case VI_ANON_ERR_NOMEM:  return ENOMEM;
    default:                 return EINVAL;
    }
}

static bool vi_anon_is_err(unsigned long ret) {
    return ret >= (unsigned long)-16L;
}

static int vi_anon_map_range(uintptr_t addr, size_t len, unsigned long prot_flags,
                             bool fixed, void **out) {
    if (len == 0 || (len & 4095UL) != 0) return EINVAL;
    if ((prot_flags & VI_ANON_PROT_READ) == 0 || len <= VI_ANON_COMMIT_MAX) {
        unsigned long flags = prot_flags | (fixed ? VI_ANON_FIXED : 0UL);
        unsigned long ret = (unsigned long)vicell_syscall(
            VI_SYS_ANON_MEMORY, (long)VI_ANON_MAP, (long)addr, (long)len, (long)flags);
        if (vi_anon_is_err(ret)) return vi_anon_err(ret);
        *out = reinterpret_cast<void *>(ret);
        return 0;
    }

    uintptr_t base = addr;
    if (!fixed) {
        unsigned long r = (unsigned long)vicell_syscall(
            VI_SYS_ANON_MEMORY, (long)VI_ANON_MAP, 0, (long)len, 0);
        if (vi_anon_is_err(r)) return vi_anon_err(r);
        base = (uintptr_t)r;
    }

    size_t offset = 0;
    while (offset < len) {
        size_t chunk = len - offset;
        if (chunk > VI_ANON_COMMIT_MAX) chunk = VI_ANON_COMMIT_MAX;
        unsigned long r = (unsigned long)vicell_syscall(
            VI_SYS_ANON_MEMORY, (long)VI_ANON_MAP, (long)(base + offset), (long)chunk,
            (long)(VI_ANON_FIXED | prot_flags));
        if (vi_anon_is_err(r)) {
            if (!fixed) {
                vicell_syscall(VI_SYS_ANON_MEMORY, (long)VI_ANON_UNMAP, (long)base, (long)len, 0);
            } else if (offset > 0) {
                vicell_syscall(VI_SYS_ANON_MEMORY, (long)VI_ANON_UNMAP, (long)base, (long)offset, 0);
            }
            return vi_anon_err(r);
        }
        offset += chunk;
    }
    *out = reinterpret_cast<void *>(base);
    return 0;
}

namespace mlibc {

// Log an ASCII message through the kernel Log channel.
void Sysdeps<LibcLog>::operator()(const char *message) {
    vicell_syscall(VI_SYS_LOG, (long)message, (long)vi_strlen(message), 0, 0);
}

// Log "PANIC" then exit with status 1 (mlibc internal assertion failures).
void Sysdeps<LibcPanic>::operator()() {
    sysdep<LibcLog>("mlibc PANIC");
    vicell_syscall(VI_SYS_EXIT, 1, 0, 0, 0);
    __builtin_unreachable();
}

void Sysdeps<Exit>::operator()(int status) {
    vicell_syscall(VI_SYS_EXIT, (long)status, 0, 0, 0);
    __builtin_unreachable();
}

// Kernel VFS route; every kernel failure reads as ENOENT.
static int vi_kernel_open(const char *pathname, int flags, mode_t mode, int *fd) {
    long ret = vicell_syscall(VI_SYS_OPEN, (long)pathname, (long)vi_strlen(pathname),
                              (long)flags, (long)(unsigned)mode);
    if (ret == VI_SYSCALL_ERR) return ENOENT;
    *fd = (int)ret;
    return 0;
}

static int vi_kernel_close(int fd) {
    if (vicell_syscall(VI_SYS_CLOSE, (long)fd, 0, 0, 0) == VI_SYSCALL_ERR) return EBADF;
    return 0;
}

static int vi_kernel_fstat(int fd, struct stat *st);

static void vi_yield() {
    sysdep<Yield>();
}

// fd providers (vicell/fd_provider.h): paths under a registered prefix and
// fds in the reserved range go to the provider, everything else to the kernel.
static const cellos_fd_kernel vi_kernel_route = {
    vi_kernel_open, vi_kernel_close, vi_kernel_fstat, vi_yield,
};
static cellos_fd_registry vi_fd_registry = {&vi_kernel_route, 0, 0, {}, {}};

int Sysdeps<Open>::operator()(const char *pathname, int flags, mode_t mode, int *fd) {
    return cellos_fd_core_open(&vi_fd_registry, pathname, flags, mode, fd);
}

int Sysdeps<Read>::operator()(int fd, void *buf, size_t count, ssize_t *bytes_read) {
    long ret = vicell_syscall(VI_SYS_READ, (long)fd, (long)buf, (long)count, 0);
    if (ret == VI_SYSCALL_ERR) return EIO;
    *bytes_read = (ssize_t)ret;
    return 0;
}

int Sysdeps<Write>::operator()(int fd, const void *buf, size_t count, ssize_t *bytes_written) {
    long ret = vicell_syscall(VI_SYS_WRITE, (long)fd, (long)buf, (long)count, 0);
    if (ret == VI_SYSCALL_ERR) return EIO;
    *bytes_written = (ssize_t)ret;
    return 0;
}

int Sysdeps<Close>::operator()(int fd) {
    return cellos_fd_core_close(&vi_fd_registry, fd);
}

// The Cellos kernel has no ioctl: kernel fds answer ENOTTY.
int Sysdeps<Ioctl>::operator()(int fd, unsigned long request, void *arg, int *result) {
    return cellos_fd_core_ioctl(&vi_fd_registry, fd, request, arg, result);
}

int Sysdeps<Seek>::operator()(int fd, off_t offset, int whence, off_t *new_offset) {
    long ret = vicell_syscall(VI_SYS_SEEK, (long)fd, (long)offset, (long)whence, 0);
    if (ret == VI_SYSCALL_ERR) return ESPIPE;
    *new_offset = (off_t)ret;
    return 0;
}

// Monotonic source per architecture (kernel GetTime, kernel/src/task/syscall.rs):
// riscv64 op 0 = 10 MHz mtime (the kernel assumes 10 MHz too); aarch64 op 1 =
// milliseconds, because the generic-timer frequency varies by board; x86_64
// op 0 = nanoseconds.
#if defined(__riscv)
static constexpr long VI_MONO_OP = VI_GETTIME_TICKS;
static constexpr long long VI_MONO_NS = 100;
#elif defined(__aarch64__)
static constexpr long VI_MONO_OP = 1;
static constexpr long long VI_MONO_NS = 1000000;
#else
static constexpr long VI_MONO_OP = VI_GETTIME_TICKS;
static constexpr long long VI_MONO_NS = 1;
#endif

// CLOCK_REALTIME (0): GetTime op 2, epoch nanoseconds.
// CLOCK_MONOTONIC (1): GetTime op 0, converted to nanoseconds.
int Sysdeps<ClockGet>::operator()(int clock, time_t *secs, long *nanos) {
    long long ns;
    if (clock == 0) {
        ns = vicell_syscall(VI_SYS_GETTIME, VI_GETTIME_NS, 0, 0, 0);
    } else if (clock == 1) {
        ns = vicell_syscall(VI_SYS_GETTIME, VI_MONO_OP, 0, 0, 0) * VI_MONO_NS;
    } else {
        return EINVAL;
    }
    if (ns < 0) return EIO;
    *secs = (time_t)(ns / 1000000000LL);
    *nanos = (long)(ns % 1000000000LL);
    return 0;
}

// Page-aligned zeroed anonymous memory via AnonMemory (440), falling back to
// the 8 MiB static .bss arena when AnonMemory is unsupported (e.g. Tier-1 or
// anon_limit_mib == 0).
int Sysdeps<AnonAllocate>::operator()(size_t size, void **pointer) {
    if (size == 0) size = 4096;
    size_t page_len = (size + 4095UL) & ~4095UL;
    if (page_len < size) return ENOMEM;

    int anon_rc = vi_anon_map_range(0, page_len, VI_ANON_PROT_READ | VI_ANON_PROT_WRITE,
                                    false, pointer);
    if (anon_rc == 0) return 0;
    if (anon_rc != ENOSYS) return anon_rc;

    size_t aligned = (size + 15) & ~(size_t)15;
    size_t offset = __atomic_load_n(&arena_offset, __ATOMIC_RELAXED);
    do {
        if (aligned > ARENA_SIZE - offset) {
            sysdep<LibcLog>("mlibc: fallback anon arena exhausted (8 MiB limit)");
            return ENOMEM;
        }
    } while (!__atomic_compare_exchange_n(&arena_offset, &offset, offset + aligned, true,
                                          __ATOMIC_RELAXED, __ATOMIC_RELAXED));
    void *ptr = arena + offset;
    vi_memset(ptr, 0, size);
    *pointer = ptr;
    return 0;
}

int Sysdeps<AnonFree>::operator()(void *pointer, size_t size) {
    if (!pointer || size == 0 || vi_in_fallback_arena(pointer)) return 0;
    uintptr_t start = reinterpret_cast<uintptr_t>(pointer) & ~4095UL;
    uintptr_t end = (reinterpret_cast<uintptr_t>(pointer) + size + 4095UL) & ~4095UL;
    if (end <= start) return EINVAL;
    unsigned long ret = (unsigned long)vicell_syscall(
        VI_SYS_ANON_MEMORY, (long)VI_ANON_UNMAP, (long)start, (long)(end - start), 0);
    if (ret == 0) return 0;
    int err = vi_anon_err(ret);
    return (err == ENOSYS) ? 0 : err;
}

// MAP_PRIVATE anonymous and file-backed mappings (eager read into private anon
// pages). Strict W^X: PROT_EXEC is refused with ENOTSUP.
int Sysdeps<VmMap>::operator()(void *hint, size_t size, int prot, int flags, int fd,
                               off_t offset, void **window) {
    if (size == 0) return EINVAL;
    if (prot & PROT_EXEC) return ENOTSUP;
    if ((flags & MAP_SHARED) || !(flags & MAP_PRIVATE)) return EINVAL;

    bool fixed = (flags & MAP_FIXED) != 0;
    if (fixed && (reinterpret_cast<uintptr_t>(hint) & 4095UL) != 0) return EINVAL;

    size_t map_len = (size + 4095UL) & ~4095UL;
    if (map_len < size) return ENOMEM;

    unsigned long vi_prot = 0;
    if (prot & PROT_WRITE) {
        vi_prot = VI_ANON_PROT_READ | VI_ANON_PROT_WRITE;
    } else if (prot & PROT_READ) {
        vi_prot = VI_ANON_PROT_READ;
    }

    if (flags & MAP_ANONYMOUS) {
        int rc = vi_anon_map_range(fixed ? reinterpret_cast<uintptr_t>(hint) : 0,
                                   map_len, vi_prot, fixed, window);
        if (rc == ENOSYS && !fixed && vi_prot != 0) {
            return sysdep<AnonAllocate>(map_len, window);
        }
        return rc;
    }

    // File-backed MAP_PRIVATE: eagerly read file contents into private anon pages
    // without modifying the open file description's current offset.
    if (fd < 0) return EBADF;
    if (offset < 0 || (offset & 4095) != 0) return EINVAL;

    struct stat st;
    if (int e = sysdep<Stat>(fsfd_target::fd, fd, nullptr, 0, &st)) return e;
    if (S_ISDIR(st.st_mode)) return EACCES;

    off_t saved_off = 0;
    if (sysdep<Seek>(fd, 0, SEEK_CUR, &saved_off) != 0) return ENODEV;

    void *buf = nullptr;
    int rc = vi_anon_map_range(fixed ? reinterpret_cast<uintptr_t>(hint) : 0, map_len,
                               VI_ANON_PROT_READ | VI_ANON_PROT_WRITE, fixed, &buf);
    if (rc == ENOSYS && !fixed) {
        rc = sysdep<AnonAllocate>(map_len, &buf);
    }
    if (rc != 0) return rc;

    off_t dummy = 0;
    if (sysdep<Seek>(fd, offset, SEEK_SET, &dummy) != 0) {
        sysdep<Seek>(fd, saved_off, SEEK_SET, &dummy);
        sysdep<VmUnmap>(buf, map_len);
        return EINVAL;
    }

    size_t total = 0;
    while (total < size) {
        ssize_t n = 0;
        int rerr = sysdep<Read>(fd, static_cast<unsigned char *>(buf) + total, size - total, &n);
        if (rerr != 0) {
            sysdep<Seek>(fd, saved_off, SEEK_SET, &dummy);
            sysdep<VmUnmap>(buf, map_len);
            return rerr;
        }
        if (n == 0) break;
        total += (size_t)n;
    }
    sysdep<Seek>(fd, saved_off, SEEK_SET, &dummy);

    if (vi_prot != (VI_ANON_PROT_READ | VI_ANON_PROT_WRITE) && !vi_in_fallback_arena(buf)) {
        int perr = sysdep<VmProtect>(buf, map_len, prot);
        if (perr != 0) {
            sysdep<VmUnmap>(buf, map_len);
            return perr;
        }
    }
    *window = buf;
    return 0;
}

int Sysdeps<VmUnmap>::operator()(void *pointer, size_t size) {
    if (!pointer || size == 0) return EINVAL;
    if (vi_in_fallback_arena(pointer)) return 0;
    if ((reinterpret_cast<uintptr_t>(pointer) & 4095UL) != 0) return EINVAL;
    return sysdep<AnonFree>(pointer, size);
}

int Sysdeps<VmProtect>::operator()(void *pointer, size_t size, int prot) {
    if (!pointer || size == 0 || (reinterpret_cast<uintptr_t>(pointer) & 4095UL) != 0)
        return EINVAL;
    if (prot & PROT_EXEC) return EACCES;

    size_t len = (size + 4095UL) & ~4095UL;
    if (len < size) return ENOMEM;

    unsigned long vi_prot = 0;
    if (prot & PROT_WRITE) {
        vi_prot = VI_ANON_PROT_READ | VI_ANON_PROT_WRITE;
    } else if (prot & PROT_READ) {
        vi_prot = VI_ANON_PROT_READ;
    }

    uintptr_t base = reinterpret_cast<uintptr_t>(pointer);
    size_t offset = 0;
    while (offset < len) {
        size_t chunk = len - offset;
        if (chunk > VI_ANON_COMMIT_MAX) chunk = VI_ANON_COMMIT_MAX;
        unsigned long ret = (unsigned long)vicell_syscall(
            VI_SYS_ANON_MEMORY, (long)VI_ANON_PROTECT, (long)(base + offset), (long)chunk,
            (long)vi_prot);
        if (ret != 0) return vi_anon_err(ret);
        offset += chunk;
    }
    return 0;
}

// fds 0-2 are terminals (0), so stdio stays line-buffered; others ENOTTY.
int Sysdeps<Isatty>::operator()(int fd) {
    return (fd >= 0 && fd <= 2) ? 0 : ENOTTY;
}

// Cellos Fstat v1 wire record (kernel ViFstatV1, 32 bytes).
struct vi_fstat_v1 {
    uint32_t kind;
    uint32_t access;
    uint64_t size;
    uint64_t reserved[2];
};

static int vi_kernel_fstat(int fd, struct stat *st) {
    struct vi_fstat_v1 wire = {0, 0, 0, {0, 0}};
    long ret = vicell_syscall(VI_SYS_FSTAT, (long)fd, (long)&wire, sizeof(wire), 0);
    if (ret != (long)sizeof(wire)) return EBADF;
    vi_memset(st, 0, sizeof(*st));
    switch (wire.kind) {
    case 1: st->st_mode = S_IFCHR; break;
    case 2: st->st_mode = S_IFREG; break;
    case 3: st->st_mode = S_IFDIR; break;
    default: return EIO;
    }
    st->st_size = (off_t)wire.size;
    return 0;
}

// fstat (fd), stat (path, or AT_FDCWD + path). Kernel files set only st_mode
// and st_size; provider fds report what the provider fills in.
int Sysdeps<Stat>::operator()(fsfd_target target, int fd, const char *path, int, struct stat *st) {
    if (!st) return EINVAL;
    if (target == fsfd_target::fd) return cellos_fd_core_fstat(&vi_fd_registry, fd, st);
    bool by_path = target == fsfd_target::path
                   || (target == fsfd_target::fd_path && fd == AT_FDCWD);
    if (!by_path || !path) return EINVAL;
    int opened = -1;
    if (int err = sysdep<Open>(path, 0, (mode_t)0, &opened)) return err;
    int ret = cellos_fd_core_fstat(&vi_fd_registry, opened, st);
    sysdep<Close>(opened);
    return ret;
}

int Sysdeps<GetCwd>::operator()(char *buffer, size_t size) {
    if (!buffer || size == 0) return EINVAL;
    long n = vicell_syscall(VI_SYS_GETCWD, (long)buffer, (long)size, 0, 0);
    if (n == VI_SYSCALL_ERR || n < 0) return ERANGE;
    if ((size_t)n >= size) return ERANGE;
    buffer[n] = '\0';
    return 0;
}

int Sysdeps<Chdir>::operator()(const char *path) {
    if (!path) return EINVAL;
    long ret = vicell_syscall(VI_SYS_CHDIR, (long)path, (long)vi_strlen(path), 0, 0);
    return ret == VI_SYSCALL_ERR ? ENOENT : 0;
}

int Sysdeps<Rename>::operator()(const char *path, const char *new_path) {
    if (!path || !new_path) return EINVAL;
    long ret = vicell_syscall(VI_SYS_RENAME, (long)path, (long)vi_strlen(path),
                              (long)new_path, (long)vi_strlen(new_path));
    return ret == VI_SYSCALL_ERR ? ENOENT : 0;
}

int Sysdeps<Unlinkat>::operator()(int dirfd, const char *path, int flags) {
    (void)flags;
    if (!path) return EINVAL;
    if (dirfd != AT_FDCWD && path[0] != '/') return EBADF;
    long ret = vicell_syscall(VI_SYS_FILEOP, 0, (long)path, (long)vi_strlen(path), 0);
    return ret == VI_SYSCALL_ERR ? ENOENT : 0;
}

} // namespace mlibc

extern "C" int cellos_fd_provider_register(const char *prefix,
                                           const struct cellos_fd_provider_ops *ops, void *ctx) {
    return cellos_fd_core_register(&mlibc::vi_fd_registry, prefix, ops, ctx);
}
