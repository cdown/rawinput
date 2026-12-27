//! Registration and message validation on a caller-owned window.
#![expect(
    unsafe_code,
    reason = "create a message-only window and inspect Windows registrations"
)]

use rawinput::{Options, Result, Usage};
use windows::Win32::Foundation::{E_INVALIDARG, HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::{
    GetRegisteredRawInputDevices, RAWINPUTDEVICE, RAWINPUTDEVICE_FLAGS, RIDEV_INPUTSINK,
    RIDEV_NOLEGACY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WM_GETTEXT,
    WM_INPUT,
};
use windows::core::w;

struct Window(HWND);

impl Window {
    fn new() -> Result<Self> {
        // SAFETY: STATIC is a system class. Both strings are static and
        // HWND_MESSAGE creates a window on this thread with no visible UI.
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                w!("rawinput"),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }?;
        Ok(Self(window))
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: Window owns this live HWND and stays on its creating thread.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn registration(usage: Usage) -> Option<(HWND, RAWINPUTDEVICE_FLAGS)> {
    let mut devices = [RAWINPUTDEVICE::default(); 8];
    let mut capacity = u32::try_from(devices.len()).unwrap();
    let size = u32::try_from(size_of::<RAWINPUTDEVICE>()).unwrap();
    // SAFETY: capacity is the number of complete writable records in devices.
    // Both outputs stay live throughout the call.
    let count = unsafe {
        GetRegisteredRawInputDevices(Some(devices.as_mut_ptr()), &raw mut capacity, size)
    };
    assert_ne!(
        count,
        u32::MAX,
        "GetRegisteredRawInputDevices failed with {}",
        rawinput::Error::from_thread()
    );
    devices[..usize::try_from(count).unwrap()]
        .iter()
        .find(|device| device.usUsagePage == usage.page && device.usUsage == usage.id)
        .map(|device| (device.hwndTarget, device.dwFlags))
}

#[test]
fn change_and_remove_process_registrations() -> Result<()> {
    let first = Window::new()?;
    let second = Window::new()?;
    let mouse = Usage::MOUSE;
    let hotkeys = Usage {
        page: 0xff31,
        id: 0x76,
    };
    let look = Options {
        suppress_legacy: true,
        ..Options::default()
    };
    let background = Options {
        background: true,
        ..Options::default()
    };
    assert!(registration(mouse).is_none());

    mouse.register(first.0, look)?;
    assert_eq!(registration(mouse), Some((first.0, RIDEV_NOLEGACY)));
    mouse.register(first.0, Options::default())?;
    assert_eq!(
        registration(mouse),
        Some((first.0, RAWINPUTDEVICE_FLAGS(0)))
    );
    mouse.register(second.0, look)?;
    assert_eq!(registration(mouse), Some((second.0, RIDEV_NOLEGACY)));

    hotkeys.register(first.0, background)?;
    assert_eq!(registration(hotkeys), Some((first.0, RIDEV_INPUTSINK)));
    assert!(hotkeys.register(first.0, look).is_err());
    assert_eq!(registration(hotkeys), Some((first.0, RIDEV_INPUTSINK)));
    mouse.unregister()?;
    assert!(registration(mouse).is_none());
    hotkeys.unregister()?;
    assert!(registration(hotkeys).is_none());

    Usage::KEYBOARD.register(second.0, Options::default())?;
    assert_eq!(
        registration(Usage::KEYBOARD),
        Some((second.0, RAWINPUTDEVICE_FLAGS(0)))
    );
    Usage::KEYBOARD.unregister()?;
    assert!(registration(Usage::KEYBOARD).is_none());
    assert!(mouse.register(HWND::default(), look).is_err());
    assert!(
        Usage { page: 1, id: 0 }
            .register(first.0, background)
            .is_err()
    );
    assert!(Usage { page: 0, id: 1 }.unregister().is_err());
    Ok(())
}

#[test]
fn reject_unrelated_messages_and_invalid_handles() -> Result<()> {
    let window = Window::new()?;
    let mut text = [42u16; 8];
    let mut message = MSG {
        hwnd: window.0,
        message: WM_GETTEXT,
        wParam: WPARAM(text.len()),
        lParam: LPARAM(text.as_mut_ptr().expose_provenance().cast_signed()),
        ..MSG::default()
    };
    assert_eq!(rawinput::read(&message).unwrap_err().code(), E_INVALIDARG);
    assert_eq!(text, [42; 8]);

    message.message = WM_INPUT;
    message.lParam = LPARAM(-1);
    for code in [0, 1] {
        message.wParam = WPARAM(code);
        assert!(rawinput::read(&message).is_err());
    }
    for code in [2, usize::MAX] {
        message.wParam = WPARAM(code);
        assert_eq!(rawinput::read(&message).unwrap_err().code(), E_INVALIDARG);
    }
    Ok(())
}

#[test]
fn reject_input_on_the_wrong_thread() -> Result<()> {
    let window = Window::new()?;
    let handle = window.0.0.addr();
    std::thread::spawn(move || {
        let message = MSG {
            hwnd: HWND(std::ptr::without_provenance_mut(handle)),
            message: WM_INPUT,
            lParam: LPARAM(-1),
            ..MSG::default()
        };
        assert_eq!(rawinput::read(&message).unwrap_err().code(), E_INVALIDARG);
    })
    .join()
    .unwrap();
    Ok(())
}
