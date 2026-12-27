use std::mem::offset_of;
use std::num::NonZeroUsize;
use windows::Win32::Devices::HumanInterfaceDevice::KEYBOARD_OVERRUN_MAKE_CODE;
use windows::Win32::Foundation::{E_OUTOFMEMORY, ERROR_INVALID_DATA};
use windows::Win32::UI::Input::{
    MOUSE_MOVE_ABSOLUTE, MOUSE_VIRTUAL_DESKTOP, RAWHID, RAWINPUT, RAWINPUTHEADER, RAWKEYBOARD,
    RAWMOUSE, RAWMOUSE_0_0, RIM_TYPEHID, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    RI_KEY_BREAK, RI_KEY_E0, RI_KEY_E1, RI_MOUSE_BUTTON_4_DOWN, RI_MOUSE_BUTTON_4_UP,
    RI_MOUSE_BUTTON_5_DOWN, RI_MOUSE_BUTTON_5_UP, RI_MOUSE_HWHEEL, RI_MOUSE_LEFT_BUTTON_DOWN,
    RI_MOUSE_LEFT_BUTTON_UP, RI_MOUSE_MIDDLE_BUTTON_DOWN, RI_MOUSE_MIDDLE_BUTTON_UP,
    RI_MOUSE_RIGHT_BUTTON_DOWN, RI_MOUSE_RIGHT_BUTTON_UP, RI_MOUSE_WHEEL, RIM_INPUT, RIM_INPUTSINK,
};

use crate::{Button, Error, Hid, Input, Keyboard, Motion, Mouse, Packet, Result, ScanCode};

#[cfg(test)]
mod tests;

impl Button {
    pub(super) const fn flags(self) -> (u32, u32) {
        match self {
            Self::Left => (RI_MOUSE_LEFT_BUTTON_DOWN, RI_MOUSE_LEFT_BUTTON_UP),
            Self::Right => (RI_MOUSE_RIGHT_BUTTON_DOWN, RI_MOUSE_RIGHT_BUTTON_UP),
            Self::Middle => (RI_MOUSE_MIDDLE_BUTTON_DOWN, RI_MOUSE_MIDDLE_BUTTON_UP),
            Self::X1 => (RI_MOUSE_BUTTON_4_DOWN, RI_MOUSE_BUTTON_4_UP),
            Self::X2 => (RI_MOUSE_BUTTON_5_DOWN, RI_MOUSE_BUTTON_5_UP),
        }
    }
}

fn invalid_data() -> Error {
    Error::from_hresult(ERROR_INVALID_DATA.to_hresult())
}

// A short keyboard or HID packet needn't fill the RAWINPUT union. Read
// fields by offset so we never need a reference to the whole structure.
fn field<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N]> {
    bytes
        .get(offset..)
        .and_then(<[u8]>::first_chunk)
        .copied()
        .ok_or_else(invalid_data)
}

pub(super) fn is_background(wparam: usize) -> Option<bool> {
    // GET_RAWINPUT_CODE_WPARAM only looks at the low byte.
    match u32::from(wparam.to_le_bytes()[0]) {
        RIM_INPUT => Some(false),
        RIM_INPUTSINK => Some(true),
        _ => None,
    }
}

fn read_size(bytes: &[u8], offset: usize) -> Result<usize> {
    usize::try_from(u32::from_le_bytes(field(bytes, offset)?)).map_err(|_| invalid_data())
}

pub(super) fn parse(bytes: &[u8]) -> Result<Packet> {
    let size = read_size(bytes, offset_of!(RAWINPUTHEADER, dwSize))?;
    let bytes = bytes.get(..size).ok_or_else(invalid_data)?;
    let kind = u32::from_le_bytes(field(bytes, offset_of!(RAWINPUTHEADER, dwType))?);
    let device = usize::from_le_bytes(field(bytes, offset_of!(RAWINPUTHEADER, hDevice))?);
    let wparam = usize::from_le_bytes(field(bytes, offset_of!(RAWINPUTHEADER, wParam))?);
    let is_background = is_background(wparam).ok_or_else(invalid_data)?;
    let data = bytes
        .get(offset_of!(RAWINPUT, data)..)
        .ok_or_else(invalid_data)?;
    let input = if kind == RIM_TYPEMOUSE.0 {
        Input::Mouse(mouse(data)?)
    } else if kind == RIM_TYPEKEYBOARD.0 {
        keyboard(data)?
    } else if kind == RIM_TYPEHID.0 {
        Input::Hid(hid(data)?)
    } else {
        return Err(invalid_data());
    };
    Ok(Packet {
        device: NonZeroUsize::new(device),
        is_background,
        input,
    })
}

fn mouse(data: &[u8]) -> Result<Mouse> {
    let data = data.get(..size_of::<RAWMOUSE>()).ok_or_else(invalid_data)?;
    let flags = u16::from_le_bytes(field(data, offset_of!(RAWMOUSE, usFlags))?);
    let x = i32::from_le_bytes(field(data, offset_of!(RAWMOUSE, lLastX))?);
    let y = i32::from_le_bytes(field(data, offset_of!(RAWMOUSE, lLastY))?);
    let motion = if flags & MOUSE_MOVE_ABSOLUTE.0 != 0 {
        Motion::Absolute {
            x,
            y,
            virtual_desktop: flags & MOUSE_VIRTUAL_DESKTOP.0 != 0,
        }
    } else {
        Motion::Relative { x, y }
    };
    let pair = data
        .get(offset_of!(RAWMOUSE, Anonymous)..)
        .ok_or_else(invalid_data)?;
    let buttons = u32::from(u16::from_le_bytes(field(
        pair,
        offset_of!(RAWMOUSE_0_0, usButtonFlags),
    )?));
    let delta = i16::from_le_bytes(field(pair, offset_of!(RAWMOUSE_0_0, usButtonData))?);
    Ok(Mouse {
        motion,
        vertical_wheel: (buttons & RI_MOUSE_WHEEL != 0).then_some(delta),
        horizontal_wheel: (buttons & RI_MOUSE_HWHEEL != 0).then_some(delta),
        button_flags: buttons,
    })
}

fn keyboard(data: &[u8]) -> Result<Input> {
    let data = data
        .get(..size_of::<RAWKEYBOARD>())
        .ok_or_else(invalid_data)?;
    let code = u16::from_le_bytes(field(data, offset_of!(RAWKEYBOARD, MakeCode))?);
    if u32::from(code) == KEYBOARD_OVERRUN_MAKE_CODE {
        return Ok(Input::KeyboardOverrun);
    }
    let flags = u32::from(u16::from_le_bytes(field(
        data,
        offset_of!(RAWKEYBOARD, Flags),
    )?));
    let scan_code = match (code, flags & (RI_KEY_E0 | RI_KEY_E1)) {
        (0, _) => None,
        (_, 0) => Some(ScanCode::Unprefixed(code)),
        (_, RI_KEY_E0) => Some(ScanCode::E0(code)),
        (_, RI_KEY_E1) => Some(ScanCode::E1(code)),
        _ => return Err(invalid_data()),
    };
    Ok(Input::Keyboard(Keyboard {
        scan_code,
        virtual_key: u16::from_le_bytes(field(data, offset_of!(RAWKEYBOARD, VKey))?),
        is_release: flags & RI_KEY_BREAK != 0,
        message: u32::from_le_bytes(field(data, offset_of!(RAWKEYBOARD, Message))?),
    }))
}

fn hid(data: &[u8]) -> Result<Hid> {
    let size = read_size(data, offset_of!(RAWHID, dwSizeHid))?;
    let count = read_size(data, offset_of!(RAWHID, dwCount))?;
    let size = NonZeroUsize::new(size).ok_or_else(invalid_data)?;
    let count = NonZeroUsize::new(count).ok_or_else(invalid_data)?;
    let len = size.checked_mul(count).ok_or_else(invalid_data)?.get();

    // The last report can be followed by alignment padding.
    let reports = data
        .get(offset_of!(RAWHID, bRawData)..)
        .and_then(|bytes| bytes.get(..len))
        .ok_or_else(invalid_data)?;
    let mut data = Vec::new();
    data.try_reserve_exact(len)
        .map_err(|_| Error::from_hresult(E_OUTOFMEMORY))?;
    data.extend_from_slice(reports);
    Ok(Hid {
        report_size: size,
        data,
    })
}
