#![doc = include_str!("../README.md")]

use std::num::NonZeroUsize;
use windows::Win32::Devices::HumanInterfaceDevice::{
    HID_USAGE_GENERIC_KEYBOARD, HID_USAGE_GENERIC_MOUSE, HID_USAGE_PAGE_GENERIC,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::MSG;

#[doc(no_inline)]
pub use windows::core::{Error, Result};

mod packet;
mod sys;

/// A HID usage page and usage ID identifying a class of input devices.
///
/// For a vendor-defined device, use the page and ID of its top-level collection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Usage {
    /// HID usage page, eg. 1 for Generic Desktop.
    pub page: u16,
    /// Usage ID within the page.
    pub id: u16,
}

impl Usage {
    /// All mice, including those reporting absolute positions.
    pub const MOUSE: Self = Self {
        page: HID_USAGE_PAGE_GENERIC,
        id: HID_USAGE_GENERIC_MOUSE,
    };
    /// All keyboards.
    pub const KEYBOARD: Self = Self {
        page: HID_USAGE_PAGE_GENERIC,
        id: HID_USAGE_GENERIC_KEYBOARD,
    };

    /// Send `WM_INPUT` for this usage to `window`, replacing any previous
    /// registration for it in the process. Call again to change the options.
    ///
    /// Registration persists after this call. Only the application should
    /// change it, since other windows in the process may depend on it.
    ///
    /// # Errors
    /// Returns an error for a null window, a zero page or ID, unsupported
    /// options, or if Windows refuses the registration.
    pub fn register(self, window: HWND, options: Options) -> Result<()> {
        sys::register(self, window, options)
    }

    /// Stop receiving raw input for this usage throughout the process.
    ///
    /// This removes the current registration even if another window has
    /// taken over since your call to [`register`](Self::register).
    ///
    /// # Errors
    /// Returns an error for a zero page or ID or if Windows refuses the removal.
    pub fn unregister(self) -> Result<()> {
        sys::unregister(self)
    }
}

/// How Windows should deliver input to a registered window.
///
/// By default the application receives raw input while in the foreground
/// and continues to receive ordinary mouse and keyboard messages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    /// Receive raw input even when the application is in the background
    /// (`RIDEV_INPUTSINK`).
    pub background: bool,
    /// Suppress ordinary messages such as `WM_LBUTTONDOWN` and `WM_KEYDOWN`
    /// for this usage (`RIDEV_NOLEGACY`). Only valid for mice and keyboards.
    pub suppress_legacy: bool,
}

/// The contents of one `WM_INPUT` message. The packet owns any report data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    /// Raw device handle, for telling devices apart while they're connected.
    /// Windows can omit it, eg. for precision touchpads, and can reuse it
    /// after a device is unplugged. Don't close it.
    pub device: Option<NonZeroUsize>,
    /// Whether the application was in the background when the input occurred.
    pub is_background: bool,
    /// The movement, key or reports delivered in this message.
    pub input: Input,
}

/// The data in a [`Packet`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// Mouse movement, button changes and scrolling.
    Mouse(Mouse),
    /// A key press or release.
    Keyboard(Keyboard),
    /// The keyboard couldn't report the combination of keys held down,
    /// eg. because too many keys were pressed at once.
    KeyboardOverrun,
    /// Reports from another human interface device.
    Hid(Hid),
}

/// Relative movement or an absolute position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    /// Distance since the previous report. Windows pointer speed and
    /// acceleration settings don't affect these values.
    Relative {
        /// Horizontal movement, positive to the right.
        x: i32,
        /// Vertical movement, positive downwards.
        y: i32,
    },
    /// Position from 0 to 65,535 on each axis, starting at the top left.
    Absolute {
        /// Horizontal position.
        x: i32,
        /// Vertical position.
        y: i32,
        /// Coordinates cover all monitors when true and the primary monitor otherwise.
        virtual_desktop: bool,
    },
}

/// A physical mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Button {
    /// Left button.
    Left,
    /// Right button.
    Right,
    /// Middle button.
    Middle,
    /// Fourth button, often mapped to Back.
    X1,
    /// Fifth button, often mapped to Forward.
    X2,
}

/// The changes reported by a mouse in one packet.
///
/// A packet can include movement and several button changes. Keep track of
/// held buttons in the application. A missing wheel delta means the packet
/// didn't report that wheel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mouse {
    /// Movement or position reported by the device.
    pub motion: Motion,
    /// Vertical wheel delta, positive away from the user. One notch is
    /// usually 120 units. High-resolution wheels can report smaller deltas.
    pub vertical_wheel: Option<i16>,
    /// Horizontal wheel delta in the same units, positive to the right.
    pub horizontal_wheel: Option<i16>,
    button_flags: u32,
}

impl Mouse {
    /// Was this button pressed in this packet?
    #[must_use]
    pub const fn was_pressed(&self, button: Button) -> bool {
        self.button_flags & button.flags().0 != 0
    }

    /// Was this button released in this packet?
    #[must_use]
    pub const fn was_released(&self, button: Button) -> bool {
        self.button_flags & button.flags().1 != 0
    }
}

/// A keyboard scan code, including its prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScanCode {
    /// A make code with no prefix, eg. `Unprefixed(0x1d)` for left Ctrl.
    Unprefixed(u16),
    /// A make code prefixed by `0xe0`, eg. `E0(0x1d)` for right Ctrl.
    E0(u16),
    /// A make code prefixed by `0xe1`, used by Pause.
    E1(u16),
}

/// A raw keystroke, before translation to text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keyboard {
    /// The physical key. `None` if Windows supplied no scan code, eg. for
    /// some multimedia buttons.
    pub scan_code: Option<ScanCode>,
    /// Windows virtual-key code. A value of `0xff` means the key is unmapped.
    pub virtual_key: u16,
    /// True on release, false on press.
    pub is_release: bool,
    /// Corresponding Windows message, eg. `WM_SYSKEYDOWN`.
    pub message: u32,
}

/// One or more reports of the same size from a single HID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hid {
    report_size: NonZeroUsize,
    data: Vec<u8>,
}

impl Hid {
    /// Iterate over complete reports in delivery order. Each includes the
    /// report ID byte if the device uses report IDs.
    pub fn reports(&self) -> std::slice::ChunksExact<'_, u8> {
        self.data.chunks_exact(self.report_size.get())
    }
}

/// Read one `WM_INPUT` message on the thread that owns its window.
///
/// Call this once with the original message, before fetching another one.
/// Don't dispatch the message afterwards, even on error. In a window
/// procedure, return zero.
///
/// Once Windows accepts the input handle, this calls `DefWindowProcW` for
/// [foreground cleanup](https://learn.microsoft.com/en-us/windows/win32/inputdev/wm-input)
/// even if the packet is malformed.
///
/// # Errors
/// Returns an error for other messages, a window on another thread or an
/// invalid or expired input handle. Malformed packets give `ERROR_INVALID_DATA`
/// and allocation failures give `E_OUTOFMEMORY`.
pub fn read(message: &MSG) -> Result<Packet> {
    sys::read(message)
}
