# Freefall clients for Windows and Linux

Rust workspace: `core` (shared, OS-neutral), `windows`, `linux`. The macOS
client is the Swift package in `app/` (moving to `clients/macos/`). Layout,
technology choice and first tasks: `MONOREPO.md`.

```
make test-clients       # every Rust test, plus end-to-end runs against the real brain with the fake model
make test-windows       # Windows crate only
make test-linux         # Linux crate only
make build-clients      # release binaries
```

Every test runs on any OS: the OS seams (`core/src/backend.rs`: capture,
accessibility, input, process identity) have fakes (`core/src/fakes.rs`) that
never capture the real screen or touch the real pointer or keyboard. The
end-to-end tests start the brain with the scripted fake model
(`scripts/fake_brain.py`, loopback only, no key) when `FREEFALL_PYTHON` points
at a Python with the brain installed; `make test-clients` sets it.

Try a client against a local brain, with the fakes:

```
cargo run --manifest-path clients/Cargo.toml -p freefall-linux -- --fake --text "show me a dry run"
```

Dependencies are pinned exactly in `Cargo.toml` and fixed with checksums in
`Cargo.lock`; build with `--locked`. Add one only pinned, with a reason.

## Gemini Decisions

The Python brain accepts `--decider gemini-decisions` or
`gemini-decisions:gemini-decision-1`. The equivalent trusted setting in
`~/.config/freefall/config.toml` is `decider = "gemini-decisions"`.
Supply `GEMINI_API_KEY` or `GOOGLE_API_KEY` through the environment.
[Decisions](https://ai.google.dev/gemini-api/docs/decisions) receives the
observation (text, JSON state and any JPEG frames) in a single request.
The planner and speech recognizer are configured independently. Dry-run still
transmits observations to configured providers. With no decider key the CLI
reports its fallback to the offline checker.

From the repo root, after installing the Python package, start the loopback
brain in its own terminal. This example uses Gemini for all three roles.

```sh
freefall serve --provider gemini:gemini-3.1-flash-lite --decider gemini-decisions --stt gemini:gemini-3.1-flash-lite
```

On macOS, with the Swift client built and screen recording permission granted:

```sh
app/build/freefall-client connect --mode dry-run --text "Describe this screen"
```

The optional live contract test sends a synthetic red JPEG and demo text
only. It uses API quota. Run it explicitly with a configured key:

```sh
FREEFALL_TEST_GEMINI_DECISIONS=1 python -m pytest tests/test_gemini_decisions.py
```

## Wayland on Sway

The Rust client uses the existing v1 loopback WebSocket and safety gates.
Run as the logged-in user in Sway with `SWAYSOCK` and `WAYLAND_DISPLAY`.
Install Sway (`swaymsg`), grim with JPEG support, GNU coreutils (`timeout`),
wtype for keyboard input, and alsa-utils for optional microphone input.
Use the default ALSA capture device or PipeWire's ALSA plugin. No root,
input group, udev changes, portal session or ydotool daemon is needed.

```sh
cargo build --locked --release --manifest-path clients/Cargo.toml -p freefall-linux
clients/target/release/freefall-linux --wayland --text "Describe this screen"
clients/target/release/freefall-linux --wayland --ptt
```

- Type `SHARE` in the terminal for a dry run. The **whole focused monitor**
  (including other windows and notifications) goes to the brain. Switch focus
  to the intended window on that monitor during the three-second countdown.
  Status appears in the terminal. The client samples once per second, scales
  to 1280 pixels on the long edge and rejects output or geometry changes.
- For one voice request, press Enter to start and again to send. Recording
  stops after 30 seconds. Audio is held in memory as 24 kHz mono PCM16LE.
- For real input insert `--drive` immediately after `--wayland` and type
  `DRIVE` at the prompt. Stay present. Input affects the focused app and can
  cross app boundaries. Action confirmation requests are always denied.
  Stop with Ctrl-C in the terminal. The session defaults to 30 seconds
  (`--seconds 1` through `600`). No global takeover hotkey or overlay.
- Pointer input uses [Sway seat cursor](https://man.archlinux.org/man/sway-input.5.en)
  commands. These are deprecated and must still be supported by your Sway
  version. Zero coordinates use the adjacent pixel as Sway ignores zero.
  Keyboard shortcuts use wtype, with Command mapped to Ctrl. Persistent
  holds, private windows, background actions, AT-SPI and voice playback are
  unsupported. Other compositors such as GNOME and KDE require a different
  backend. No fallback to XWayland.

For a first live check, use a disposable desktop with a blank editor. Verify
the output selection and a dry-run click with fractional scaling first.
Then check typing, dragging and scrolling with drive consent, microphone/STT
with PTT, and that changing the focused monitor stops the session.
