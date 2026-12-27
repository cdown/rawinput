#![expect(
    unsafe_code,
    reason = "Raw input registration, packet reads and foreground cleanup"
)]

use windows::Win32::Foundation::{E_INVALIDARG, E_OUTOFMEMORY, ERROR_INVALID_DATA, HWND, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTDEVICE_FLAGS, RAWINPUTHEADER,
    RID_INPUT, RIDEV_INPUTSINK, RIDEV_NOLEGACY, RIDEV_REMOVE, RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetWindowThreadProcessId, MSG, WM_INPUT,
};

use crate::{Error, Options, Packet, Result, Usage, packet};

pub(super) fn register(usage: Usage, window: HWND, options: Options) -> Result<()> {
    if window.0.is_null() {
        return Err(Error::new(E_INVALIDARG, "missing target window"));
    }
    let mut flags = RAWINPUTDEVICE_FLAGS::default();
    if options.background {
        flags |= RIDEV_INPUTSINK;
    }
    if options.suppress_legacy {
        // For other usages the same bits mean PAGEONLY | EXCLUDE.
        if !matches!(usage, Usage::MOUSE | Usage::KEYBOARD) {
            return Err(Error::new(
                E_INVALIDARG,
                "only mice and keyboards have legacy messages",
            ));
        }
        flags |= RIDEV_NOLEGACY;
    }
    update(usage, window, flags)
}

pub(super) fn unregister(usage: Usage) -> Result<()> {
    update(usage, HWND::default(), RIDEV_REMOVE)
}

fn update(usage: Usage, window: HWND, flags: RAWINPUTDEVICE_FLAGS) -> Result<()> {
    if usage.page == 0 || usage.id == 0 {
        return Err(Error::new(E_INVALIDARG, "missing HID usage page or ID"));
    }
    let device = RAWINPUTDEVICE {
        usUsagePage: usage.page,
        usUsage: usage.id,
        dwFlags: flags,
        hwndTarget: window,
    };
    let size =
        u32::try_from(size_of::<RAWINPUTDEVICE>()).expect("BUG: RAWINPUTDEVICE exceeds a DWORD");
    // SAFETY: Windows copies the one complete device record and validates
    // the target handle. Removal requires a null target.
    unsafe { RegisterRawInputDevices(&[device], size) }
}

pub(super) fn read(message: &MSG) -> Result<Packet> {
    if message.message != WM_INPUT {
        return Err(Error::new(E_INVALIDARG, "expected WM_INPUT"));
    }
    // SAFETY: Windows validates the handle. No process ID output is requested.
    let owner = unsafe { GetWindowThreadProcessId(message.hwnd, None) };
    // SAFETY: The call takes no arguments and returns a numeric ID.
    if owner != unsafe { GetCurrentThreadId() } {
        return Err(Error::new(
            E_INVALIDARG,
            "the window must belong to this thread",
        ));
    }

    let handle = HRAWINPUT(std::ptr::with_exposed_provenance_mut(
        message.lParam.0.cast_unsigned(),
    ));
    receive(
        message.wParam,
        |buffer| get(handle, buffer),
        || {
            // SAFETY: The window belongs to this thread. receive only calls
            // this for foreground WM_INPUT after Windows accepts the handle.
            unsafe { DefWindowProcW(message.hwnd, WM_INPUT, message.wParam, message.lParam) };
        },
    )
}

fn buffer_size(nr_words: usize) -> Result<u32> {
    nr_words
        .checked_mul(size_of::<u32>())
        .and_then(|bytes| u32::try_from(bytes).ok())
        .ok_or_else(|| Error::from_hresult(E_OUTOFMEMORY))
}

// An empty buffer asks for the size. Otherwise return the number of bytes copied.
fn get(handle: HRAWINPUT, words: &mut [u32]) -> Result<usize> {
    let mut size = buffer_size(words.len())?;
    let header =
        u32::try_from(size_of::<RAWINPUTHEADER>()).expect("BUG: RAWINPUTHEADER exceeds a DWORD");
    let buffer = (!words.is_empty()).then(|| words.as_mut_ptr().cast());
    // SAFETY: Windows checks the input handle. The buffer is either null
    // or DWORD-aligned with room for size bytes. Both outputs stay live.
    let read = unsafe { GetRawInputData(handle, RID_INPUT, buffer, &raw mut size, header) };
    if read == u32::MAX {
        return Err(Error::from_thread());
    }
    let bytes = if words.is_empty() { size } else { read };
    usize::try_from(bytes).map_err(|_| Error::from_hresult(E_OUTOFMEMORY))
}

fn receive(
    wparam: WPARAM,
    mut read: impl FnMut(&mut [u32]) -> Result<usize>,
    cleanup: impl FnOnce(),
) -> Result<Packet> {
    let background = packet::is_background(wparam.0)
        .ok_or_else(|| Error::new(E_INVALIDARG, "unknown WM_INPUT code"))?;

    // GetRawInputData uses the caller's layout even under WOW64. A single
    // RAWINPUT holds every mouse or keyboard packet and many HID packets.
    let mut words = [0u32; size_of::<RAWINPUT>() / size_of::<u32>()];
    let result = match read(&mut words) {
        Ok(len) => decode(&words, len),
        Err(error) => {
            // A successful size query distinguishes a large packet, which
            // still needs foreground cleanup, from an invalid input handle.
            let size = read(&mut [])?;
            if size > size_of_val(&words) {
                read_large(size, read)
            } else {
                Err(error)
            }
        }
    };
    if !background {
        cleanup();
    }
    result
}

fn read_large(size: usize, read: impl FnOnce(&mut [u32]) -> Result<usize>) -> Result<Packet> {
    let nr_words = size.div_ceil(size_of::<u32>());
    // The buffer size passed to GetRawInputData must still fit in a DWORD
    // after rounding up to a whole number of words.
    buffer_size(nr_words)?;
    let mut words = Vec::new();
    words
        .try_reserve_exact(nr_words)
        .map_err(|_| Error::from_hresult(E_OUTOFMEMORY))?;
    words.resize(nr_words, 0);
    let len = read(&mut words)?;
    decode(&words, len)
}

fn decode(words: &[u32], len: usize) -> Result<Packet> {
    if len > size_of_val(words) {
        return Err(Error::from_hresult(ERROR_INVALID_DATA.to_hresult()));
    }
    // SAFETY: len lies within the initialised, padding-free u32 slice.
    // The shared borrow prevents reuse of the storage while parsing.
    let bytes = unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), len) };
    packet::parse(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Input;
    use std::mem::offset_of;
    use windows::Win32::Foundation::E_FAIL;
    use windows::Win32::UI::Input::{RAWHID, RIM_TYPEHID};

    #[test]
    fn cleanup_uses_only_the_input_code() {
        for code in [0, 1] {
            let mut cleaned = false;
            let packet = receive(
                WPARAM((usize::MAX & !0xff) | code),
                |words| {
                    words[offset_of!(RAWINPUTHEADER, dwSize) / size_of::<u32>()] =
                        u32::try_from(size_of_val(words)).unwrap();
                    let wparam = offset_of!(RAWINPUTHEADER, wParam) / size_of::<u32>();
                    words[wparam] = u32::try_from(code).unwrap();
                    Ok(size_of_val(words))
                },
                || cleaned = true,
            )
            .unwrap();
            assert_eq!(packet.is_background, code == 1);
            assert_eq!(cleaned, code == 0);
        }
        let err = receive(
            WPARAM(2),
            |_| panic!("read with invalid input code"),
            || panic!("cleanup with invalid input code"),
        )
        .unwrap_err();
        assert_eq!(err.code(), E_INVALIDARG);
    }

    #[test]
    fn cleanup_requires_a_valid_foreground_handle() {
        for code in [0, 1] {
            for copied in [0, size_of::<RAWINPUT>(), usize::MAX] {
                let mut cleaned = false;
                let result = receive(WPARAM(code), |_| Ok(copied), || cleaned = true);
                assert!(result.is_err());
                assert_eq!(cleaned, code == 0);
            }
        }
        let invalid = receive(
            WPARAM(0),
            |_| Err(Error::from_hresult(E_FAIL)),
            || panic!("cleanup with invalid input handle"),
        );
        assert!(invalid.is_err());
    }

    #[test]
    fn cleanup_after_failed_retry() {
        let mut cleaned = false;
        let result = receive(
            WPARAM(0),
            |buffer| {
                if buffer.is_empty() {
                    Ok(100)
                } else {
                    Err(Error::from_hresult(E_FAIL))
                }
            },
            || cleaned = true,
        );
        assert!(result.is_err());
        assert!(cleaned);
    }

    #[test]
    fn cleanup_after_size_overflow() {
        let mut cleaned = false;
        let err = receive(
            WPARAM(0),
            |buffer| {
                if buffer.is_empty() {
                    Ok(usize::MAX)
                } else {
                    Err(Error::from_hresult(E_FAIL))
                }
            },
            || cleaned = true,
        )
        .unwrap_err();
        assert_eq!(err.code(), E_OUTOFMEMORY);
        assert!(cleaned);
    }

    #[test]
    fn hid_retry_includes_partial_word() {
        let header = size_of::<RAWINPUTHEADER>() / size_of::<u32>();
        let bytes = size_of::<RAWINPUTHEADER>() + offset_of!(RAWHID, bRawData) + 3 * 21;
        let mut requests = Vec::new();
        let mut cleaned = false;
        let packet = receive(
            WPARAM(0),
            |words| {
                requests.push(size_of_val(words));
                if words.is_empty() {
                    return Ok(bytes);
                }
                if size_of_val(words) < bytes {
                    return Err(Error::from_hresult(E_FAIL));
                }
                words[0] = RIM_TYPEHID.0;
                words[offset_of!(RAWINPUTHEADER, dwSize) / size_of::<u32>()] =
                    u32::try_from(bytes).unwrap();
                words[header] = 21;
                words[header + 1] = 3;
                *words.last_mut().unwrap() = u32::from_le_bytes([0, 0, 42, 99]);
                Ok(bytes)
            },
            || cleaned = true,
        )
        .unwrap();
        assert!(cleaned);
        assert_eq!(requests, [size_of::<RAWINPUT>(), 0, bytes + 1]);
        let Input::Hid(hid) = packet.input else {
            panic!("expected HID reports, got {:?}", packet.input);
        };
        assert_eq!(hid.reports().len(), 3);
        assert_eq!(hid.reports().next_back().unwrap().last(), Some(&42));
    }
}
