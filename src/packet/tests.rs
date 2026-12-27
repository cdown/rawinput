use super::*;
use proptest::prelude::*;
use windows::Win32::UI::WindowsAndMessaging::{RI_KEY_MAKE, WM_KEYDOWN, WM_KEYUP};

const HEADER: usize = size_of::<RAWINPUTHEADER>();
const MOUSE: usize = HEADER + size_of::<RAWMOUSE>();

fn record(kind: u32, payload: &[u8]) -> Vec<u8> {
    let size = u32::try_from(HEADER + payload.len()).unwrap();
    let mut bytes = Vec::from(kind.to_le_bytes());
    bytes.extend_from_slice(&size.to_le_bytes());
    bytes.resize(HEADER, 0);
    bytes.extend_from_slice(payload);
    bytes
}

fn reports(size: u32, count: u32, contents: &[u8]) -> Vec<u8> {
    let mut payload = Vec::from(size.to_le_bytes());
    payload.extend_from_slice(&count.to_le_bytes());
    payload.extend_from_slice(contents);
    record(RIM_TYPEHID.0, &payload)
}

fn mouse_data(flags: u16, buttons: u32, delta: i16, x: i32, y: i32) -> Vec<u8> {
    let mut data = Vec::from(flags.to_le_bytes());
    data.resize(offset_of!(RAWMOUSE, Anonymous), 0);
    data.extend_from_slice(&u16::try_from(buttons).unwrap().to_le_bytes());
    data.extend_from_slice(&delta.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes()); // ulRawButtons
    data.extend_from_slice(&x.to_le_bytes());
    data.extend_from_slice(&y.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes()); // ulExtraInformation
    data
}

fn packet_size() -> impl Strategy<Value = u32> {
    let size = u32::try_from(MOUSE).unwrap();
    prop_oneof![4 => Just(size), 4 => size - 4..=size + 4, 1 => any::<u32>()]
}

proptest! {
    #[test]
    fn mouse_packet_bounds(
        data in any::<[u8; size_of::<RAWMOUSE>()]>(),
        is_mouse in any::<bool>(),
        size in packet_size(),
        copied in packet_size(),
    ) {
        let kind = if is_mouse { RIM_TYPEMOUSE.0 } else { u32::MAX };
        let mut bytes = record(kind, &data);
        let offset = offset_of!(RAWINPUTHEADER, dwSize);
        bytes[offset..offset + size_of::<u32>()].copy_from_slice(&size.to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);

        let copied = usize::try_from(copied).unwrap();
        let size = usize::try_from(size).unwrap();
        let whole = is_mouse && MOUSE <= size && size <= copied && copied <= bytes.len();
        let packet = bytes.get(..copied).and_then(|bytes| parse(bytes).ok());
        prop_assert_eq!(packet.is_some(), whole);
    }

    #[test]
    fn mouse_motion_and_wheels(
        flags in any::<u16>(),
        x in any::<i32>(),
        y in any::<i32>(),
        buttons in any::<u16>(),
        wheel in any::<i16>(),
    ) {
        let buttons = u32::from(buttons);
        let data = mouse_data(flags, buttons, wheel, x, y);
        let packet = parse(&record(RIM_TYPEMOUSE.0, &data)).unwrap();
        let Input::Mouse(mouse) = packet.input else {
            panic!("expected mouse input, got {:?}", packet.input);
        };
        let motion = if flags & MOUSE_MOVE_ABSOLUTE.0 != 0 {
            Motion::Absolute { x, y, virtual_desktop: flags & MOUSE_VIRTUAL_DESKTOP.0 != 0 }
        } else {
            Motion::Relative { x, y }
        };
        prop_assert_eq!(mouse.motion, motion);
        prop_assert_eq!(mouse.vertical_wheel, (buttons & RI_MOUSE_WHEEL != 0).then_some(wheel));
        prop_assert_eq!(mouse.horizontal_wheel, (buttons & RI_MOUSE_HWHEEL != 0).then_some(wheel));
    }

    #[test]
    fn hid_report_bounds(
        size in prop_oneof![0..=16u32, any::<u32>()],
        count in prop_oneof![0..=16u32, any::<u32>()],
        contents in prop::collection::vec(any::<u8>(), 0..256),
    ) {
        let bytes = reports(size, count, &contents);
        let len = u64::from(size) * u64::from(count);
        let packet = parse(&bytes);
        prop_assert_eq!(packet.is_ok(), len > 0 && len <= u64::try_from(contents.len()).unwrap());
        if let Ok(packet) = packet {
            let Input::Hid(hid) = packet.input else {
                panic!("expected HID reports, got {:?}", packet.input);
            };
            let size = usize::try_from(size).unwrap();
            prop_assert_eq!(hid.reports().len(), usize::try_from(count).unwrap());
            for (i, report) in hid.reports().enumerate() {
                let start = i * size;
                prop_assert_eq!(report, &contents[start..start + size]);
            }
        }
    }

    #[test]
    fn arbitrary_input_does_not_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let _ = parse(&bytes);
    }
}

#[test]
fn background_input_uses_low_byte_of_wparam() {
    let mut bytes = reports(1, 1, &[42]);
    let offset = offset_of!(RAWINPUTHEADER, wParam);
    bytes[offset..HEADER].fill(0xff);
    bytes[offset] = 0;
    assert!(!parse(&bytes).unwrap().is_background);
    bytes[offset] = 1;
    assert!(parse(&bytes).unwrap().is_background);
    bytes[offset] = 2;
    assert!(parse(&bytes).is_err());
}

#[test]
fn absolute_position_and_horizontal_wheel() {
    let flags = MOUSE_MOVE_ABSOLUTE.0 | MOUSE_VIRTUAL_DESKTOP.0;
    let data = mouse_data(flags, RI_MOUSE_HWHEEL, -120, 65_535, 32_768);
    let packet = parse(&record(RIM_TYPEMOUSE.0, &data)).unwrap();
    let Input::Mouse(mouse) = packet.input else {
        panic!("expected mouse input, got {:?}", packet.input);
    };
    assert_eq!(
        mouse.motion,
        Motion::Absolute {
            x: 65_535,
            y: 32_768,
            virtual_desktop: true
        }
    );
    assert_eq!(mouse.vertical_wheel, None);
    assert_eq!(mouse.horizontal_wheel, Some(-120));
}

#[test]
fn button_changes_with_partial_wheel_turn() {
    let buttons = RI_MOUSE_LEFT_BUTTON_DOWN
        | RI_MOUSE_RIGHT_BUTTON_UP
        | RI_MOUSE_MIDDLE_BUTTON_UP
        | RI_MOUSE_BUTTON_4_DOWN
        | RI_MOUSE_BUTTON_5_UP
        | RI_MOUSE_WHEEL;
    let data = mouse_data(0, buttons, -30, 0, 0);
    let packet = parse(&record(RIM_TYPEMOUSE.0, &data)).unwrap();
    assert_eq!(packet.device, None);
    assert!(!packet.is_background);
    let Input::Mouse(mouse) = packet.input else {
        panic!("expected mouse input, got {:?}", packet.input);
    };
    assert_eq!(mouse.vertical_wheel, Some(-30));
    assert_eq!(mouse.horizontal_wheel, None);
    assert!(mouse.was_pressed(Button::Left));
    assert!(!mouse.was_released(Button::Left));
    assert!(mouse.was_released(Button::Right));
    assert!(mouse.was_released(Button::Middle));
    assert!(mouse.was_pressed(Button::X1));
    assert!(mouse.was_released(Button::X2));
}

fn key_record(code: u16, flags: u32, virtual_key: u16) -> Vec<u8> {
    let message = if flags & RI_KEY_BREAK != 0 {
        WM_KEYUP
    } else {
        WM_KEYDOWN
    };
    let mut data = Vec::from(code.to_le_bytes());
    data.extend_from_slice(&u16::try_from(flags).unwrap().to_le_bytes());
    data.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    data.extend_from_slice(&virtual_key.to_le_bytes());
    data.extend_from_slice(&message.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes()); // ExtraInformation
    record(RIM_TYPEKEYBOARD.0, &data)
}

#[test]
fn right_ctrl_release_preserves_prefix_and_device() {
    let mut bytes = key_record(0x1d, RI_KEY_BREAK | RI_KEY_E0, 0x11);
    let wparam = offset_of!(RAWINPUTHEADER, wParam);
    bytes[offset_of!(RAWINPUTHEADER, hDevice)..wparam].copy_from_slice(&usize::MAX.to_le_bytes());
    bytes[wparam] = 1;
    let packet = parse(&bytes).unwrap();
    assert_eq!(packet.device, NonZeroUsize::new(usize::MAX));
    assert!(packet.is_background);
    assert_eq!(
        packet.input,
        Input::Keyboard(Keyboard {
            scan_code: Some(ScanCode::E0(0x1d)),
            virtual_key: 0x11,
            is_release: true,
            message: WM_KEYUP,
        })
    );
}

#[test]
fn key_press_with_and_without_a_scan_code() {
    for (code, flags, key, scan_code) in [
        (0x1d, RI_KEY_MAKE, 0x11, Some(ScanCode::Unprefixed(0x1d))),
        (0x1d, RI_KEY_E1, 0x13, Some(ScanCode::E1(0x1d))),
        (0, RI_KEY_E0, 0xb3, None),
    ] {
        let packet = parse(&key_record(code, flags, key)).unwrap();
        assert_eq!(
            packet.input,
            Input::Keyboard(Keyboard {
                scan_code,
                virtual_key: key,
                is_release: false,
                message: WM_KEYDOWN,
            })
        );
    }
}

#[test]
fn distinguish_keyboard_overrun_from_an_unmapped_key() {
    let overrun = parse(&key_record(0xff, RI_KEY_MAKE, 0)).unwrap();
    assert_eq!(overrun.input, Input::KeyboardOverrun);
    let unmapped = parse(&key_record(0x2a, RI_KEY_E0, 0xff)).unwrap();
    assert!(matches!(
        unmapped.input,
        Input::Keyboard(Keyboard {
            virtual_key: 0xff,
            ..
        })
    ));
}

#[test]
fn reject_truncated_keystrokes_and_conflicting_prefixes() {
    let mut bytes = key_record(0x1d, RI_KEY_MAKE, 0x11);
    bytes[offset_of!(RAWINPUTHEADER, dwSize)] -= 1;
    assert!(parse(&bytes).is_err());
    assert!(parse(&key_record(0x1d, RI_KEY_E0 | RI_KEY_E1, 0x11)).is_err());
}

#[test]
fn hid_reports_exclude_trailing_padding() {
    let packet = parse(&reports(3, 2, &[0x5a, 0x10, 1, 0x5a, 0, 2, 0xcc, 0xcc])).unwrap();
    let Input::Hid(hid) = packet.input else {
        panic!("expected HID reports, got {:?}", packet.input);
    };
    let mut reports = hid.reports();
    assert_eq!(reports.next(), Some([0x5a, 0x10, 1].as_slice()));
    assert_eq!(reports.next(), Some([0x5a, 0, 2].as_slice()));
    assert_eq!(reports.next(), None);
}

#[test]
fn reject_missing_or_overflowing_reports() {
    for (size, count) in [
        (0, 1),
        (1, 0),
        (3, 2),
        (0x8000_0001, 2),
        (u32::MAX, u32::MAX),
    ] {
        let err = parse(&reports(size, count, &[0; 5])).unwrap_err();
        assert_eq!(err.code(), ERROR_INVALID_DATA.to_hresult());
    }
    let mut bytes = reports(64, 3, &[1; 192]);
    assert!(parse(&bytes).is_ok());
    // A short header must also bound reads when the buffer itself is long enough.
    bytes[offset_of!(RAWINPUTHEADER, dwSize)] -= 1;
    assert!(parse(&bytes).is_err());
}
