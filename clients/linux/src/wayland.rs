//! Pin the initially focused Sway output. Never substitute a full desktop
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
    io::Write,
    process::{Command, Stdio},
    time::Duration,
};

pub trait Tools {
    fn call(&self, tool: &str, args: &[&str], stdin: &[u8]) -> Result<Vec<u8>, String>;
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
        let written = child.stdin.take().unwrap().write_all(stdin);
        let result = child.wait_with_output().map_err(|e| e.to_string())?;
        if !result.status.success() || written.is_err() {
            return Err(format!("{tool} failed or timed out"));
        }
        Ok(result.stdout)
    }
}
#[derive(Clone, PartialEq)]
struct Output {
    name: String,
    rect: [f64; 4],
    scale: f64,
}

fn focused(tools: &impl Tools) -> Result<Output, String> {
    let raw = tools.call("swaymsg", &["-r", "-t", "get_outputs"], &[])?;
    let list: Vec<Value> = serde_json::from_slice(&raw).map_err(|_| "invalid Sway output list")?;
    let o = list
        .iter()
        .find(|o| o["active"] == true && o["focused"] == true)
        .ok_or("no focused output")?;
    let name = o["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("missing output name")?
        .to_owned();
    let mut rect = [0.; 4];
    for (i, k) in ["x", "y", "width", "height"].iter().enumerate() {
        rect[i] = o["rect"][*k].as_i64().ok_or("bad output geometry")? as f64;
    }
    let scale = o["scale"].as_f64().filter(|s| *s > 0.).ok_or("bad scale")?;
    if rect[2] < 2. || rect[3] < 2. {
        return Err("empty output".into());
    }
    Ok(Output { name, rect, scale })
}
#[derive(Clone)]
pub struct Desktop<T> {
    pub tools: T,
    output: Output,
}
impl<T: Tools> Desktop<T> {
    pub fn new(tools: T) -> Result<Self, String> {
        let output = focused(&tools)?;
        Ok(Self { tools, output })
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
        let jpeg = self.tools.call(
            "grim",
            &[
                "-o",
                &self.output.name,
                "-s",
                &scale.to_string(),
                "-t",
                "jpeg",
                "-",
            ],
            &[],
        )?;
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
impl<T: Tools> Input for Desktop<T> {
    fn name(&self) -> &'static str {
        "sway-wtype"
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
                let mut cmds = Vec::new();
                let [ox, oy, w, h] = self.output.rect;
                for e in events {
                    match e {
                        MouseMove { x, y }
                            if (ox..ox + w).contains(x) && (oy..oy + h).contains(y) =>
                        {
                            // Sway treats zero as "leave this axis alone".
                            let axis = |v: f64, origin: f64| {
                                if v.floor() != 0. {
                                    v.floor() as i64
                                } else if origin < 0. {
                                    -1
                                } else {
                                    1
                                }
                            };
                            cmds.push(format!(
                                "seat - cursor set {} {}",
                                axis(*x, ox),
                                axis(*y, oy)
                            ));
                        }
                        MouseDown { button } | MouseUp { button } => {
                            let op = if matches!(e, MouseDown { .. }) {
                                "press"
                            } else {
                                "release"
                            };
                            let id = match button {
                                Button::Left => 1,
                                Button::Middle => 2,
                                Button::Right => 3,
                            };
                            cmds.push(format!("seat - cursor {op} button{id}"));
                        }
                        Scroll { dx, dy } => {
                            for (delta, pos, neg) in [(*dx, 7, 6), (*dy, 5, 4)] {
                                let id = if delta > 0 { pos } else { neg };
                                if delta == 0 {
                                    continue;
                                }
                                // Match the native client's 40 pixels per wheel notch.
                                let ticks = ((delta.unsigned_abs() as f64 / 40.).round() as usize)
                                    .clamp(1, 20);
                                for _ in 0..ticks {
                                    cmds.push(format!("seat - cursor press button{id}"))
                                }
                            }
                        }
                        _ => return Err("unsupported input or coordinate".into()),
                    }
                }
                if !cmds.is_empty() {
                    let raw = self.tools.call("swaymsg", &["-r", &cmds.join("; ")], &[])?;
                    let replies: Vec<Value> =
                        serde_json::from_slice(&raw).map_err(|_| "bad Sway reply")?;
                    if replies.len() != cmds.len() || replies.iter().any(|r| r["success"] != true) {
                        return Err("Sway input failed".into());
                    }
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
