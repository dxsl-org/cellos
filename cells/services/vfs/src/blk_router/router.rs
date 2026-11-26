//! Per-device router state and provider resolution over an abstract [`BlockSys`].
//!
//! Each device entry is the VFS view of one kernel route slot (syscall 432):
//! its key, its name and the provider requests currently go to. A device found
//! through 432 never uses the kernel block path; only [`DeviceRef::Kernel`] does.

use abi::block_route::{DeviceKey, ViBlockRouteV1};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::discovery::device_name;
use super::read_grant::ReadGrant;
use super::{BlockSys, Call, DeviceRef, BLOCK_REPLY_TICKS, STALL_RETRY_TICKS};

/// A live provider as named by a route record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Provider {
    pub tid: usize,
    pub cell: u64,
    pub generation: u64,
}

impl Provider {
    /// The live provider of `record`, if the record still carries `key`.
    fn of(record: &ViBlockRouteV1, key: DeviceKey) -> Option<Self> {
        let (tid, cell, generation) = record.provider().filter(|_| record.device() == key)?;
        Some(Self {
            tid: tid as usize,
            cell,
            generation,
        })
    }
}

pub struct Device {
    pub route: u32,
    pub key: DeviceKey,
    pub name: String,
    /// Provider requests go to; `None` until (re)resolved through 432.
    cached: Option<Provider>,
    /// Provider last reported in the log.
    announced: Option<Provider>,
    /// Provider tid that let a request run out its bound, and when. Requests
    /// are refused at once until the route names another provider or
    /// [`STALL_RETRY_TICKS`] pass, so a frozen driver costs one bound per
    /// window, not one per request or retry.
    stalled: Option<(usize, u64)>,
    /// The Grant multi-sector reads land in; allocated on the first one.
    pub(super) read_grant: Option<ReadGrant>,
}

impl Device {
    /// Provider requests currently go to.
    #[cfg(test)]
    pub fn provider(&self) -> Option<Provider> {
        self.cached
    }

    /// The provider a fresh 432 names for this device's slot.
    fn lookup(&self, sys: &mut impl BlockSys) -> Option<Provider> {
        sys.lookup_route(self.route)
            .and_then(|r| Provider::of(&r, self.key))
    }
}

/// Where one request goes: the kernel, `(device index, provider tid)`, or nowhere.
pub(super) enum Target {
    Kernel,
    Provider(usize, usize),
    Refused,
}

/// One request/reply exchange: refused (nothing reached the provider), the
/// provider died after accepting, the bound ran out, or replied with a length.
pub(super) enum Exchange {
    Refused,
    Missing,
    Stalled { dispatched: bool },
    Replied(usize),
}

pub struct Router {
    devices: Vec<Device>,
}

impl Router {
    pub const fn new() -> Self {
        Self {
            devices: Vec::new(),
        }
    }

    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    pub(super) fn device_mut(&mut self, i: usize) -> &mut Device {
        &mut self.devices[i]
    }

    /// Append the device of route slot `route`, resolved to the provider `record` names.
    pub fn add(&mut self, route: u32, record: &ViBlockRouteV1) -> DeviceRef {
        let key = record.device();
        let provider = Provider::of(record, key);
        self.devices.push(Device {
            route,
            key,
            name: device_name(key),
            cached: provider,
            announced: provider,
            stalled: None,
            read_grant: None,
        });
        DeviceRef::Device((self.devices.len() - 1) as u8)
    }

    pub fn name(&self, dev: DeviceRef) -> &str {
        match dev {
            DeviceRef::Kernel => "kernel",
            DeviceRef::Device(i) => self
                .devices
                .get(usize::from(i))
                .map_or("unknown", |d| d.name.as_str()),
        }
    }

    pub(super) fn target(&mut self, sys: &mut impl BlockSys, dev: DeviceRef) -> Target {
        let DeviceRef::Device(i) = dev else {
            return Target::Kernel;
        };
        let i = usize::from(i);
        let Some(device) = self.devices.get_mut(i) else {
            sys.log(&format!(
                "[blk-router] device {i}: not in the device table; not issued"
            ));
            return Target::Refused;
        };
        if let Some((stalled, since)) = device.stalled {
            match device.lookup(sys) {
                Some(provider) if provider.tid != stalled => device.cached = None,
                // The same provider: one probe per window.
                Some(_) if sys.now_ticks().wrapping_sub(since) >= STALL_RETRY_TICKS => {}
                _ => return Target::Refused,
            }
            device.stalled = None;
        }
        if let Some(provider) = device.cached {
            return Target::Provider(i, provider.tid);
        }
        let Some(provider) = device.lookup(sys) else {
            sys.log(&format!(
                "[blk-router] {}: no live provider; not issued",
                device.name
            ));
            return Target::Refused;
        };
        device.cached = Some(provider);
        if device.announced != Some(provider) {
            device.announced = Some(provider);
            sys.log(&format!(
                "[vfs] block device {} provider tid={} cell={} gen={}",
                device.name, provider.tid, provider.cell, provider.generation
            ));
        }
        Target::Provider(i, provider.tid)
    }

    /// Drop device `i`'s cached provider if it is still `tid`, so the next
    /// request re-resolves the route instead of addressing a dead provider.
    fn forget(&mut self, i: usize, tid: usize) {
        let device = &mut self.devices[i];
        if device.cached.is_some_and(|p| p.tid == tid) {
            device.cached = None;
        }
    }

    /// One bounded exchange with device `i`'s provider `tid`. A refusal or a
    /// death drops the cached provider so the next request re-resolves the
    /// route; an expired bound stalls the device instead (see `Device::stalled`).
    pub(super) fn exchange(
        &mut self,
        sys: &mut impl BlockSys,
        i: usize,
        tid: usize,
        req: &[u8],
        reply: &mut [u8],
    ) -> Exchange {
        match sys.call(tid, req, reply) {
            Call::Replied(len) => Exchange::Replied(len),
            Call::Refused => {
                self.forget(i, tid);
                Exchange::Refused
            }
            Call::PeerGone => {
                self.forget(i, tid);
                Exchange::Missing
            }
            Call::Expired { dispatched } => {
                let now = sys.now_ticks();
                let device = &mut self.devices[i];
                device.stalled = Some((tid, now));
                sys.log(&format!(
                    "[blk-router] {}: driver tid={tid} did not reply within {BLOCK_REPLY_TICKS} ticks; device stalled",
                    device.name
                ));
                Exchange::Stalled { dispatched }
            }
        }
    }
}
