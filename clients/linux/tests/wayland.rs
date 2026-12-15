use freefall_client_core::{
    backend::{Capture, Input},
    lines::parse,
    plan::{Mapping, plan},
    privacy::CapturePlan,
    protocol::Mode,
};
use freefall_linux::wayland::{Desktop, Tools};
use std::cell::RefCell;

type Call = (String, Vec<String>, Vec<u8>);

#[derive(Default)]
struct Mock {
    calls: RefCell<Vec<Call>>,
    bad_frame: std::cell::Cell<bool>,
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
            "swaymsg" if args.contains(&"get_outputs") => serde_json::to_vec(&serde_json::json!([{
                "active": true, "focused": true, "name": "DP-1", "scale": 2,
                "rect": {"x": x, "y": 0, "width": 1920, "height": 1080}
            }]))
            .unwrap(),
            "grim" if self.bad_frame.get() => vec![255, 216, 255, 192, 0, 0, 0, 0, 0, 0, 0],
            "grim" => vec![
                255, 216, 255, 192, 0, 11, 8, 2, 208, 5, 0, 1, 1, 17, 0, 255, 217,
            ],
            "swaymsg" => serde_json::to_vec(&vec![
                serde_json::json!({"success":true});
                args[1].split("; ").count()
            ])
            .unwrap(),
            "wtype" => vec![],
            _ => panic!("unexpected tool"),
        })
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
    d.post(&events, Mode::Drive, None).unwrap();
    let calls = d.tools.calls.borrow();
    let cmd = calls.last().unwrap().1.join(" ");
    assert!(
        cmd.contains("set -960 540")
            && cmd.contains("press button1")
            && cmd.contains("release button1"),
        "{cmd}"
    );
    drop(calls);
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
    for (line, needle) in [
        ("double 1 1", "press button1"),
        ("drag 0 0 1279 719", "set -1 1079"),
        ("click 0 0 right", "press button3"),
        ("scroll 0 0 -40 80", "press button6"),
    ] {
        let batch = plan(&parse(line).unwrap(), &map).unwrap();
        d.post(&batch, Mode::Drive, None).unwrap();
        let calls = d.tools.calls.borrow();
        let cmd = &calls.last().unwrap().1[1];
        assert!(cmd.contains(needle), "{cmd}");
        if line.starts_with("scroll") {
            assert_eq!(cmd.matches("button5").count(), 2);
        }
    }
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
            Ok(b"{}".to_vec())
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
