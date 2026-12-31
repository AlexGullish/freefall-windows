//! The OS seams. Each client implements these for its platform; `fakes`
//! implements them for tests on any OS.

use crate::draw::DrawItem;
use crate::plan::PlannedEvent;
use crate::privacy::{AxNode, CapturePlan, ProcessProbe, TargetBinding, WindowInfo};
use crate::protocol::brain::DrawEvent;
use crate::protocol::{AxElement, DisplayInfo, Mode};

/// One encoded frame.
#[derive(Debug, Clone)]
pub struct Frame {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The process the pixels came from: Some(binding) for a Private-mode
    /// frame built only from that process's windows, None for full screen.
    pub owner: Option<TargetBinding>,
}

pub trait Capture {
    /// Re-read the display layout before bounds are used for a frame
    /// (#748). Default: no-op for backends that already read live
    /// coordinates (X11) or cannot change (portal snapshots). The session
    /// calls this at the top of every capture cycle.
    fn refresh(&mut self) {}
    fn displays(&self) -> Vec<DisplayInfo>;
    /// `[x, y, w, h]` of a display in global points.
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]>;
    /// Top-level windows with their owning process (for Private mode).
    fn windows(&self) -> Vec<WindowInfo>;
    /// On-screen windows of password managers (`privacy::is_password_manager`),
    /// `[x, y, w, h]` in global points: `grab` blacks them out when the plan
    /// lists them. Default: none, for a backend that cannot list windows
    /// (the Wayland portal hands over finished frames).
    fn password_manager_windows(&self) -> Vec<[f64; 4]> {
        Vec::new()
    }
    /// Private mode: password manager windows when only `target_pid`'s own
    /// windows can cover its vaults. Default: same as `password_manager_windows`.
    fn password_manager_windows_for(&self, _target_pid: Option<u32>) -> Vec<[f64; 4]> {
        self.password_manager_windows()
    }
    /// Capture what `plan` allows: its region, masked to `plan.keep` when set,
    /// with `plan.hide` blacked out (`privacy::black_out`) before encoding.
    /// Windows: Windows.Graphics.Capture (per window in Private mode).
    /// Linux: X11 per-window capture, or the ScreenCast portal on Wayland.
    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum AxAction {
    Press,
    Focus,
    Insert(String),
}

pub trait Accessibility {
    /// The bound target's accessibility tree, rects in pixels of the frame
    /// that shows `region` at `frame` size. Reads only that process.
    /// Windows: UI Automation. Linux: AT-SPI.
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String>;
    /// Act on an element without the pointer (invoke, focus, set value).
    /// Returns the `observed.via` value: ax-press, ax-focus, ax-insert, ax-value.
    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String>;
}

/// What a typed text line's read-back told (`observed.verified`, public #3454).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypedCheck {
    /// A fresh read of the target control shows the typed text.
    Verified,
    /// The text went out, but nothing showed that it arrived; the reason is
    /// `observed.unverified` (a short code, never field or typed text).
    Unverified(&'static str),
}

pub trait Input {
    /// `input_backend` in session.create.
    fn name(&self) -> &'static str;
    /// The read-back of the text the last `post` typed: `None` when it typed
    /// none, when the target is a password field (never read), or when this
    /// backend does not read typed text back. Taken once per post.
    fn take_typed_check(&mut self) -> Option<TypedCheck> {
        None
    }
    /// Post events. Background mode delivers to `target` only (no pointer
    /// takeover); drive mode posts system input. Returns `observed.via`.
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String>;
    /// Keys and buttons the agent holds down now (`plan::Held::names`). A
    /// backend that posts system input tracks them, leaves them out of its
    /// "user holds a modifier" check, and lets go of them in `release_all`.
    fn held(&self) -> Vec<String> {
        Vec::new()
    }
    /// Let go of everything the agent holds; returns what was released. The
    /// session calls it on Esc twice, user takeover, a failed post, `release
    /// all` and exit. A backend whose post fails part way through also
    /// releases before returning the error.
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// Let go as a stop does (Esc twice, takeover, a failed post, exit): a
    /// held mouse button first goes back to where it went down
    /// (`Held::let_go_events`), so the control it was dragged onto does not
    /// fire. Backends that hold a button override it.
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_all()
    }
    /// Frame `seq` went out in full-screen Drive mode, where pointer input
    /// goes to whatever window is under the point. A backend that checks
    /// pointer lines against their frame (`check_frame`) remembers the
    /// windows and controls on screen now; it may forget frames before
    /// `oldest_kept`, which the session no longer maps.
    fn frame_sent(&mut self, _seq: u32, _oldest_kept: u32) {}
    /// Full-screen Drive mode, before a pointer line planned on frame `seq`
    /// is posted: `Err("stale_target")` when the window or control under one
    /// of its points is not the one that was there when `seq` went out, or
    /// when that is unknown. Nothing is posted then; the brain waits for a
    /// newer frame and plans again. Default: no check.
    fn check_frame(&mut self, _seq: u32, _events: &[PlannedEvent]) -> Result<(), String> {
        Ok(())
    }
}

/// A change the user made on the drawing layer itself, applied to the
/// session's board before the matching `draw.event` goes to the brain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayChange {
    /// The user cleared every drawing.
    Clear,
    /// The user dismissed the drawing at `index` in the last snapshot (or
    /// named `name`).
    Dismiss { name: Option<String>, index: usize },
    /// The user erased every drawing that followed `window`.
    DismissWindow { window: u64 },
    /// The user paused (`true`) or resumed (`false`) drawing.
    Paused(bool),
}

/// The drawing layer on the user's screen (`x-draw`): shapes, ink and the
/// answer card, never posting input. A client without one leaves
/// `Backends::overlay` as `None` and does not advertise the `draw` capability.
pub trait Overlay {
    /// Whether drawings are let into captured frames (`draw.visible`). A
    /// click-through layer is normally not captured, so false unless the
    /// backend composites it into frames on purpose.
    fn visible_in_frames(&self) -> bool {
        false
    }
    /// The user turned drawing off: new lines are refused with `draw_paused`.
    fn paused(&self) -> bool {
        false
    }
    /// The pointer in global points, for a free `answer` card. None: the
    /// client falls back to the frame's centre.
    fn pointer(&self) -> Option<(f64, f64)> {
        None
    }
    /// Render this snapshot of the drawings (called after every change).
    fn sync(&mut self, _items: &[DrawItem]) {}
    /// What the user did on the layer since the last call (`draw.event`).
    fn take_events(&mut self) -> Vec<DrawEvent> {
        Vec::new()
    }
    /// Board changes matching those events, applied before the session
    /// re-syncs the layer (the user erased, dismissed or paused on it).
    fn take_changes(&mut self) -> Vec<OverlayChange> {
        Vec::new()
    }
}

/// Every OS seam a client needs, boxed so the session is OS-neutral.
pub struct Backends {
    pub capture: Box<dyn Capture>,
    pub ax: Box<dyn Accessibility>,
    pub input: Box<dyn Input>,
    pub probe: Box<dyn ProcessProbe>,
    /// The drawing layer; None when the client has none.
    pub overlay: Option<Box<dyn Overlay>>,
}
