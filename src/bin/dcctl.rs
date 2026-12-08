//! `dcctl`: the optional command-line companion of the DisplayControl tray app, using
//! the same backends. For scripts, Stream Deck buttons, scheduled tasks and so on.

use std::process::ExitCode;

use display_control::app::{self, Command};
use display_control::ddc::Ddc;
use display_control::display::{self, Backend, Display, Status};
use display_control::settings::Settings;
use display_control::wmi::Wmi;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Console::GetConsoleProcessList;

const USAGE: &str = "\
dcctl - optional command-line tool for DisplayControl (for scripts and automation)

USAGE:
    dcctl list                      List displays, how they are controlled and their brightness
    dcctl get  [-d N]               Print brightness (0-100)
    dcctl set  VALUE [-d N]         Set brightness to VALUE (0-100)
    dcctl up   [AMOUNT] [-d N]      Raise brightness (default: the step size from Settings)
    dcctl down [AMOUNT] [-d N]      Lower brightness (default: the step size from Settings)

    dcctl open | settings | close   Show / hide the running tray app's flyout
    dcctl quit                      Exit the running tray app

OPTIONS:
    -d, --display N                 Only display N (as numbered by `dcctl list`); default: all

HDR displays use the Windows \"SDR content brightness\" (0-100 = 80-480 nits).
SDR external monitors use DDC/CI; built-in panels use Windows brightness.
";

/// Shown when dcctl.exe is double-clicked instead of run from a terminal.
const DOUBLE_CLICKED: &str = "\
This is dcctl, the optional command-line tool of DisplayControl.

To change brightness with the mouse or keyboard, run DisplayControl.exe instead:
it lives in the notification area (bottom-right of the taskbar).

dcctl is for scripts, Stream Deck buttons, scheduled tasks and similar, used from
a terminal, for example:  dcctl set 50

";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() && own_console() {
        print!("{DOUBLE_CLICKED}{USAGE}\nPress Enter to close.");
        let _ = std::io::stdin().read_line(&mut String::new());
        return ExitCode::SUCCESS;
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("dcctl: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let mut positional: Vec<&str> = Vec::new();
    let mut only: Option<usize> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-d" | "--display" => {
                let n = it.next().ok_or("--display needs a number")?;
                only = Some(n.parse::<usize>().map_err(|_| format!("bad display number: {n}"))?);
            }
            "-h" | "--help" | "help" => {
                print!("{USAGE}");
                return Ok(());
            }
            other => positional.push(other),
        }
    }

    match positional.as_slice() {
        [] => {
            print!("{USAGE}");
            Ok(())
        }
        ["list" | "ls"] => list(),
        ["get"] => get(only),
        ["set", v] => set(parse_value(v)?, only),
        ["up"] => adjust(Settings::load().step as i32, only),
        ["up", n] => adjust(parse_value(n)? as i32, only),
        ["down"] => adjust(-(Settings::load().step as i32), only),
        ["down", n] => adjust(-(parse_value(n)? as i32), only),
        ["open"] => command(Command::Open),
        ["settings"] => command(Command::Settings),
        ["close"] => command(Command::Close),
        ["quit" | "exit"] => command(Command::Quit),
        _ => Err(format!("unknown command: {}\n\n{USAGE}", positional.join(" "))),
    }
}

/// True when this process is alone on its console, i.e. Windows opened a console window
/// just for it (double-clicked in Explorer) rather than it running inside a terminal.
fn own_console() -> bool {
    let mut pids = [0u32; 2];
    unsafe { GetConsoleProcessList(&mut pids) == 1 }
}

fn parse_value(s: &str) -> Result<u32, String> {
    let v: u32 = s.trim_end_matches('%').parse().map_err(|_| format!("not a number: {s}"))?;
    if v > 100 {
        return Err(format!("value must be 0-100, got {v}"));
    }
    Ok(v)
}

fn command(cmd: Command) -> Result<(), String> {
    if app::send_command(cmd) { Ok(()) } else { Err("DisplayControl is not running".into()) }
}

/// A display with its resolved backend (built-in panels may fall back to SDR white level).
struct Target {
    index: usize,
    display: Display,
    backend: Option<Backend>,
    wmi: Option<Wmi>,
}

fn targets(only: Option<usize>) -> Result<Vec<Target>, String> {
    let all = display::enumerate();
    if all.is_empty() {
        return Err("no active displays found".into());
    }
    if let Some(n) = only {
        if n == 0 || n > all.len() {
            return Err(format!("display {n} doesn't exist (1-{})", all.len()));
        }
    }
    let mut com = false;
    let mut out = Vec::new();
    for (i, d) in all.into_iter().enumerate() {
        if only.is_some_and(|n| n != i + 1) {
            continue;
        }
        let mut wmi = None;
        let backend = if d.internal {
            if !com {
                com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
            }
            wmi = Wmi::connect().filter(|w| w.get().is_some());
            if wmi.is_some() {
                Some(Backend::Internal)
            } else if d.hdr {
                Some(Backend::Sdr)
            } else {
                None
            }
        } else if d.backend == Backend::Sdr && d.status == Status::Unsupported {
            None
        } else {
            Some(d.backend)
        };
        out.push(Target { index: i + 1, display: d, backend, wmi });
    }
    Ok(out)
}

fn read(t: &Target) -> Option<u32> {
    let d = &t.display;
    match t.backend? {
        Backend::Sdr => display::sdr_get(d.adapter, d.target),
        Backend::Ddc => Ddc::open(d.hmon).map(|(_, v)| v),
        Backend::Internal => t.wmi.as_ref()?.get(),
    }
}

fn write(t: &Target, v: u32) -> bool {
    let d = &t.display;
    match t.backend {
        Some(Backend::Sdr) => display::sdr_set(d.adapter, d.target, v),
        Some(Backend::Ddc) => Ddc::open(d.hmon).is_some_and(|(c, _)| c.set(v)),
        Some(Backend::Internal) => t.wmi.as_ref().is_some_and(|w| w.set(v)),
        None => false,
    }
}

fn mode(t: &Target) -> &'static str {
    match t.backend {
        Some(Backend::Sdr) => "HDR - SDR content brightness",
        Some(Backend::Ddc) => "DDC/CI",
        Some(Backend::Internal) => "Built-in (Windows brightness)",
        None => "not adjustable",
    }
}

fn list() -> Result<(), String> {
    println!("{:<3} {:<24} {:<32} BRIGHTNESS", "#", "DISPLAY", "CONTROLLED VIA");
    for t in targets(None)? {
        let value = match read(&t) {
            Some(v) if t.backend == Some(Backend::Sdr) => format!("{v:>3}  ({} nits SDR white)", display::value_to_nits(v)),
            Some(v) => format!("{v:>3}"),
            None if t.backend == Some(Backend::Ddc) => "  -  (no DDC/CI reply)".into(),
            None => "  -".into(),
        };
        println!("{:<3} {:<24} {:<32} {value}", t.index, t.display.name, mode(&t));
    }
    Ok(())
}

fn get(only: Option<usize>) -> Result<(), String> {
    let ts = targets(only)?;
    let single = ts.len() == 1;
    for t in &ts {
        match read(t) {
            Some(v) if single => println!("{v}"),
            Some(v) => println!("{}: {v}", t.display.name),
            None => println!("{}: -", t.display.name),
        }
    }
    Ok(())
}

fn set(v: u32, only: Option<usize>) -> Result<(), String> {
    let mut any = false;
    for t in targets(only)? {
        if write(&t, v) {
            any = true;
            println!("{}: {v}", t.display.name);
        } else {
            eprintln!("{}: not adjustable ({})", t.display.name, mode(&t));
        }
    }
    finish(any)
}

fn adjust(delta: i32, only: Option<usize>) -> Result<(), String> {
    let mut any = false;
    for t in targets(only)? {
        let Some(cur) = read(&t) else {
            eprintln!("{}: not adjustable ({})", t.display.name, mode(&t));
            continue;
        };
        let v = (cur as i32 + delta).clamp(0, 100) as u32;
        if write(&t, v) {
            any = true;
            println!("{}: {cur} -> {v}", t.display.name);
        }
    }
    finish(any)
}

fn finish(changed: bool) -> Result<(), String> {
    if !changed {
        return Err("no display was changed".into());
    }
    // Let a running tray app pick up the new values.
    app::send_command(Command::Refresh);
    Ok(())
}
