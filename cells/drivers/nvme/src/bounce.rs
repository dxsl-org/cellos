//! The DMA buffers every I/O command goes through (audit 08 S-11): a one-page
//! buffer for single sectors and a bulk buffer for `OP_READ_GRANT` runs, whose
//! PRP list sits in one page after its data pages.
//!
//! A timed-out command is not aborted: the device may still DMA a late READ into the
//! buffer, or fetch a late WRITE's payload from it. Reusing that buffer for the next
//! request would let the stale transfer overwrite the next result or write the next
//! payload to the old LBA, so a buffer with a command outstanding is retired - kept
//! allocated and authorized for the driver's lifetime, never freed - and a fresh
//! one takes its place.

use crate::dma::AuthorizedDma;
use crate::layout::{self, PAGE_SIZE};
use alloc::vec::Vec;
use ostd::dma::DmaBuf;
use ostd::io::print_fmt;

/// Retired buffers kept before the driver stops serving I/O, and a device that
/// keeps abandoning commands is not one to keep feeding memory.
const QUARANTINE_LIMIT: usize = 16;

pub struct BounceBuffer {
    bdf: u32,
    /// Data pages; a buffer of more than two also holds the PRP list page.
    pages: usize,
    /// `None` once the driver refuses further I/O.
    live: Option<AuthorizedDma<DmaBuf>>,
    /// Buffers a timed-out command may still access; held so they are never freed.
    retired: Vec<AuthorizedDma<DmaBuf>>,
}

impl BounceBuffer {
    /// Allocate and authorize a buffer of `pages` data pages for the device at `bdf`.
    pub fn new(bdf: u32, pages: usize) -> Result<Self, &'static str> {
        Ok(Self {
            bdf,
            pages,
            live: Some(Self::fresh(bdf, pages)?),
            // Reserved up front so retiring a buffer never allocates mid-request.
            retired: Vec::with_capacity(QUARANTINE_LIMIT),
        })
    }

    fn fresh(bdf: u32, pages: usize) -> Result<AuthorizedDma<DmaBuf>, &'static str> {
        let list_pages = usize::from(pages > 2);
        let buf = DmaBuf::alloc(pages + list_pages).ok_or("allocation failed")?;
        let buf = match AuthorizedDma::authorize(buf, |buf| buf.authorize(bdf)) {
            Ok(buf) => buf,
            Err(_) => return Err("authorization failed"),
        };
        // A page-sized transfer from the start must fit one PRP1 page, and the
        // PRP entries name whole pages.
        // Dropped without `free` on refusal (DmaBuf has no Drop): a buffer
        // authorized for the device is never handed back to the allocator.
        if !buf.iova().is_multiple_of(PAGE_SIZE as u64) {
            return Err("iova is not page-aligned");
        }
        if list_pages == 1 {
            let list = layout::bulk_prp_list(buf.iova());
            if pages != layout::BULK_PAGES || !buf.inner().write_bytes(pages * PAGE_SIZE, &list) {
                return Err("PRP list does not fit");
            }
        }
        Ok(buf)
    }

    /// The buffer for the next request; `None` once I/O is refused.
    pub fn page(&self) -> Option<&AuthorizedDma<DmaBuf>> {
        self.live.as_ref()
    }

    /// PRP1 and PRP2 of a transfer of `bytes` from the start of the live buffer,
    /// or `None` when I/O is refused or `bytes` exceeds its data pages.
    pub fn prps(&self, bytes: usize) -> Option<(u64, u64)> {
        let buf = self
            .live
            .as_ref()
            .filter(|_| bytes <= self.pages * PAGE_SIZE)?;
        let list_iova = buf.iova() + (self.pages * PAGE_SIZE) as u64;
        Some(layout::bulk_prps(buf.iova(), bytes, list_iova))
    }

    /// The device may still access the current buffer: retire it and switch to a
    /// fresh one, or refuse further I/O when the limit is reached or none is available.
    pub fn quarantine(&mut self) {
        let Some(old) = self.live.take() else {
            return;
        };
        self.retired.push(old);
        if self.retired.len() >= QUARANTINE_LIMIT {
            let _ = print_fmt(format_args!(
                "[nvme] {} abandoned commands: refusing further I/O\n",
                self.retired.len()
            ));
            return;
        }
        match Self::fresh(self.bdf, self.pages) {
            Ok(buf) => {
                let _ = print_fmt(format_args!(
                    "[nvme] io buffer quarantined after timeout; new iova=0x{:x}\n",
                    buf.iova()
                ));
                self.live = Some(buf);
            }
            Err(why) => {
                let _ = print_fmt(format_args!(
                    "[nvme] replacement io buffer {}: refusing further I/O\n",
                    why
                ));
            }
        }
    }
}
