# ︎ Buds Widget for Nothing

**An AirPods-style animated widget for CMF / Nothing earbuds on Windows, written in Rust.**
Open your case, the buds connect to the laptop, and a frosted liquid-glass flyout slides up above the bottom-right taskbar corner. It shows battery for both buds and the case, noise modes, ANC level, Ultra Bass, Equalizer, Low Lag Mode and Dual Connection. After a few seconds it fades away. The widget stays in the tray and runs all the time.

[![Platform](https://img.shields.io/badge/platform-Windows%2010%20%2F%2011-000000?style=flat-square&logo=windows&logoColor=white)](#)
[![Rust](https://img.shields.io/badge/rust-1.80%2B-000000?style=flat-square&logo=rust&logoColor=white)](#)
[![Tested on](https://img.shields.io/badge/tested%20on-CMF%20Buds%202a%20(B185)-ffffff?style=flat-square&labelColor=000000)](#)
[![License](https://img.shields.io/github/license/vavilalakarthiabhinav-web/Buds-Widget-For-Nothing?style=flat-square&color=d71921)](LICENSE)

> ![screenshot](assets/screenshot.png)

---

## ✦ What it does

| | |
| --- | --- |
| 🫧 **AirPods-style popup** | A dark **frosted liquid-glass** card: Windows 11 blurs the desktop behind it (acrylic) and rounds the corners. Soft light sheen, a bright glass rim and a soft red glow under the active mode. When the earbuds connect it scales in with a soft bounce, slides down and fades in at the top centre of your main screen. On Windows 10 the card is plain translucent glass. |
| 🔋 **Battery rings** | Three animated ring gauges: Left, Right and Case. Rings fill up smoothly. Low battery (20% or less) turns red, charging turns green with a **Charging** label. The case shows `--` until the buds are back in it. |
| 🎚 **Noise modes** | One click on **ANC**, **Transparency** or **Off**. A red pill slides to the active mode. Changes made from the buds themselves show up too. |
| ⏳ **Auto hide, hover to pause** | The popup hides itself after 6.5 seconds with a quick fade out. Keep the mouse over it and it stays. |
| 🖥 **Tray icon** | Lives in the system tray. Left click shows the popup. Right click opens the menu: Open Controls, Start with Windows, Quit. Left click toggles the flyout. The tooltip shows the battery. |
| 🚀 **Start with Windows** | On first run the widget adds itself to Windows startup. You can turn it off in the tray menu. No admin rights needed. |
| 📡 **No phone, no account, no cloud** | It talks to the earbuds directly over Bluetooth. It does not need the internet. |

## ✦ Supported earbuds

- **CMF Buds 2a (B185)** — built and tested on this model (firmware 1.0.1.60, Windows 11).
- Other Nothing / CMF models that use the same control channel should also work (CMF Buds, CMF Buds 2 / 2 Plus / Pro / Pro 2, Nothing Ear series). Unverified models may behave differently.

## ✦ Requirements

- Windows 10 or 11 with working Bluetooth.
- Your earbuds paired with Windows and connected to this PC.
- To run the ready exe: nothing else.
- To build from source: Rust (`stable`, `x86_64-pc-windows-gnu` or `x86_64-pc-windows-msvc`) with a C linker in `PATH` (for example [w64devkit](https://github.com/skeeto/w64devkit) for the gnu toolchain).

## ✦ How to use

1. Pair your buds with Windows: **Settings → Bluetooth & devices → Add device**.
2. Start the widget: double-click `buds-widget-for-nothing.exe`.
3. The tray icon appears. If you do not see it, click the **^** arrow in the taskbar (hidden icons).
4. When the buds connect to the PC, the popup opens by itself.
5. Click a mode to change it. Right-click the tray icon to show the popup again, refresh the battery, toggle **Start with Windows**, or **Quit**.

> **The buds must connect to the laptop, not your phone.** Nothing / CMF buds connect to one device at a time unless dual connection is on. If the buds connect to your phone first, the laptop sees nothing and no popup shows.

### Command line

```bat
buds-widget-for-nothing.exe --show                  :: open the popup right away (preview)
buds-widget-for-nothing.exe --probe                 :: test the link and print battery, noise mode and firmware
buds-widget-for-nothing.exe --probe --set transparency   :: also send a noise mode command (anc | transparency | off)
buds-widget-for-nothing.exe --address AA:BB:CC:DD:EE:FF  :: use a specific paired device
```

`--probe` prints to the console and also writes `%TEMP%\buds-widget-probe.txt`, because the release exe has no console window.
The widget remembers the earbuds address in `%APPDATA%\BudsWidgetForNothing\settings.txt`.

## ✦ Build from source

```sh
cargo build --release
```

The exe is written to `target\release\buds-widget-for-nothing.exe`.
The repo includes `.cargo/config.toml` with `link-self-contained=yes` for the `x86_64-pc-windows-gnu` toolchain, so Rust's own bundled runtime libraries are used and no extra MinGW runtime is needed.

## ✦ How it works

Nothing and CMF earbuds expose a Bluetooth serial service (RFCOMM, UUID `aeac4a03-dff5-498f-843a-34487cf133eb`). The official Nothing X app uses it, and the command table has been reverse engineered by the community.

- Frames are `0x55 | 60 01 | command (2) | length | 00 | op id | payload | CRC-16`.
- Noise mode read `0xC01E`, write `0xF00F` with `[0x01, mode, 0x00]`; mode `0x01` = Noise Cancelling, `0x07` = Transparency, `0x05` = Off.
- ANC level read `0xC04C`, write `0xF03C` (High / Mid / Low / Adaptive; Nothing Ear models only; CMF Buds 2a has one level).
- Ultra Bass read `0xC04E`, write `0xF051` with `[enabled, level * 2]`.
- Equalizer: Nothing presets read `0xC01F` / write `0xF010`; CMF presets read `0xC050` / write `0xF01D`.
- Low Lag Mode read `0xC041`, write `0xF040` (`[1, 0]` on, `[2, 0]` off).
- Dual Connection read `0xC027`, write `0xF01A`.
- Battery read `0xC007`; the buds also push changes on `0xE001`.
- The widget asks Windows for the channel over SDP by service UUID (no fixed channel number), then keeps one link open while the buds are connected.

`transport.rs` calls Windows directly (`bthprops.cpl` loaded at run time to list paired devices, `ws2_32` to connect). `protocol.rs` holds the framing and parsing. `worker.rs` is the Bluetooth thread. `ui.rs` draws the popup with `eframe` / `egui` and a transparent, always-on-top window. `glass.rs` asks Windows for the acrylic blur behind the popup and for rounded window corners. `tray.rs` is the tray icon and menu, `startup.rs` is the "Start with Windows" registry value.

## ✦ Project structure

```
buds-widget-for-nothing/
├── Cargo.toml
├── build.rs               embeds the icon and version info into the exe
├── src/
│   ├── main.rs            entry point, single instance, --probe, --show, --address
│   ├── ui.rs              the animated flyout (eframe App)
│   ├── glass.rs           frosted-glass backdrop (acrylic blur, rounded corners)
│   ├── win.rs             Win32 helpers: work area, cursor, single instance
│   ├── tray.rs            tray icon and menu
│   ├── worker.rs          Bluetooth worker thread
│   ├── transport.rs       Windows Bluetooth device list + SPP link
│   ├── protocol.rs        frame building, CRC, battery / mode / firmware parsing
│   ├── settings.rs        remembers the device address
│   └── startup.rs         "Start with Windows" registry value
├── assets/
│   ├── icon.ico
│   ├── icon.png
│   ├── screenshot.png
│   └── fonts/            NDot 55 dot-matrix font (Nothing brand typeface)
├── LICENSE
└── README.md
```

## ✦ Notes and limits

- **Unofficial.** Not affiliated with, or endorsed by, Nothing Technology Limited or Apple Inc. "Nothing", "CMF", "Nothing X" and "AirPods" belong to their owners.
- Nothing does not publish the protocol. A firmware update could change a command and break the noise mode buttons.
- The popup appears when the buds connect to Windows. It cannot see the case opening itself; it reacts to the Bluetooth connection.
- The dot-matrix title and battery percentages use the Nothing NDot 55 typeface. The tray and app icon is the CMF Buds 2a squircle logo.
- Windows may reconnect the buds a few seconds after you open the case. The popup shows on that connection.
- No admin rights, no drivers, no background service. Close it from the tray menu with **Quit**.
- A Desktop shortcut (`.lnk`) is created on first run; launching it while the widget runs focuses the existing instance instead of starting a duplicate.

## ✦ Credits

- Protocol knowledge: [radiance-project/ear-web](https://github.com/radiance-project), [FormalSnake/nothingctl](https://github.com/FormalSnake/nothingctl), [chukfinley/nada](https://github.com/chukfinley/nada).
- Made by a teenager who is really curious. [@Karthii_67_](https://instagram.com/Karthii_67_) on Instagram — DM me if you find any bugs or glitches. Thank you for installing. Star this repo, it really helps me.
