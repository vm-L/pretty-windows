//! Reusable style-harmonized floating window primitives (surfaces, tooltips, dialogs).

pub mod layout;
#[cfg(windows)]
mod dialogs;
#[cfg(windows)]
mod surface;
#[cfg(windows)]
mod tooltip;

#[cfg(windows)]
#[allow(unused_imports)]
pub use dialogs::{ConfirmDialog, HotkeyRecorderPopup, InfoCard};
#[cfg(windows)]
#[allow(unused_imports)]
pub use surface::{
    draw_floating_button, draw_floating_close_button, monitor_work_and_dpi_at_cursor,
    monitor_work_and_dpi_at_point, FloatingRenderCtx, FloatingSurface,
};
#[cfg(windows)]
#[allow(unused_imports)]
pub use tooltip::FloatingTooltip;
