//! Authenticated display IPC dispatch and owner-exit cleanup.

mod clipboard;
mod grant;
mod pointer;
mod surface;
mod view;
mod view_frame;
mod window;
use abi::syscall::service;
use display_proto::compositor::{OWNER_EXITED_LEN, OWNER_EXITED_RELAY};
use display_proto::Rect;
use ostd::service::provider_tid;
use ostd::syscall::sys_grant_unregister;

use crate::appearance::Appearance;
use crate::input_handler::InputState;
use crate::surface_table::SurfaceTable;
use crate::z_order::ZOrder;

pub(crate) struct MessageContext<'a> {
    pub(crate) screen_w: u32,
    pub(crate) screen_h: u32,
    pub(crate) input: &'a mut InputState,
    pub(crate) table: &'a mut SurfaceTable,
    pub(crate) frames: &'a mut crate::surface_table::FrameRegistry,
    pub(crate) z_order: &'a mut ZOrder,
    pub(crate) pending_dirty: &'a mut Option<Rect>,
    pub(crate) appearance: &'a mut Appearance,
    pub(crate) clipboard: &'a mut crate::clipboard::Clipboard,
}

/// Dispatch one IPC message from a consumer cell or the supervisor.
pub(crate) fn handle_message(buf: &[u8; 512], sender: usize, context: MessageContext<'_>) {
    let MessageContext {
        screen_w,
        screen_h,
        input,
        table,
        frames,
        z_order,
        pending_dirty,
        appearance,
        clipboard,
    } = context;
    if buf.is_empty() {
        return;
    }
    if buf[0] == OWNER_EXITED_RELAY && sender == provider_tid(service::SUPERVISOR).unwrap_or(0) {
        let dead_tid = usize::from_le_bytes(
            buf[1..OWNER_EXITED_LEN]
                .try_into()
                .unwrap_or([0; core::mem::size_of::<usize>()]),
        );
        cleanup_owner(dead_tid, input, table, frames, z_order, pending_dirty);
        return;
    }

    #[allow(deprecated)] // WRITE_PIXELS kept for legacy clients; new code uses ATTACH_GRANT
    match buf[0] {
        display_proto::compositor_ops::CREATE_SURFACE
        | display_proto::compositor_ops::WRITE_PIXELS
        | display_proto::compositor_ops::DAMAGE_SURFACE
        | display_proto::compositor_ops::MOVE_SURFACE
        | display_proto::compositor_ops::RAISE_SURFACE
        | display_proto::compositor_ops::DESTROY_SURFACE => {
            surface::handle(buf, sender, input, table, frames, z_order, pending_dirty)
        }
        display_proto::compositor_ops::SET_TITLE
        | display_proto::compositor_ops::SET_ICON
        | display_proto::compositor_ops::CONFIGURE_ACK
        | display_proto::compositor_ops::CLOSE_RESPONSE
        | display_proto::compositor_ops::MINIMIZE
        | display_proto::compositor_ops::MAXIMIZE
        | display_proto::compositor_ops::RESTORE => window::handle(
            buf,
            sender,
            MessageContext {
                screen_w,
                screen_h,
                input,
                table,
                frames,
                z_order,
                pending_dirty,
                appearance,
                clipboard,
            },
        ),
        display_proto::compositor_ops::ATTACH_GRANT
        | display_proto::compositor_ops::DETACH_REPLACED_GRANT
        | display_proto::compositor_ops::DAMAGE_NOTIFY
        | display_proto::compositor_ops::DETACH_GRANT
        | display_proto::compositor_ops::GET_SCREEN_SIZE => {
            grant::handle(buf, sender, table, frames, appearance, (screen_w, screen_h))
        }
        display_proto::compositor_ops::CREATE_VIEW
        | display_proto::compositor_ops::DESTROY_VIEW
        | display_proto::compositor_ops::SELECT_VIEW
        | display_proto::compositor_ops::GROUP_VIEW
        | display_proto::compositor_ops::DETACH_VIEW
        | display_proto::compositor_ops::SNAP_FRAME
        | display_proto::compositor_ops::TOGGLE_FULLSCREEN => view::handle(
            buf,
            sender,
            MessageContext {
                screen_w,
                screen_h,
                input,
                table,
                frames,
                z_order,
                pending_dirty,
                appearance,
                clipboard,
            },
        ),
        display_proto::compositor_ops::SET_APPEARANCE => {
            let frame = &buf[..display_proto::SET_APPEARANCE_WIRE_SIZE];
            let changed = display_proto::SetAppearance::decode(frame)
                .is_ok_and(|request| appearance.apply(&request, sender, table));
            if changed {
                // Every frame and panel shadow on screen changes colour, and
                // every client toolkit repaints in the new palette.
                *pending_dirty = Some(Rect {
                    x: 0,
                    y: 0,
                    w: screen_w,
                    h: screen_h,
                });
                appearance.broadcast(table);
            }
        }
        display_proto::compositor_ops::CLIPBOARD_SET
        | display_proto::compositor_ops::CLIPBOARD_GET => {
            clipboard::handle(buf, sender, input.keyboard_focus(), table, clipboard)
        }
        display_proto::compositor_ops::SET_POINTER_IMAGE => {
            pointer::set_pointer_image(buf, sender, table)
        }
        _ => {}
    }
}

/// Remove every surface, view and registered-grant frame created by `dead_tid`
/// and queue the freed screen area for repaint. Returns how many surfaces were
/// removed. Idempotent: a tid with nothing left removes nothing.
pub(crate) fn cleanup_owner(
    dead_tid: usize,
    input: &mut InputState,
    table: &mut SurfaceTable,
    frames: &mut crate::surface_table::FrameRegistry,
    z_order: &mut ZOrder,
    pending_dirty: &mut Option<Rect>,
) -> usize {
    let mut removed = 0;
    for cap in table.caps_owned_by(dead_tid) {
        let Some(surface) = table.get(cap) else {
            continue;
        };
        let freed_rect = crate::window_decoration::bounds(surface.screen_rect());
        let grant_ids = surface.grant_ids();
        // A tab of the dead app that another app's stack showed gives way to
        // the tab beside it.
        if let Some(area) = crate::stacking::forget(frames, table, z_order, cap) {
            *pending_dirty = Some(pending_dirty.map_or(area, |acc| acc.union(&area)));
        }
        input.remove_surface(cap);
        z_order.remove(cap);
        let _ = table.remove(cap);
        removed += 1;
        for index in 0..grant_ids.len() {
            let Some(reg_id) = grant_ids[index] else {
                continue;
            };
            if !grant_ids[..index].contains(&Some(reg_id)) {
                let _ = sys_grant_unregister(reg_id);
            }
        }
        *pending_dirty = Some(match pending_dirty.take() {
            Some(acc) => acc.union(&freed_rect),
            None => freed_rect,
        });
    }
    // Views whose surface is already gone.
    frames.cleanup_owner(dead_tid);
    removed
}
