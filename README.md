# rawinput

rawinput is a small Rust library for reading raw input on Windows 10
and later.

The idea is that if you already have a window and a message loop, you
should be able to read the `WM_INPUT` messages sent to that window
without writing any unsafe code.

Features

- Relative and absolute mouse movement, five buttons and both scroll wheels
- Keyboard scan codes, virtual keys and key releases
- Reading all the HID reports in a single message
- Telling input devices apart
- Choosing when to receive ordinary mouse and keyboard messages as well

## Example

Here's how to use raw mouse input in a game, assuming you want to use relative
movement to turn the camera. In menus we also want the usual Windows mouse
messages so the player can click on things.


```rust,no_run
use rawinput::{Button, Input, Motion, Options, Usage};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::MSG;

fn set_mouse_look(window: HWND, enabled: bool) -> rawinput::Result<()> {
    let options = Options {
        suppress_legacy: enabled,
        ..Options::default()
    };
    Usage::MOUSE.register(window, options)
}

// Call this from the WM_INPUT branch of your message loop.
fn on_input(message: &MSG) -> rawinput::Result<()> {
    if let Input::Mouse(mouse) = rawinput::read(message)?.input {
        if let Motion::Relative { x, y } = mouse.motion {
            println!("mouse moved by ({x}, {y})");
        }
        if mouse.was_pressed(Button::Left) {
            println!("left mouse button pressed");
        }
    }
    Ok(())
}
```

## Keyboards

```rust
use rawinput::{Input, ScanCode};

fn on_input(input: &Input) {
    match input {
        Input::Keyboard(key) if !key.is_release => match key.scan_code {
            Some(ScanCode::Unprefixed(0x1d)) => println!("left Ctrl pressed"),
            Some(ScanCode::E0(0x1d)) => println!("right Ctrl pressed"),
            _ => {}
        },
        Input::KeyboardOverrun => eprintln!("keyboard overrun"),
        _ => {}
    }
}
```

Some keys have no scan code, you can still look at `key.virtual_key`.

## HID reports

```rust,no_run
use rawinput::{Input, Options, Usage};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::MSG;

const HOTKEYS: Usage = Usage { page: 0xff31, id: 0x76 };

fn listen(window: HWND) -> rawinput::Result<()> {
    let options = Options {
        background: true,
        ..Options::default()
    };
    HOTKEYS.register(window, options)
}

fn on_input(message: &MSG) -> rawinput::Result<()> {
    if let Input::Hid(hid) = rawinput::read(message)?.input {
        for report in hid.reports() {
            println!("{report:02x?}");
        }
    }
    Ok(())
}
```

To stop receiving reports for this usage, call `HOTKEYS.unregister()?`.
This applies to the whole process.
