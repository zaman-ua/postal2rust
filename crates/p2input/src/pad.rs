//! Gamepads through Linux evdev (`/dev/input/event*`). Buttons become POSTAL 2's `Joy1`..`Joy16`
//! keys in the game's own Xbox layout (`JoyButtons.ini`: d-pad 1-4, Start 5, Back 6, stick clicks
//! 7-8, LB/RB 9-10, LT/RT 11-12, A/B/X/Y 13-16), sticks the `JoyX`/`JoyY` (left) and `JoyU`/`JoyV`
//! (right) axes, so the `[Engine.Input]` bindings of `DefUser.ini` drive the game unchanged.
//!
//! Devices are looked up every two seconds, so a pad plugged in during play is picked up.
//! `P2GAME_PAD=0` turns gamepads off.

use crate::input::InputEvent;
use crate::keys::{Action, Key};
use std::fs::File;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::time::{Duration, Instant};

const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
const BTN_SOUTH: u16 = 0x130;

const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const ABS_Z: u16 = 2;
const ABS_RX: u16 = 3;
const ABS_RY: u16 = 4;
const ABS_RZ: u16 = 5;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;

/// Stick positions below this are noise: no axis events (the bindings have their own dead zone).
const QUIET: f32 = 0.02;
/// Analog triggers press their Joy key above this and release it below `TRIGGER_UP`.
const TRIGGER_DOWN: f32 = 0.35;
const TRIGGER_UP: f32 = 0.25;

/// `Joy` number (1-16) of an evdev button code, by position on the pad as on an Xbox one: bottom
/// face button A, right B, left X, top Y. `xpad` reports Xbox X (left) as 0x133 and Y (top) as
/// 0x134; drivers that follow the kernel's gamepad layout (BTN_NORTH = 0x133 is the top button, as
/// on the RG353V) have them the other way round.
fn joy_of_button(code: u16, xpad: bool) -> Option<u8> {
    Some(match code {
        0x130 => 13, // BTN_SOUTH: A
        0x131 => 14, // BTN_EAST: B
        0x133 => if xpad { 15 } else { 16 },
        0x134 => if xpad { 16 } else { 15 },
        0x136 => 9,  // BTN_TL: LB
        0x137 => 10, // BTN_TR: RB
        0x138 => 11, // BTN_TL2: LT as a button
        0x139 => 12, // BTN_TR2: RT as a button
        0x13a => 6,  // BTN_SELECT: Back / View
        0x13b => 5,  // BTN_START: Start / Menu
        0x13d => 7,  // BTN_THUMBL
        0x13e => 8,  // BTN_THUMBR
        0x220 => 1,  // BTN_DPAD_UP
        0x221 => 2,  // BTN_DPAD_DOWN
        0x222 => 3,  // BTN_DPAD_LEFT
        0x223 => 4,  // BTN_DPAD_RIGHT
        _ => return None,
    })
}

const fn ioc_read(nr: u64, size: u64) -> u64 {
    (2 << 30) | (size << 16) | ((b'E' as u64) << 8) | nr
}

unsafe extern "C" {
    fn ioctl(fd: i32, request: std::ffi::c_ulong, ...) -> i32;
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct AbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

fn abs_info(f: &File, code: u16) -> Option<AbsInfo> {
    let mut a = AbsInfo::default();
    // SAFETY: EVIOCGABS fills one `input_absinfo` (24 bytes) for a valid descriptor.
    let r = unsafe { ioctl(f.as_raw_fd(), ioc_read(0x40 + code as u64, 24) as _, &mut a as *mut AbsInfo) };
    (r >= 0 && a.maximum > a.minimum).then_some(a)
}

fn has_bit(f: &File, ev: u64, bit: u16) -> bool {
    let mut bits = [0u8; 96];
    // SAFETY: EVIOCGBIT writes at most `bits.len()` bytes.
    let r = unsafe { ioctl(f.as_raw_fd(), ioc_read(0x20 + ev, bits.len() as u64) as _, bits.as_mut_ptr()) };
    r > 0 && bits.get(bit as usize / 8).is_some_and(|b| b & (1 << (bit % 8)) != 0)
}

fn device_name(f: &File) -> String {
    let mut buf = [0u8; 128];
    // SAFETY: EVIOCGNAME writes at most `buf.len()` bytes.
    let r = unsafe { ioctl(f.as_raw_fd(), ioc_read(0x06, buf.len() as u64) as _, buf.as_mut_ptr()) };
    let n = if r > 0 { buf[..r as usize].iter().position(|&b| b == 0).unwrap_or(r as usize) } else { 0 };
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

struct Pad {
    path: String,
    file: File,
    /// Driven by `xpad` (Xbox face-button codes, see [`joy_of_button`]).
    xpad: bool,
    /// Ranges of the axes this pad has, by `ABS_*` code (0..=0x11).
    ranges: [Option<(f32, f32)>; 0x12],
    /// Joy keys down, bit n-1 for Joy n.
    buttons: u32,
    /// JoyX, JoyY, JoyU, JoyV in -1..1, up and right positive.
    sticks: [f32; 4],
    triggers: [f32; 2],
    hat: (i32, i32),
}

impl Pad {
    fn open(path: &str) -> Option<Pad> {
        let file = std::fs::OpenOptions::new().read(true).custom_flags(0o4000 /* O_NONBLOCK */).open(path).ok()?;
        if !has_bit(&file, EV_KEY as u64, BTN_SOUTH) {
            return None;
        }
        let mut ranges = [None; 0x12];
        for (code, r) in ranges.iter_mut().enumerate() {
            *r = abs_info(&file, code as u16).map(|a| (a.minimum as f32, a.maximum as f32));
        }
        let node = path.rsplit('/').next().unwrap_or_default();
        let xpad = std::fs::read_link(format!("/sys/class/input/{node}/device/device/driver")).is_ok_and(|d| d.ends_with("xpad"));
        println!("pad: {} ({path}{})", device_name(&file), if xpad { ", xpad" } else { "" });
        let mut pad = Pad { path: path.to_string(), file, xpad, ranges, buttons: 0, sticks: [0.0; 4], triggers: [0.0; 2], hat: (0, 0) };
        // Sticks resting off centre at plug-in time.
        for code in [ABS_X, ABS_Y, ABS_RX, ABS_RY] {
            if let Some(a) = abs_info(&pad.file, code) {
                pad.abs(code, a.value);
            }
        }
        Some(pad)
    }

    /// Reads what the device sent; false once it is gone.
    fn read(&mut self) -> bool {
        let mut buf = [0u8; 24 * 64];
        loop {
            match self.file.read(&mut buf) {
                Ok(0) => return false,
                Ok(n) => {
                    for ev in buf[..n].chunks_exact(24) {
                        let kind = u16::from_ne_bytes([ev[16], ev[17]]);
                        let code = u16::from_ne_bytes([ev[18], ev[19]]);
                        let value = i32::from_ne_bytes([ev[20], ev[21], ev[22], ev[23]]);
                        match kind {
                            EV_KEY => self.key(code, value != 0),
                            EV_ABS => self.abs(code, value),
                            _ => {}
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return true,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
    }

    fn key(&mut self, code: u16, down: bool) {
        if let Some(n) = joy_of_button(code, self.xpad) {
            self.set(n, down);
        }
    }

    fn set(&mut self, joy: u8, down: bool) {
        let bit = 1u32 << (joy - 1);
        if down { self.buttons |= bit } else { self.buttons &= !bit }
    }

    fn abs(&mut self, code: u16, value: i32) {
        let Some(Some((lo, hi))) = self.ranges.get(code as usize).copied() else { return };
        let unit = (value as f32 - lo) / (hi - lo);
        let centred = (unit * 2.0 - 1.0).clamp(-1.0, 1.0);
        match code {
            ABS_X => self.sticks[0] = centred,
            ABS_Y => self.sticks[1] = -centred,
            ABS_RX => self.sticks[2] = centred,
            ABS_RY => self.sticks[3] = -centred,
            ABS_Z | ABS_RZ => {
                let i = usize::from(code == ABS_RZ);
                self.triggers[i] = unit.clamp(0.0, 1.0);
                let joy = 11 + i as u8;
                let down = self.buttons & (1 << (joy - 1)) != 0;
                if !down && self.triggers[i] > TRIGGER_DOWN {
                    self.set(joy, true);
                } else if down && self.triggers[i] < TRIGGER_UP {
                    self.set(joy, false);
                }
            }
            ABS_HAT0X | ABS_HAT0Y => {
                let v = value.signum();
                if code == ABS_HAT0X { self.hat.0 = v } else { self.hat.1 = v }
                self.set(3, self.hat.0 < 0);
                self.set(4, self.hat.0 > 0);
                self.set(1, self.hat.1 < 0);
                self.set(2, self.hat.1 > 0);
            }
            _ => {}
        }
    }
}

/// All connected gamepads, read once a frame.
pub struct Pads {
    pads: Vec<Pad>,
    next_scan: Instant,
    /// Joy keys the game was told are down.
    down: u32,
    /// Start and Back/Select are held together: the player wants out (handhelds have no keyboard).
    quit: bool,
    enabled: bool,
}

impl Default for Pads {
    fn default() -> Pads {
        Pads::new()
    }
}

impl Pads {
    pub fn new() -> Pads {
        let enabled = cfg!(target_os = "linux") && std::env::var("P2GAME_PAD").map_or(true, |v| v != "0");
        Pads { pads: Vec::new(), next_scan: Instant::now(), down: 0, quit: false, enabled }
    }

    fn scan(&mut self) {
        let Ok(dir) = std::fs::read_dir("/dev/input") else { return };
        for entry in dir.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !name.starts_with("event") {
                continue;
            }
            let path = format!("/dev/input/{name}");
            if self.pads.iter().any(|p| p.path == path) {
                continue;
            }
            if let Some(pad) = Pad::open(&path) {
                self.pads.push(pad);
            }
        }
    }

    /// Whether Start and Back/Select were pressed together (quit the game).
    pub fn quit_wanted(&self) -> bool {
        self.quit
    }

    /// Input events since the last call: Joy key presses and releases, and one `IST_Axis` event
    /// per stick axis that is off centre (the stick position is the event's delta).
    pub fn events(&mut self) -> Vec<InputEvent> {
        let mut out = Vec::new();
        if !self.enabled {
            return out;
        }
        let now = Instant::now();
        if now >= self.next_scan {
            self.next_scan = now + Duration::from_secs(2);
            self.scan();
        }
        self.pads.retain_mut(|p| {
            let alive = p.read();
            if !alive {
                println!("pad: {} gone", p.path);
            }
            alive
        });
        let buttons = self.pads.iter().fold(0, |b, p| b | p.buttons);
        let changed = buttons ^ self.down;
        for n in 1..=16u8 {
            let bit = 1u32 << (n - 1);
            if changed & bit != 0 {
                let Some(key) = Key::joy(n) else { continue };
                let action = if buttons & bit != 0 { Action::Press } else { Action::Release };
                out.push(InputEvent { key, action, delta: 0.0 });
            }
        }
        self.down = buttons;
        // Joy5 = Start, Joy6 = Back/Select.
        if buttons & 0b11_0000 == 0b11_0000 && !self.quit {
            println!("pad: Start+Select, quitting");
            self.quit = true;
        }
        for (i, key) in [Key::JOY_X, Key::JOY_Y, Key::JOY_U, Key::JOY_V].into_iter().enumerate() {
            // The pad pushed furthest wins when several are connected.
            let v = self.pads.iter().map(|p| p.sticks[i]).fold(0.0f32, |a, b| if b.abs() > a.abs() { b } else { a });
            if v.abs() > QUIET {
                out.push(InputEvent { key, action: Action::Axis, delta: v });
            }
        }
        out
    }
}
