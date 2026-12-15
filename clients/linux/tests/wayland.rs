use freefall_client_core::{
    backend::{Capture, Input},
    lines::{Button, parse},
    plan::{Mapping, plan},
    privacy::CapturePlan,
    protocol::Mode,
};
use freefall_linux::wayland::{Desktop, PointerOp, Tools, send_pointer_ops};
use std::{
    cell::RefCell,
    io::{Read, Write},
    os::unix::net::UnixStream,
};

type Call = (String, Vec<String>, Vec<u8>);
type PointerBatch = (String, Vec<PointerOp>);

#[derive(Default)]
struct Mock {
    calls: RefCell<Vec<Call>>,
    pointer_calls: RefCell<Vec<PointerBatch>>,
    bad_frame: std::cell::Cell<bool>,
    no_jpeg: std::cell::Cell<bool>,
    moved: std::cell::Cell<bool>,
}
impl Tools for Mock {
    fn call(&self, tool: &str, args: &[&str], stdin: &[u8]) -> Result<Vec<u8>, String> {
        self.calls.borrow_mut().push((
            tool.into(),
            args.iter().map(|s| s.to_string()).collect(),
            stdin.to_vec(),
        ));
        let x = if self.moved.get() { 1 } else { -1920 };
        Ok(match tool {
            "niri" if args == ["msg", "-j", "focused-output"] => {
                serde_json::to_vec(&serde_json::json!({
                    "name": "DP-1",
                    "logical": {"x": x, "y": 0, "width": 1920, "height": 1080, "scale": 2.0, "transform": "Normal"}
                }))
                .unwrap()
            }
            "niri" if args.starts_with(&["msg", "action"]) => vec![],
            "grim" if self.no_jpeg.get() && args.contains(&"jpeg") => {
                return Err("grim failed or timed out".into());
            }
            "grim" if args.contains(&"ppm") => b"P6\n1 1\n255\n\x00\x00\x00".to_vec(),
            "cjpeg" => vec![
                255, 216, 255, 192, 0, 11, 8, 2, 208, 5, 0, 1, 1, 17, 0, 255, 217,
            ],
            "grim" if self.bad_frame.get() => vec![255, 216, 255, 192, 0, 0, 0, 0, 0, 0, 0],
            "grim" => vec![
                255, 216, 255, 192, 0, 11, 8, 2, 208, 5, 0, 1, 1, 17, 0, 255, 217,
            ],
            "wtype" => vec![],
            _ => panic!("unexpected tool: {tool} {args:?}"),
        })
    }

    fn pointer(&self, output: &str, ops: &[PointerOp]) -> Result<(), String> {
        self.pointer_calls
            .borrow_mut()
            .push((output.to_owned(), ops.to_vec()));
        Ok(())
    }
}

#[test]
fn capture_and_map_click() {
    let mut d = Desktop::new(Mock::default()).unwrap();
    let region = d.display_bounds(1).unwrap();
    let mut scope = CapturePlan {
        region,
        keep: Some(vec![]),
        windows: Some(0),
    };
    assert!(d.grab(1, &scope).is_err());
    scope.keep = None;
    scope.windows = None;
    let f = d.grab(1, &scope).unwrap();
    assert_eq!([f.width, f.height], [1280, 720]);
    let events = plan(
        &parse("click 640 360").unwrap(),
        &Mapping {
            region,
            frame: [1280, 720],
        },
    )
    .unwrap();
    assert!(d.post(&events, Mode::DryRun, None).is_err());
    assert_eq!(d.post(&events, Mode::Drive, None).unwrap(), "niri-wtype");
    let ptr = d.tools.pointer_calls.borrow();
    let (out, ops) = ptr.last().unwrap();
    assert_eq!(out, "DP-1");
    assert_eq!(
        ops,
        &[
            PointerOp::Move {
                x: 960,
                y: 540,
                extent_x: 1920,
                extent_y: 1080,
            },
            PointerOp::Button {
                button: Button::Left,
                pressed: true,
            },
            PointerOp::Button {
                button: Button::Left,
                pressed: false,
            },
        ]
    );
    drop(ptr);
    d.tools.moved.set(true);
    assert!(d.grab(1, &scope).is_err());
    assert!(d.post(&events, Mode::Drive, None).is_err());
}

#[test]
fn text_is_stdin_and_shortcuts_one_invocation() {
    let mut d = Desktop::new(Mock::default()).unwrap();
    let map = Mapping {
        region: d.display_bounds(1).unwrap(),
        frame: [1280, 720],
    };
    for line in [r#"type "-M ctrl; café""#, "press ctrl+a"] {
        d.post(
            &plan(&parse(line).unwrap(), &map).unwrap(),
            Mode::Drive,
            None,
        )
        .unwrap();
    }
    let calls = d.tools.calls.borrow();
    let keyboard: Vec<_> = calls.iter().filter(|x| x.0 == "wtype").collect();
    assert_eq!(keyboard[0].1, ["-"]);
    assert_eq!(keyboard[0].2, "-M ctrl; café".as_bytes());
    assert_eq!(
        keyboard[1].1,
        ["-M", "ctrl", "-P", "a", "-p", "a", "-m", "ctrl"]
    );
}

#[test]
fn pointer_batch_and_scroll_follow_native_units() {
    let mut d = Desktop::new(Mock::default()).unwrap();
    let map = Mapping {
        region: d.display_bounds(1).unwrap(),
        frame: [1280, 720],
    };
    for line in [
        "double 1 1",
        "drag 0 0 1279 719",
        "click 0 0 right",
        "scroll 0 0 -40 80",
    ] {
        let batch = plan(&parse(line).unwrap(), &map).unwrap();
        d.post(&batch, Mode::Drive, None).unwrap();
    }
    let ptr = d.tools.pointer_calls.borrow();
    assert_eq!(
        ptr[0]
            .1
            .iter()
            .filter(|op| matches!(
                op,
                PointerOp::Button {
                    button: Button::Left,
                    pressed: true
                }
            ))
            .count(),
        2
    );
    assert!(ptr[1].1.contains(&PointerOp::Move {
        x: 1919,
        y: 1079,
        extent_x: 1920,
        extent_y: 1080,
    }));
    assert!(ptr[2].1.contains(&PointerOp::Button {
        button: Button::Right,
        pressed: true,
    }));
    assert!(ptr[3].1.contains(&PointerOp::Scroll {
        horizontal: true,
        discrete: -1,
    }));
    assert!(ptr[3].1.contains(&PointerOp::Scroll {
        horizontal: false,
        discrete: 2,
    }));
    drop(ptr);

    for line in ["hold a", "release a", "press bogus"] {
        let batch = plan(&parse(line).unwrap(), &map).unwrap();
        assert!(d.post(&batch, Mode::Drive, None).is_err());
    }
    assert!(plan(&parse("click 1280 0").unwrap(), &map).is_err());
}

#[test]
fn malformed_outputs_and_frames_fail_closed() {
    struct Broken;
    impl Tools for Broken {
        fn call(&self, _: &str, _: &[&str], _: &[u8]) -> Result<Vec<u8>, String> {
            Ok(b"null".to_vec())
        }
        fn pointer(&self, _: &str, _: &[PointerOp]) -> Result<(), String> {
            Ok(())
        }
    }
    assert!(Desktop::new(Broken).is_err());
    let mut d = Desktop::new(Mock::default()).unwrap();
    let scope = CapturePlan {
        region: d.display_bounds(1).unwrap(),
        keep: None,
        windows: None,
    };
    d.tools.bad_frame.set(true);
    assert!(d.grab(1, &scope).is_err());
}

#[test]
fn grim_falls_back_to_ppm_and_cjpeg() {
    let mut d = Desktop::new(Mock::default()).unwrap();
    d.tools.no_jpeg.set(true);
    let scope = CapturePlan {
        region: d.display_bounds(1).unwrap(),
        keep: None,
        windows: None,
    };
    let f = d.grab(1, &scope).unwrap();
    assert_eq!([f.width, f.height], [1280, 720]);
    let calls = d.tools.calls.borrow();
    assert!(calls.iter().any(|c| c.0 == "grim" && c.1.contains(&"ppm".into())));
    assert!(calls.iter().any(|c| c.0 == "cjpeg" && c.2.starts_with(b"P6\n")));
}

#[test]
fn super_shortcuts_route_through_niri_ipc() {
    let mut d = Desktop::new(Mock::default()).unwrap();
    let map = Mapping {
        region: d.display_bounds(1).unwrap(),
        frame: [1280, 720],
    };
    for line in ["press super+space", "press super+o", "press super+1", "press super+right"] {
        d.post(
            &plan(&parse(line).unwrap(), &map).unwrap(),
            Mode::Drive,
            None,
        )
        .unwrap();
    }
    let calls = d.tools.calls.borrow();
    let actions: Vec<&Vec<String>> = calls
        .iter()
        .filter(|c| c.0 == "niri" && c.1.get(1).map(String::as_str) == Some("action"))
        .map(|c| &c.1)
        .collect();
    assert_eq!(actions[0], &["msg", "action", "spawn", "--", "vicinae", "toggle"]);
    assert_eq!(actions[1], &["msg", "action", "toggle-overview"]);
    assert_eq!(actions[2], &["msg", "action", "focus-workspace", "1"]);
    assert_eq!(actions[3], &["msg", "action", "focus-column-right"]);
    assert!(!calls.iter().any(|c| c.0 == "wtype"));
}

#[test]
fn virtual_pointer_wire_protocol_binds_output_and_emits_events() {
    fn write_msg(w: &mut impl Write, oid: u32, op: u16, payload: &[u8]) {
        let sz = (8 + payload.len()) as u32;
        w.write_all(&oid.to_ne_bytes()).unwrap();
        w.write_all(&((sz << 16) | u32::from(op)).to_ne_bytes())
            .unwrap();
        w.write_all(payload).unwrap();
    }
    fn push_str(buf: &mut Vec<u8>, s: &str) {
        let len = (s.len() + 1) as u32;
        buf.extend_from_slice(&len.to_ne_bytes());
        buf.extend_from_slice(s.as_bytes());
        buf.push(0);
        while buf.len() % 4 != 0 {
            buf.push(0);
        }
    }
    fn read_msg(r: &mut impl Read) -> (u32, u16, Vec<u8>) {
        let mut h = [0u8; 8];
        r.read_exact(&mut h).unwrap();
        let oid = u32::from_ne_bytes(h[0..4].try_into().unwrap());
        let sz_op = u32::from_ne_bytes(h[4..8].try_into().unwrap());
        let sz = (sz_op >> 16) as usize;
        let op = (sz_op & 0xffff) as u16;
        let mut payload = vec![0u8; sz - 8];
        r.read_exact(&mut payload).unwrap();
        (oid, op, payload)
    }

    let (mut client, mut server) = UnixStream::pair().unwrap();
    let handle = std::thread::spawn(move || {
        // Expect get_registry(2) and sync(3)
        assert_eq!(read_msg(&mut server).0..=1, 1..=1);
        let (oid, op, p) = read_msg(&mut server);
        assert_eq!((oid, op), (1, 0));
        let cb1 = u32::from_ne_bytes(p.try_into().unwrap());

        // Advertise wl_output v4 (name=10) and zwlr_virtual_pointer_manager_v1 v2 (name=20)
        for (name, iface, ver) in [
            (10u32, "wl_output", 4u32),
            (20, "zwlr_virtual_pointer_manager_v1", 2),
        ] {
            let mut g = Vec::new();
            g.extend_from_slice(&name.to_ne_bytes());
            push_str(&mut g, iface);
            g.extend_from_slice(&ver.to_ne_bytes());
            write_msg(&mut server, 2, 0, &g);
        }
        write_msg(&mut server, cb1, 0, &0u32.to_ne_bytes());

        // Expect bind(wl_output -> id 4) and sync(5)
        let (oid, op, _) = read_msg(&mut server);
        assert_eq!((oid, op), (2, 0));
        let (oid, op, p) = read_msg(&mut server);
        assert_eq!((oid, op), (1, 0));
        let cb2 = u32::from_ne_bytes(p.try_into().unwrap());

        // Send wl_output.name("HDMI-A-1") and sync done
        let mut nm = Vec::new();
        push_str(&mut nm, "HDMI-A-1");
        write_msg(&mut server, 4, 4, &nm);
        write_msg(&mut server, cb2, 0, &0u32.to_ne_bytes());

        // Collect all remaining requests until final wl_display.sync
        let mut ptr_opcodes = Vec::new();
        loop {
            let (oid, op, p) = read_msg(&mut server);
            if oid == 1 && op == 0 {
                let cb3 = u32::from_ne_bytes(p.try_into().unwrap());
                write_msg(&mut server, cb3, 0, &0u32.to_ne_bytes());
                break;
            }
            if oid == 7 {
                // ptr_id = 7 (id 6 = mgr_id)
                ptr_opcodes.push(op);
            }
        }
        ptr_opcodes
    });

    send_pointer_ops(
        &mut client,
        "HDMI-A-1",
        &[
            PointerOp::Move {
                x: 100,
                y: 200,
                extent_x: 1920,
                extent_y: 1080,
            },
            PointerOp::Button {
                button: Button::Left,
                pressed: true,
            },
            PointerOp::Scroll {
                horizontal: false,
                discrete: 2,
            },
        ],
    )
    .unwrap();

    let opcodes = handle.join().unwrap();
    // motion_absolute(1), frame(4), button(2), frame(4), axis_source(5), axis_discrete(7), frame(4), destroy(8)
    assert_eq!(opcodes, vec![1, 4, 2, 4, 5, 7, 4, 8]);
}
