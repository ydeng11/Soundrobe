//! State only the desktop app keeps. The rest is in `soundrobe_lib::state`.

pub mod assistant;
pub mod assistant_task;
pub mod events;
pub mod quit_guard;
pub mod updater;
/// `~/.soundrobe/window-state.json` persistence and off-screen recovery.
pub mod window_state;
