# DisplayControl

A tiny Windows 11 tray app for changing display brightness quickly, including on **HDR monitors**,
where Windows hides brightness behind *Settings › System › Display › HDR › SDR content brightness*.

**[Download DisplayControl.exe](https://github.com/RZ3M/DisplayControl/releases/latest/download/DisplayControl.exe)**
· [Website](https://rz3m.github.io/DisplayControl/) · [All releases](https://github.com/RZ3M/DisplayControl/releases)

That one file is the whole app. There is no installer and nothing else to download.

<p align="center">
  <img src="docs/flyout.png" alt="The brightness flyout above the taskbar" width="540"><br>
  <img src="docs/osd.png" alt="The on-screen indicator shown when a shortcut is pressed" width="312">
</p>

- **One click from the tray.** It works like the Windows Quick Settings panel: one slider per display, plus scrolling, arrow keys and dragging.
- **Works on every kind of display:**
  - **HDR displays** use the same *SDR content brightness* setting the Settings app changes. The change is instant and persists.
  - **SDR external monitors** use DDC/CI, which is the monitor's own backlight.
  - **Laptop panels** use the regular Windows brightness.
- **Keyboard brightness keys** (the sun keys on many keyboards) control external and HDR monitors too.
- **Global shortcuts** default to <kbd>Win</kbd>+<kbd>Alt</kbd>+<kbd>Page Up</kbd> / <kbd>Page Down</kbd>, and you can rebind them.
- **Scroll on the tray icon** to change brightness without opening anything, and optionally
  **show the brightness number on the icon** itself.
- **Night light:** middle-click the tray icon to turn it on or off, or use the switch in the flyout.
- **Optional command-line tool** (`dcctl.exe`) for scripts, AutoHotkey, Stream Deck and similar
  tools. Most people never need it.
- **Very small footprint:** about 340 KB on disk with no dependencies, a working set under 1 MB when idle, and no polling. See [Performance](#performance).

Windows 11 only. Dark by default, with a light option in Settings, using your Windows accent colour. The tray icon always matches the taskbar.

---

## Contents

- [Why this exists: do the Windows brightness keys work on an external monitor?](#why-this-exists)
- [Install](#install)
- [Using it](#using-it)
- [Shortcuts and brightness keys](#shortcuts-and-brightness-keys)
- [Optional: command line (`dcctl`)](#optional-command-line-dcctl)
- [How it works](#how-it-works)
- [Performance](#performance)
- [Building from source](#building-from-source)
- [Troubleshooting](#troubleshooting)
- [Uninstall](#uninstall)
- [License](#license)

---

## Why this exists

On an external monitor running in HDR (tested on a Dell Alienware **AW3226Q**), Windows offers no
quick way to change brightness:

- **Quick Settings has no brightness slider.** Windows only shows it for displays it can dim itself.
- **The keyboard brightness keys do nothing.** Windows sends them to the built-in-panel
  brightness driver (WMI/ACPI `WmiMonitorBrightness`). External monitors don't have that driver:
  querying it on the AW3226Q returns *"The requested operation is not supported"*. Windows 11 also
  has no built-in DDC/CI support for external monitors, so the keys have nothing to control.
- **In HDR mode, the setting that does work is buried.** It is *SDR content brightness*, which sets
  how bright the desktop and normal (SDR) apps are rendered inside the HDR signal. Changing it
  means opening Settings and dragging a slider.

So it isn't enough to bind a hotkey to "Windows brightness up". DisplayControl reads the brightness
keys itself, decides per display how its brightness should change, and lets you bind your own shortcuts.

## Install

1. [Download `DisplayControl.exe`](https://github.com/RZ3M/DisplayControl/releases/latest/download/DisplayControl.exe)
   from the latest release, or [build it](#building-from-source). There is no installer. Put it
   anywhere, for example `%LOCALAPPDATA%\Programs\DisplayControl\`.
2. Run `DisplayControl.exe`. A sun icon appears in the notification area.
   (Windows SmartScreen may warn about an unrecognised app because the file isn't code-signed.
   Choose *More info › Run anyway*.)
3. **Pin the icon.** Windows 11 hides new tray icons in the overflow (^) menu. Drag it onto the
   taskbar, or turn it on in *Settings › Personalization › Taskbar › Other system tray icons*.
4. Optional: right-click the icon and choose **Start with Windows**.

It runs as a normal user, with no administrator rights and no services or drivers.

> **Which file do I need?** Just `DisplayControl.exe`, the tray app. The releases also include
> `dcctl.exe`, a separate [command-line tool](#optional-command-line-dcctl) for people who want
> to change brightness from scripts. You can ignore it; the tray app doesn't use it.

## Using it

| Do this | To |
|---|---|
| Click the tray icon | Open or close the flyout |
| Drag a slider, or click on its track | Set that display's brightness |
| Scroll the mouse wheel over the flyout | One step per notch (the slider under the pointer, otherwise the focused one) |
| <kbd>←</kbd> <kbd>→</kbd> / <kbd>↑</kbd> <kbd>↓</kbd> in the flyout | ±1 |
| <kbd>Page Up</kbd> / <kbd>Page Down</kbd> in the flyout | ±10 |
| <kbd>Home</kbd> / <kbd>End</kbd> in the flyout | 0 / 100 |
| <kbd>Tab</kbd> in the flyout | Focus the next display |
| <kbd>Esc</kbd>, or click elsewhere | Close the flyout |
| Scroll the mouse wheel **on the tray icon** | One step per notch on the same displays as the shortcuts, with the on-screen indicator |
| Middle-click the tray icon | Turn Windows Night light on or off |
| Right-click the tray icon | Menu: Brightness, Night light, Settings, Display settings, Start with Windows, Exit |

"One step" is the **Step size** from Settings, so the shortcuts, brightness keys and mouse wheel all
move by the same amount. The arrow keys in the flyout always move by 1 for fine adjustment.

Each display row shows what is being controlled:

- **HDR · SDR *N* nits:** an HDR display. 0–100 maps to an SDR white level of 80–480 nits in
  4-nit steps, exactly like the Settings slider.
- **DDC/CI:** an SDR external monitor controlled over its video cable.
- **Built-in:** a laptop panel.
- **Checking…:** DDC/CI is being probed. Monitors can take a moment to answer.

If HDR is switched on or off, or a monitor is plugged in or removed, the list updates automatically.

### Settings

<img src="docs/settings.png" alt="The settings page" width="400" align="right">

Open it with the gear in the flyout, or right-click the tray icon and choose **Settings**.

- **Dark mode:** dark (the default) or light flyout, settings page, indicator and menu. This is
  the app's own switch, separate from Windows' light/dark settings (which can differ between
  the taskbar and apps). The tray icon always matches the taskbar so it stays visible.
- **Shortcuts:** click a field and press the new combination.
  <kbd>Esc</kbd> cancels and <kbd>Backspace</kbd> clears. A shortcut shown in red is already taken
  by another app.
- **Step size:** how much one shortcut press, brightness-key press or mouse-wheel notch changes
  brightness (1–25, default 5).
- **Only the display under the pointer:** with several monitors, shortcuts and keys change only
  the display your mouse is on. Otherwise they change all of them.
- **Keyboard brightness keys:** listen for the keyboard's own brightness keys.
- **Scroll on the tray icon:** turns the mouse wheel over the icon on or off.
- **Show brightness on the tray icon:** replaces the sun icon with the current brightness of
  the display you changed last (the main display until you change one). Off by default.
- **On-screen indicator:** shows the small brightness bar near the bottom of the screen after
  a shortcut, key or tray scroll.
- **Start with Windows:** adds or removes `DisplayControl` under
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.

Settings are stored as DWORD values in `HKCU\Software\DisplayControl`.

<br clear="right">

## Shortcuts and brightness keys

**Custom shortcuts** are registered with `RegisterHotKey`, so they work in every app and need
no hook. Combinations with <kbd>Win</kbd> are allowed. A key on its own (no modifier) is accepted
only if it doesn't type anything: function keys <kbd>F1</kbd>–<kbd>F24</kbd>, media and browser
keys, <kbd>Pause</kbd> or <kbd>Scroll Lock</kbd>.

**Keyboard brightness keys** are HID *Consumer Control* usages `0x6F` (brightness up) and `0x70`
(brightness down). DisplayControl reads them through Raw Input. This is shared, read-only
access, so media keys keep working everywhere. Hold a key to repeat (after 400 ms, then every
75 ms). On laptops, Windows already handles the keys for the built-in panel, so DisplayControl
leaves that panel alone and changes the external monitors.

> Not every keyboard sends these usages. Some laptops handle the Fn brightness keys in firmware,
> and some keyboards need their vendor software to do it. If your keys don't do anything, bind a
> shortcut instead (many keyboard tools can map a key to <kbd>F13</kbd>–<kbd>F24</kbd>).

## Optional: command line (`dcctl`)

**You don't need this to use DisplayControl.** `dcctl.exe` is a separate, optional console tool
for scripting: AutoHotkey, Stream Deck, Task Scheduler, batch files and so on. Download it from
the [Releases](https://github.com/RZ3M/DisplayControl/releases) page if you want it, and run it
from a terminal (double-clicking it only shows its help). It doesn't need the tray app to be
running, except for the flyout commands.

```text
dcctl list                      List displays, how they are controlled and their brightness
dcctl get  [-d N]               Print brightness (0-100)
dcctl set  VALUE [-d N]         Set brightness to VALUE (0-100)
dcctl up   [AMOUNT] [-d N]      Raise brightness (default: the step size from Settings)
dcctl down [AMOUNT] [-d N]      Lower brightness (default: the step size from Settings)

dcctl open | settings | close   Show / hide the running tray app's flyout
dcctl quit                      Exit the running tray app

-d, --display N                 Only display N (as numbered by `dcctl list`); default: all
```

```text
> dcctl list
#   DISPLAY                  CONTROLLED VIA                   BRIGHTNESS
1   AW3226Q                  HDR - SDR content brightness      40  (240 nits SDR white)

> dcctl set 55
> dcctl down 10 -d 1
```

After a change, `dcctl` tells the running tray app, so its flyout and tray icon stay in sync.
The exit code is 0 on success and 1 on any error. The error message goes to stderr.

## How it works

### HDR displays: SDR content brightness

In HDR mode, Windows composes the desktop in scRGB and maps SDR content (the desktop, most apps)
to a configurable **SDR white level**. That level is what the *SDR content brightness* slider
changes. Windows has a documented call to read it but none to set it.

- **Read:** `DisplayConfigGetDeviceInfo` with the documented
  `DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL` (11). It returns `SDRWhiteLevel`, where
  `1000` means 80 nits.
- **Write:** `DisplayConfigSetDeviceInfo` with the **undocumented** type `0xFFFFFFEE`, which is
  what the Settings app uses:

  ```rust
  #[repr(C)]
  struct SetSdrWhiteLevel {
      header: DISPLAYCONFIG_DEVICE_INFO_HEADER, // type = 0xFFFFFFEE, size = 28, adapter LUID, target id
      sdr_white_level: u32,                     // 1000 = 80 nits
      final_value: u8,                          // must be 1, or the change isn't applied
  }
  ```

  The Settings slider value `v` (0–100) corresponds to `1000 + 50·v`, which is `80 + 4·v` nits. Like the
  slider, the value persists across reboots and applies instantly; a call takes a few milliseconds.

- **Is HDR on?** DisplayControl asks with `DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO_2`
  (Windows 11 24H2 and later) and checks `activeColorMode == HDR`. On older builds it falls back
  to `GET_ADVANCED_COLOR_INFO`, where *advanced colour enabled* and *not wide-colour enforced*
  means HDR. That keeps SDR monitors with Auto Color Management out of this path.

Because the write path is undocumented, a future Windows update could change it. Reading uses only
the documented call, so the value DisplayControl shows always matches what Windows is actually using.

### SDR external monitors: DDC/CI

MCCS VCP code `0x10` (luminance) is read and written through `dxva2.dll`
(`GetPhysicalMonitorsFromHMONITOR`, `GetVCPFeatureAndVCPFeatureReply`, `SetVCPFeature`).
DDC/CI runs over the video cable's I²C channel and is slow (tens of milliseconds per command, with
mandatory delays), so it runs on a background thread:

- The UI never waits. A slider drag stores the latest value, and the worker always sends the
  newest one, skipping any in between.
- Probing (does this monitor answer?) runs once per monitor. If the monitor stops answering
  (asleep, re-plugged, input switched), it is probed again.
- Writes are retried a few times before giving up.
- Opening the flyout re-reads every DDC/CI monitor, so changes made with the monitor's own buttons show up.

### Built-in panels

These use WMI `root\WMI`: `WmiMonitorBrightness` to read and
`WmiMonitorBrightnessMethods.WmiSetBrightness` to write. That is the same brightness the Windows
slider uses. If a built-in panel doesn't support it but is in HDR mode, SDR content brightness is
used instead.

### Night light

Windows has no public API for Night light. Its on/off state is one flag in an **undocumented**
registry value under `HKCU\...\CloudStore` (`windows.data.bluelightreduction.bluelightreductionstate`),
and Windows applies a change to it immediately. DisplayControl flips that flag, so Quick Settings and
the Settings app stay in sync, and your strength and schedule aren't touched. If the value is missing
(Night light has never been used on the PC) or isn't in the expected format, nothing is written and
the Night light settings page opens instead.

### Display identity

Displays come from `QueryDisplayConfig` (active paths). Each one is named with its EDID friendly
name, matched to its `HMONITOR` through the GDI device name, and sorted left to right. Two
identical monitors get a number after the name.

## Performance

The goal was an app you can leave running permanently without ever noticing it.

| | |
|---|---|
| `DisplayControl.exe` | ~340 KB, one file, static CRT, no runtime or DLLs to ship |
| `dcctl.exe` (optional) | ~260 KB |
| Idle memory | ~0.2–0.4 MB working set, ~2.4 MB private bytes |
| While the flyout is open | ~10 MB working set (fonts and a back buffer), released again 3 s after it closes |
| Idle CPU | 0. Everything is event-driven, with no polling and no timers while idle |
| HDR brightness change | a few ms. One full `dcctl set` run, including process start, takes ~26 ms |

These numbers were measured on Windows 11 with one 4K HDR display.

How it stays small:

- **Rust with the `windows` crate**, built with `opt-level = "s"`, fat LTO, one codegen unit,
  `panic = "abort"`, stripped symbols and a statically linked CRT.
- **Plain Win32 and GDI, with no GPU stack.** The flyout and indicator are drawn by a small
  anti-aliased rasterizer (signed-distance-field rounded rectangles and circles) into a 32-bit DIB.
  Text uses GDI with *Segoe UI Variable* and icons use *Segoe Fluent Icons*. Windows itself draws
  the rounded corners, border and dark-mode frame through DWM. Avoiding Direct2D/DirectWrite/D3D
  saves several megabytes of DLLs and GPU memory.
- **Nothing runs until it's needed:**
  - The DDC/CI worker thread is only created if there is a display that needs it (an all-HDR setup never creates it).
  - `dxva2.dll` and `hid.dll` are delay-loaded.
  - The mouse hook for tray scrolling exists only while the pointer is over the icon.
  - The keyboard hook used to record a shortcut exists only while recording.
- **UI resources are released when hidden.** Fonts and the back buffer are freed and the working
  set is trimmed a few seconds after the flyout or indicator disappears.
- **Per-Monitor V2 DPI aware**, so it renders sharply at any scaling and Windows never bitmap-stretches it.

## Building from source

Requirements:

- Windows 11
- [Rust](https://rustup.rs) 1.85 or newer, with the MSVC toolchain (`x86_64-pc-windows-msvc`, the
  rustup default on Windows). Install it with `winget install Rustlang.Rustup`.
- The MSVC linker and Windows SDK, from *Visual Studio Build Tools* with the
  "Desktop development with C++" workload. rustup offers to install these.

```powershell
git clone https://github.com/RZ3M/DisplayControl
cd DisplayControl
cargo build --release
```

The binaries are written to `target\release\DisplayControl.exe` and `target\release\dcctl.exe`.

`res\app.ico` is generated by `tools\make-icon.ps1` (run it with `pwsh tools\make-icon.ps1`) if
you want to change the icon.

### Project layout

| Path | What it is |
|---|---|
| `src/main.rs` | Entry point of the tray app (GUI subsystem) |
| `src/bin/dcctl.rs` | The optional command-line tool |
| `src/app.rs` | Main window, message loop, tray events, shortcuts, state |
| `src/flyout.rs` | The flyout: layout, painting, mouse and keyboard handling |
| `src/osd.rs` | The on-screen indicator |
| `src/display.rs` | Display enumeration, HDR detection, SDR white level get/set |
| `src/ddc.rs` | DDC/CI (VCP 0x10) through dxva2 |
| `src/wmi.rs` | Built-in panel brightness through WMI |
| `src/nightlight.rs` | Windows Night light on/off |
| `src/worker.rs` | Background thread for the slow (DDC/CI, WMI) backends |
| `src/keys.rs` | Brightness keys (Raw Input HID), shortcut recording, key names |
| `src/tray.rs` | Notification-area icon and the hover-only scroll hook |
| `src/gfx.rs` | Back buffer, anti-aliased shapes, text, icon rendering |
| `src/theme.rs` | Light/dark palettes and the accent colour |
| `src/settings.rs` | Settings in the registry, Start with Windows |
| `res/` | Icon, application manifest, resource scripts (`app.rc` for the app, `dcctl.rc` for the CLI) |
| `docs/` | The project website (GitHub Pages) and the README screenshots |

## Troubleshooting

**The tray icon isn't visible.** Windows 11 puts new icons in the overflow menu (^). Pin it as
described in [Install](#install).

**A monitor shows "No DDC/CI response".** Turn on *DDC/CI* in the monitor's on-screen menu. Some
monitors call it something else or disable it in certain modes. DDC/CI also doesn't work through
some docks, KVMs and DisplayLink adapters. If the monitor supports HDR, turning on HDR in Windows
makes it controllable through SDR content brightness instead.

**On an HDR display, HDR games and videos don't change brightness.** That's expected. SDR content
brightness only affects SDR content (the desktop and normal apps). HDR content is mastered for
absolute brightness and is limited by the monitor.

**A shortcut is shown in red.** Another app has already registered that combination. Choose a
different one.

**The brightness keys do nothing.** See the note under
[Shortcuts and brightness keys](#shortcuts-and-brightness-keys). Bind a shortcut instead.

## Uninstall

1. Right-click the tray icon and turn off **Start with Windows**, then choose **Exit**.
2. Delete `DisplayControl.exe` (and `dcctl.exe` if you downloaded it).
3. Optionally delete the settings key `HKCU\Software\DisplayControl`.

## License

[MIT](LICENSE) © RZ3M
