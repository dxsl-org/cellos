//! Managed-surface lifecycle requests, Grant replacement, and cleanup.

use display_proto::{
    compositor_ops, AppearancePalette, PointerImage, SetAppearance, SetIcon, SetPointerImage,
    SetTitle, SurfaceStateRequest, WindowConfigure,
};
use types::{ViError, ViResult};

use crate::syscall::{sys_grant_register, sys_grant_share, sys_grant_slice};

use super::ipc::{self, AttachGrantResult};
use super::surface::ViSurface;

impl ViSurface {
    /// Set this surface's UTF-8 `title` for compositor-owned decoration.
    ///
    /// # Errors
    /// Returns `InvalidInput` when `title` exceeds the protocol bound and `IO`
    /// when the request cannot be sent.
    pub fn set_title(&self, title: &str) -> ViResult<()> {
        let request = SetTitle::new(self.cap, title).map_err(|_| ViError::InvalidInput)?;
        let frame = request.encode().map_err(|_| ViError::InvalidInput)?;
        ipc::send_lifecycle_request(self.comp_tid, &frame)
    }

    /// Ask the compositor to draw its chrome (Cell Tabs, frames, panel
    /// shadows) in `palette`. Honoured only for a Panel surface, i.e. from the
    /// system shell; `revision` must grow across calls from one shell.
    ///
    /// # Errors
    /// Returns `IO` when the request cannot be sent.
    pub fn set_appearance(&self, palette: AppearancePalette, revision: u32) -> ViResult<()> {
        let frame = SetAppearance::new(self.cap, palette, revision).encode();
        ipc::send_lifecycle_request(self.comp_tid, &frame)
    }

    /// Show icon `icon` on this surface's Cell Tab: a `lipos_raster::icons::LineIcon`
    /// wire value (`LineIcon::Folder as u8`); the compositor refuses unknown ones.
    ///
    /// # Errors
    /// Returns `IO` when the request cannot be sent.
    pub fn set_icon(&self, icon: u8) -> ViResult<()> {
        let frame = SetIcon {
            icon,
            cap: self.cap,
        }
        .encode();
        ipc::send_lifecycle_request(self.comp_tid, &frame)
    }

    /// Set what the pointer looks like over this surface's content. An image
    /// is read from `grant` (a Grant this task registered and shared with the
    /// compositor) when the compositor receives the request.
    ///
    /// # Errors
    /// Returns `IO` when the request cannot be sent.
    pub fn set_pointer_image(&self, image: PointerImage) -> ViResult<()> {
        let frame = SetPointerImage {
            cap: self.cap,
            image,
        }
        .encode();
        ipc::send_lifecycle_request(self.comp_tid, &frame)
    }

    /// Request compositor minimization of this managed surface.
    ///
    /// # Errors
    /// Returns `IO` when the request cannot be sent.
    pub fn minimize(&self) -> ViResult<()> {
        self.request_state(compositor_ops::MINIMIZE)
    }

    /// Request compositor maximization of this managed surface.
    ///
    /// # Errors
    /// Returns `IO` when the request cannot be sent.
    pub fn maximize(&self) -> ViResult<()> {
        self.request_state(compositor_ops::MAXIMIZE)
    }

    /// Request restoration from the current managed minimized or maximized state.
    ///
    /// # Errors
    /// Returns `IO` when the request cannot be sent.
    pub fn restore(&self) -> ViResult<()> {
        self.request_state(compositor_ops::RESTORE)
    }

    /// Acknowledge the compositor's nonzero configuration `serial`.
    ///
    /// # Errors
    /// Returns `IO` when the acknowledgement cannot be sent or is rejected.
    pub fn acknowledge_configure(&self, serial: u32) -> ViResult<()> {
        ipc::configure_ack(self.comp_tid, self.cap, serial)
    }

    /// Apply `configure` by staging a replacement Grant and acknowledging its serial.
    ///
    /// On successful acknowledgement this swaps the local dimensions and pixels.
    /// An explicit attachment rejection releases the new Grant; an ambiguous IPC
    /// failure retains it for `Drop` so the compositor never reads freed pages.
    ///
    /// # Errors
    /// Returns `InvalidArgument` for a mismatched cap, invalid geometry/serial,
    /// or unresolved staged/retired Grant; `OutOfMemory` when registration fails;
    /// and `IO` for mapping or compositor transaction failures.
    pub fn apply_configure(&mut self, configure: WindowConfigure) -> ViResult<()> {
        if configure.cap != self.cap
            || configure.serial == 0
            || configure.rect.w == 0
            || configure.rect.h == 0
            || self.staged_reg_id.is_some()
            || self.retired_reg_id.is_some()
        {
            return Err(ViError::InvalidArgument);
        }
        let new_size = ipc::surface_byte_len(configure.rect.w, configure.rect.h, self.fmt)?;
        let new_reg_id = sys_grant_register(new_size).ok_or(ViError::OutOfMemory)?;
        sys_grant_share(new_reg_id, self.comp_tid, 0 /* ReadOnly */);
        let new_ptr = match sys_grant_slice(new_reg_id) {
            Some(pointer) => pointer,
            None => {
                ipc::release_grant(new_reg_id);
                return Err(ViError::IO);
            }
        };
        // An uncertain transport result retains the new Grant until Drop.
        self.staged_reg_id = Some(new_reg_id);
        match ipc::stage_grant(
            self.comp_tid,
            self.cap,
            new_reg_id,
            configure.rect.w,
            configure.rect.h,
            self.fmt,
        ) {
            AttachGrantResult::Attached => {}
            AttachGrantResult::Rejected => {
                self.staged_reg_id = None;
                ipc::release_grant(new_reg_id);
                return Err(ViError::IO);
            }
            AttachGrantResult::AmbiguousFailure => return Err(ViError::IO),
        }
        if ipc::configure_ack(self.comp_tid, self.cap, configure.serial).is_err() {
            if ipc::detach_grant(self.comp_tid, self.cap, ipc::COMPOSITOR_CALL_TICKS).is_ok() {
                self.staged_reg_id = None;
                ipc::release_grant(new_reg_id);
            }
            return Err(ViError::IO);
        }

        let old_reg_id = self.reg_id;
        self.reg_id = new_reg_id;
        self.retired_reg_id = Some(old_reg_id);
        self.ptr = new_ptr;
        self.staged_reg_id = None;
        self.width = configure.rect.w;
        self.height = configure.rect.h;
        self.detach_retired_grant();
        Ok(())
    }

    /// Respond to close-request `serial`; `accept` selects acceptance or rejection.
    ///
    /// # Errors
    /// Returns `InvalidInput` for an invalid wire frame and `IO` when delivery fails.
    pub fn respond_close(&self, serial: u32, accept: bool) -> ViResult<()> {
        let frame = display_proto::CloseResponse::new(self.cap, serial, accept)
            .encode()
            .map_err(|_| ViError::InvalidInput)?;
        ipc::send_lifecycle_request(self.comp_tid, &frame)
    }

    fn request_state(&self, opcode: u8) -> ViResult<()> {
        let request =
            SurfaceStateRequest::new(self.cap, opcode).map_err(|_| ViError::InvalidInput)?;
        let frame = request.encode().map_err(|_| ViError::InvalidInput)?;
        ipc::send_lifecycle_request(self.comp_tid, &frame)
    }

    fn detach_retired_grant(&mut self) {
        let Some(reg_id) = self.retired_reg_id else {
            return;
        };
        if ipc::detach_replaced_grant(self.comp_tid, self.cap, reg_id).is_ok() {
            // A lease the compositor took for its last blit of this Grant ends
            // at its next receive; the detach reply usually already ended it.
            ipc::release_grant(reg_id);
            self.retired_reg_id = None;
        }
    }

    /// Destroy this surface now; equivalent to consuming it through `Drop`.
    pub fn destroy(self) {
        drop(self);
    }
}

/// Teardown is two bounded compositor requests, at most
/// `2 * TEARDOWN_CALL_TICKS` against a stalled compositor and immediate
/// against a dead one. A failed request leaves the surface for the compositor
/// to reclaim when this task exits.
impl Drop for ViSurface {
    fn drop(&mut self) {
        let _ = ipc::detach_grant(self.comp_tid, self.cap, ipc::TEARDOWN_CALL_TICKS);
        let _ = ipc::destroy_surface(self.comp_tid, self.cap, ipc::TEARDOWN_CALL_TICKS);
        ipc::release_grant(self.reg_id);
        if let Some(reg_id) = self.staged_reg_id {
            ipc::release_grant(reg_id);
        }
        if let Some(reg_id) = self.retired_reg_id {
            ipc::release_grant(reg_id);
        }
    }
}
