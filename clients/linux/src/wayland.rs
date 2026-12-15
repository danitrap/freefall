//! Pin the initially focused Niri output. Never substitute a full desktop
//! for a missing output or a private capture.
use freefall_client_core::{
    backend::{Accessibility, AxAction, Capture, Frame, Input},
    lines::Button,
    plan::PlannedEvent,
    privacy::{AxNode, CapturePlan, TargetBinding, WindowInfo},
    protocol::{AxElement, DisplayInfo, Mode},
};
use serde_json::Value;
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointerOp {
    Move {
        x: u32,
        y: u32,
        extent_x: u32,
        extent_y: u32,
    },
    Button {
        button: Button,
        pressed: bool,
    },
    Scroll {
        horizontal: bool,
        discrete: i32,
    },
}

pub trait Tools {
    fn call(&self, tool: &str, args: &[&str], stdin: &[u8]) -> Result<Vec<u8>, String>;
    fn pointer(&self, output: &str, ops: &[PointerOp]) -> Result<(), String>;
}

#[derive(Clone)]
pub struct System;
impl Tools for System {
    fn call(&self, tool: &str, args: &[&str], stdin: &[u8]) -> Result<Vec<u8>, String> {
        let mut child = Command::new("timeout")
            .args(["5s", tool])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("timeout / {tool}: {e}"))?;
        let stdin_buf = stdin.to_vec();
        let mut child_stdin = child.stdin.take().unwrap();
        let writer = std::thread::spawn(move || child_stdin.write_all(&stdin_buf));
        let result = child.wait_with_output().map_err(|e| e.to_string())?;
        let written = writer.join().map_err(|_| format!("{tool} stdin writer failed"))?;
        if !result.status.success() || written.is_err() {
            return Err(format!("{tool} failed or timed out"));
        }
        Ok(result.stdout)
    }

    fn pointer(&self, output: &str, ops: &[PointerOp]) -> Result<(), String> {
        let mut stream = connect_wayland()?;
        send_pointer_ops(&mut stream, output, ops)
    }
}

fn connect_wayland() -> Result<UnixStream, String> {
    let display = std::env::var("WAYLAND_DISPLAY")
        .ok()
        .filter(|s| !s.is_empty())
        .ok_or("WAYLAND_DISPLAY is not set")?;
    let path = if display.starts_with('/') {
        PathBuf::from(display)
    } else {
        let runtime = std::env::var("XDG_RUNTIME_DIR")
            .ok()
            .filter(|s| !s.is_empty())
            .ok_or("XDG_RUNTIME_DIR is not set")?;
        PathBuf::from(runtime).join(display)
    };
    let stream = UnixStream::connect(&path).map_err(|e| format!("Wayland socket: {e}"))?;
    let timeout = Some(Duration::from_secs(5));
    stream
        .set_read_timeout(timeout)
        .map_err(|e| format!("Wayland read timeout: {e}"))?;
    stream
        .set_write_timeout(timeout)
        .map_err(|e| format!("Wayland write timeout: {e}"))?;
    Ok(stream)
}

fn wl_write_msg(w: &mut impl Write, object_id: u32, opcode: u16, payload: &[u8]) -> Result<(), String> {
    let total = 8 + payload.len();
    let header = [
        object_id.to_ne_bytes(),
        (((total as u32) << 16) | u32::from(opcode)).to_ne_bytes(),
    ];
    w.write_all(&header[0]).map_err(|e| e.to_string())?;
    w.write_all(&header[1]).map_err(|e| e.to_string())?;
    w.write_all(payload).map_err(|e| e.to_string())
}

fn wl_push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_ne_bytes());
}

fn wl_push_str(buf: &mut Vec<u8>, s: &str) {
    let len = s.len() + 1;
    wl_push_u32(buf, len as u32);
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

fn wl_read_u32(b: &[u8], off: usize) -> Option<u32> {
    let slice: [u8; 4] = b.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_ne_bytes(slice))
}

fn wl_read_str(b: &[u8], off: usize) -> Option<(&str, usize)> {
    let len = wl_read_u32(b, off)? as usize;
    if len == 0 {
        return None;
    }
    let padded = (len + 3) & !3;
    let raw = b.get(off + 4..off + 4 + len - 1)?;
    let _ = b.get(off + 4..off + 4 + padded)?;
    let s = std::str::from_utf8(raw).ok()?;
    Some((s, off + 4 + padded))
}

fn wl_read_msg(r: &mut impl Read) -> Result<(u32, u16, Vec<u8>), String> {
    let mut hdr = [0u8; 8];
    r.read_exact(&mut hdr)
        .map_err(|e| format!("Wayland read: {e}"))?;
    let object_id = u32::from_ne_bytes(hdr[0..4].try_into().unwrap());
    let sz_op = u32::from_ne_bytes(hdr[4..8].try_into().unwrap());
    let size = (sz_op >> 16) as usize;
    let opcode = (sz_op & 0xffff) as u16;
    if size < 8 || size > 65536 {
        return Err("invalid Wayland message size".into());
    }
    let mut payload = vec![0u8; size - 8];
    r.read_exact(&mut payload)
        .map_err(|e| format!("Wayland payload: {e}"))?;
    Ok((object_id, opcode, payload))
}

fn wl_bind(
    w: &mut impl Write,
    registry_id: u32,
    name: u32,
    interface: &str,
    version: u32,
    new_id: u32,
) -> Result<(), String> {
    let mut p = Vec::new();
    wl_push_u32(&mut p, name);
    wl_push_str(&mut p, interface);
    wl_push_u32(&mut p, version);
    wl_push_u32(&mut p, new_id);
    wl_write_msg(w, registry_id, 0, &p)
}

fn wl_sync(w: &mut impl Write, callback_id: u32) -> Result<(), String> {
    wl_write_msg(w, 1, 0, &callback_id.to_ne_bytes())
}

fn wl_display_error(payload: &[u8]) -> String {
    let msg = wl_read_str(payload, 8)
        .map(|(s, _)| s)
        .unwrap_or("protocol error");
    format!("Wayland display error: {msg}")
}

/// Inject pointer operations on `target_output` via `zwlr_virtual_pointer_manager_v1` v2.
pub fn send_pointer_ops<S: Read + Write>(
    stream: &mut S,
    target_output: &str,
    ops: &[PointerOp],
) -> Result<(), String> {
    if ops.is_empty() {
        return Ok(());
    }
    // wl_display(1).get_registry(2) + sync(3)
    wl_write_msg(stream, 1, 1, &2u32.to_ne_bytes())?;
    wl_sync(stream, 3)?;
    stream.flush().map_err(|e| e.to_string())?;

    let mut mgr: Option<(u32, u32)> = None;
    let mut wl_outputs: Vec<u32> = Vec::new();
    loop {
        let (oid, op, payload) = wl_read_msg(stream)?;
        if oid == 1 && op == 0 {
            return Err(wl_display_error(&payload));
        }
        if oid == 2 && op == 0 {
            if let Some(name) = wl_read_u32(&payload, 0)
                && let Some((iface, next)) = wl_read_str(&payload, 4)
                && let Some(ver) = wl_read_u32(&payload, next)
            {
                if iface == "zwlr_virtual_pointer_manager_v1" {
                    mgr = Some((name, ver));
                } else if iface == "wl_output" && ver >= 4 {
                    wl_outputs.push(name);
                }
            }
        } else if oid == 3 && op == 0 {
            break;
        }
    }

    let (mgr_name, mgr_ver) = mgr.ok_or("compositor lacks zwlr_virtual_pointer_manager_v1")?;
    if mgr_ver < 2 {
        return Err("zwlr_virtual_pointer_manager_v1 v2 required".into());
    }
    if wl_outputs.is_empty() {
        return Err("no wl_output v4 globals".into());
    }

    let mut next_id = 4u32;
    let mut bound_outputs = Vec::with_capacity(wl_outputs.len());
    for name in wl_outputs {
        let id = next_id;
        next_id += 1;
        wl_bind(stream, 2, name, "wl_output", 4, id)?;
        bound_outputs.push(id);
    }
    let out_sync = next_id;
    next_id += 1;
    wl_sync(stream, out_sync)?;
    stream.flush().map_err(|e| e.to_string())?;

    let mut matched_output = None;
    loop {
        let (oid, op, payload) = wl_read_msg(stream)?;
        if oid == 1 && op == 0 {
            return Err(wl_display_error(&payload));
        }
        if op == 4
            && bound_outputs.contains(&oid)
            && let Some((name, _)) = wl_read_str(&payload, 0)
            && name == target_output
        {
            matched_output = Some(oid);
        } else if oid == out_sync && op == 0 {
            break;
        }
    }
    let output_id =
        matched_output.ok_or_else(|| format!("Wayland output {target_output} not found"))?;

    let mgr_id = next_id;
    next_id += 1;
    wl_bind(
        stream,
        2,
        mgr_name,
        "zwlr_virtual_pointer_manager_v1",
        2,
        mgr_id,
    )?;

    let ptr_id = next_id;
    next_id += 1;
    // zwlr_virtual_pointer_manager_v1.create_virtual_pointer_with_output (opcode 2)
    let mut p = Vec::with_capacity(12);
    wl_push_u32(&mut p, 0); // seat = null (default seat)
    wl_push_u32(&mut p, output_id);
    wl_push_u32(&mut p, ptr_id);
    wl_write_msg(stream, mgr_id, 2, &p)?;

    let start = Instant::now();
    for (i, op) in ops.iter().enumerate() {
        let time = start.elapsed().as_millis() as u32 + i as u32;
        match *op {
            PointerOp::Move {
                x,
                y,
                extent_x,
                extent_y,
            } => {
                // motion_absolute (opcode 1)
                let mut m = Vec::with_capacity(20);
                wl_push_u32(&mut m, time);
                wl_push_u32(&mut m, x);
                wl_push_u32(&mut m, y);
                wl_push_u32(&mut m, extent_x);
                wl_push_u32(&mut m, extent_y);
                wl_write_msg(stream, ptr_id, 1, &m)?;
                wl_write_msg(stream, ptr_id, 4, &[])?; // frame
            }
            PointerOp::Button { button, pressed } => {
                // button (opcode 2): evdev BTN_LEFT/RIGHT/MIDDLE
                let code = match button {
                    Button::Left => 0x110,
                    Button::Right => 0x111,
                    Button::Middle => 0x112,
                };
                let mut b = Vec::with_capacity(12);
                wl_push_u32(&mut b, time);
                wl_push_u32(&mut b, code);
                wl_push_u32(&mut b, u32::from(pressed));
                wl_write_msg(stream, ptr_id, 2, &b)?;
                wl_write_msg(stream, ptr_id, 4, &[])?; // frame
            }
            PointerOp::Scroll {
                horizontal,
                discrete,
            } => {
                // axis_source(wheel=0) (opcode 5) + axis_discrete (opcode 7) + frame (opcode 4)
                wl_write_msg(stream, ptr_id, 5, &0u32.to_ne_bytes())?;
                let value = discrete.saturating_mul(15 * 256); // wl_fixed 24.8 (15.0 per detent)
                let mut a = Vec::with_capacity(16);
                wl_push_u32(&mut a, time);
                wl_push_u32(&mut a, u32::from(horizontal));
                wl_push_u32(&mut a, value as u32);
                wl_push_u32(&mut a, discrete as u32);
                wl_write_msg(stream, ptr_id, 7, &a)?;
                wl_write_msg(stream, ptr_id, 4, &[])?; // frame
            }
        }
    }

    // destroy virtual pointer (opcode 8) and manager (opcode 1), then sync
    wl_write_msg(stream, ptr_id, 8, &[])?;
    wl_write_msg(stream, mgr_id, 1, &[])?;
    let done_sync = next_id;
    wl_sync(stream, done_sync)?;
    stream.flush().map_err(|e| e.to_string())?;

    loop {
        let (oid, op, payload) = wl_read_msg(stream)?;
        if oid == 1 && op == 0 {
            return Err(wl_display_error(&payload));
        }
        if oid == done_sync && op == 0 {
            break;
        }
    }
    Ok(())
}

#[derive(Clone, PartialEq)]
struct Output {
    name: String,
    rect: [f64; 4],
    scale: f64,
}

fn focused(tools: &impl Tools) -> Result<Output, String> {
    let raw = tools.call("niri", &["msg", "-j", "focused-output"], &[])?;
    let o: Value = serde_json::from_slice(&raw).map_err(|_| "invalid Niri focused output")?;
    if !o.is_object() {
        return Err("no focused output".into());
    }
    let name = o["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("missing output name")?
        .to_owned();
    let logical = &o["logical"];
    let mut rect = [0.; 4];
    for (i, k) in ["x", "y", "width", "height"].iter().enumerate() {
        rect[i] = logical[*k].as_i64().ok_or("bad output geometry")? as f64;
    }
    let scale = logical["scale"]
        .as_f64()
        .filter(|s| *s > 0.)
        .ok_or("bad scale")?;
    if rect[2] < 2. || rect[3] < 2. {
        return Err("empty output".into());
    }
    Ok(Output { name, rect, scale })
}

#[derive(Clone)]
pub struct Desktop<T> {
    pub tools: T,
    output: Output,
    use_ppm: bool,
}
impl<T: Tools> Desktop<T> {
    pub fn new(tools: T) -> Result<Self, String> {
        let output = focused(&tools)?;
        Ok(Self {
            tools,
            output,
            use_ppm: false,
        })
    }
    fn stable(&self) -> Result<(), String> {
        if focused(&self.tools)? != self.output {
            return Err("focused output changed, restart the session".into());
        }
        Ok(())
    }
}

// Read actual dimensions, including any fractional-scale rounding by grim.
fn jpeg_size(data: &[u8]) -> Option<(u32, u32)> {
    let mut b = data.strip_prefix(&[255, 216])?;
    while b.len() >= 9 && b[0] == 255 {
        let n = u16::from_be_bytes([b[2], b[3]]) as usize;
        if n < 2 || n + 2 > b.len() {
            return None;
        }
        match b[1] {
            0xc0..=0xc2 if n >= 8 => {
                let h = u16::from_be_bytes([b[5], b[6]]) as u32;
                let w = u16::from_be_bytes([b[7], b[8]]) as u32;
                return (w > 0 && h > 0 && w.max(h) <= 1281).then_some((w, h));
            }
            0xda | 0xd9 => return None,
            _ => b = &b[n + 2..],
        }
    }
    None
}
impl<T: Tools> Capture for Desktop<T> {
    fn displays(&self) -> Vec<DisplayInfo> {
        let [x, y, width_pt, height_pt] = self.output.rect;
        vec![DisplayInfo {
            id: 1,
            origin: [x, y],
            width_pt,
            height_pt,
            scale: self.output.scale,
        }]
    }
    fn display_bounds(&self, id: u32) -> Option<[f64; 4]> {
        (id == 1).then_some(self.output.rect)
    }
    fn windows(&self) -> Vec<WindowInfo> {
        vec![]
    }
    fn grab(&mut self, id: u32, p: &CapturePlan) -> Result<Frame, String> {
        if p.keep.is_some() || p.windows.is_some() || self.display_bounds(id) != Some(p.region) {
            return Err("only a single full output is supported".into());
        }
        self.stable()?;
        let scale = self.output.scale.min(1280. / p.region[2].max(p.region[3]));
        let scale_s = scale.to_string();
        let jpeg = if self.use_ppm {
            let ppm = self.tools.call(
                "grim",
                &["-o", &self.output.name, "-s", &scale_s, "-t", "ppm", "-"],
                &[],
            )?;
            self.tools.call("cjpeg", &["-quality", "80"], &ppm)?
        } else {
            match self.tools.call(
                "grim",
                &["-o", &self.output.name, "-s", &scale_s, "-t", "jpeg", "-"],
                &[],
            ) {
                Ok(jpeg) => jpeg,
                Err(_) => {
                    let ppm = self.tools.call(
                        "grim",
                        &["-o", &self.output.name, "-s", &scale_s, "-t", "ppm", "-"],
                        &[],
                    )?;
                    let jpeg = self.tools.call("cjpeg", &["-quality", "80"], &ppm)?;
                    self.use_ppm = true;
                    jpeg
                }
            }
        };
        let (width, height) = jpeg_size(&jpeg).ok_or("invalid grim JPEG")?;
        if (width as f64 - p.region[2] * scale).abs() > 1.
            || (height as f64 - p.region[3] * scale).abs() > 1.
        {
            return Err("unexpected frame dimensions".into());
        }
        self.stable()?;
        Ok(Frame {
            jpeg,
            width,
            height,
            owner: None,
        })
    }
}
fn key(k: &str) -> Result<(&str, bool), String> {
    Ok(match k {
        "cmd" | "command" | "ctrl" | "control" => ("ctrl", true),
        "option" | "alt" => ("alt", true),
        "shift" => ("shift", true),
        "super" | "meta" => ("logo", true),
        "return" | "enter" => ("Return", false),
        "escape" | "esc" => ("Escape", false),
        "backspace" | "delete" => ("BackSpace", false),
        "forwarddelete" => ("Delete", false),
        "left" => ("Left", false),
        "right" => ("Right", false),
        "up" => ("Up", false),
        "down" => ("Down", false),
        "space" => ("space", false),
        "tab" => ("Tab", false),
        "home" => ("Home", false),
        "end" => ("End", false),
        "pageup" => ("Page_Up", false),
        "pagedown" => ("Page_Down", false),
        s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => (s, false),
        _ => return Err("unsupported keysym".into()),
    })
}
fn niri_shortcut<'a>(events: &'a [PlannedEvent]) -> Option<Vec<&'a str>> {
    use PlannedEvent::*;
    let [KeyDown { key: m1 }, KeyDown { key: k1 }, KeyUp { key: k2 }, KeyUp { key: m2 }] = events
    else {
        return None;
    };
    if !matches!(m1.as_str(), "super" | "meta") || m1 != m2 || k1 != k2 {
        return None;
    }
    Some(match k1.as_str() {
        "space" => vec!["msg", "action", "spawn", "--", "vicinae", "toggle"],
        "o" => vec!["msg", "action", "toggle-overview"],
        "left" | "h" => vec!["msg", "action", "focus-column-left"],
        "right" | "l" => vec!["msg", "action", "focus-column-right"],
        "up" | "k" => vec!["msg", "action", "focus-window-or-workspace-up"],
        "down" | "j" => vec!["msg", "action", "focus-window-or-workspace-down"],
        "f" => vec!["msg", "action", "maximize-column"],
        "c" => vec!["msg", "action", "close-window"],
        n if n.len() == 1 && matches!(n.as_bytes()[0], b'1'..=b'9') => {
            vec!["msg", "action", "focus-workspace", n]
        }
        _ => return None,
    })
}

impl<T: Tools> Input for Desktop<T> {
    fn name(&self) -> &'static str {
        "niri-wtype"
    }
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        use PlannedEvent::*;
        if mode != Mode::Drive || target.is_some() || events.is_empty() {
            return Err("requires unbound drive mode".into());
        }
        self.stable()?;
        match events {
            [Unicode { text }] => {
                self.tools.call("wtype", &["-"], text.as_bytes())?;
            }
            [Sleep { ms }] if *ms <= 10000 => std::thread::sleep(Duration::from_millis(*ms)),
            [KeyDown { .. }, ..] => {
                if let Some(niri_args) = niri_shortcut(events) {
                    self.tools.call("niri", &niri_args, &[])?;
                    return Ok(self.name());
                }
                let mut args = vec![];
                let mut held = Vec::new();
                for e in events {
                    let (k, down) = match e {
                        KeyDown { key } => (key, true),
                        KeyUp { key } => (key, false),
                        _ => return Err("mixed keyboard sequence".into()),
                    };
                    let (sym, modifier) = key(k)?;
                    if down {
                        held.push(sym)
                    } else if held.pop() != Some(sym) {
                        return Err("unmatched key".into());
                    }
                    args.extend([
                        match (modifier, down) {
                            (true, true) => "-M",
                            (true, false) => "-m",
                            (false, true) => "-P",
                            _ => "-p",
                        },
                        sym,
                    ]);
                }
                if !held.is_empty() {
                    return Err("persistent holds unsupported".into());
                }
                self.tools.call("wtype", &args, &[])?;
            }
            _ => {
                let mut ops = Vec::new();
                let [ox, oy, w, h] = self.output.rect;
                let extent_x = w.round() as u32;
                let extent_y = h.round() as u32;
                for e in events {
                    match e {
                        MouseMove { x, y }
                            if (ox..ox + w).contains(x) && (oy..oy + h).contains(y) =>
                        {
                            let rel_x = (x - ox).floor().clamp(0.0, w - 1.0) as u32;
                            let rel_y = (y - oy).floor().clamp(0.0, h - 1.0) as u32;
                            ops.push(PointerOp::Move {
                                x: rel_x,
                                y: rel_y,
                                extent_x,
                                extent_y,
                            });
                        }
                        MouseDown { button } | MouseUp { button } => {
                            ops.push(PointerOp::Button {
                                button: *button,
                                pressed: matches!(e, MouseDown { .. }),
                            });
                        }
                        Scroll { dx, dy } => {
                            for (delta, horizontal) in [(*dx, true), (*dy, false)] {
                                if delta == 0 {
                                    continue;
                                }
                                // Match the native client's 40 pixels per wheel notch.
                                let ticks = ((delta.unsigned_abs() as f64 / 40.).round() as i32)
                                    .clamp(1, 20);
                                let discrete = if delta > 0 { ticks } else { -ticks };
                                ops.push(PointerOp::Scroll {
                                    horizontal,
                                    discrete,
                                });
                            }
                        }
                        _ => return Err("unsupported input or coordinate".into()),
                    }
                }
                if !ops.is_empty() {
                    self.tools.pointer(&self.output.name, &ops)?;
                }
            }
        }
        Ok(self.name())
    }
}

pub struct NoAx;
impl Accessibility for NoAx {
    fn tree(&mut self, _: TargetBinding, _: [f64; 4], _: [u32; 2]) -> Result<Vec<AxNode>, String> {
        Err("AT-SPI unavailable".into())
    }
    fn act(
        &mut self,
        _: TargetBinding,
        _: &AxElement,
        _: &AxAction,
    ) -> Result<&'static str, String> {
        Err("AT-SPI unavailable".into())
    }
}
