use freefall_client_core::{ClientConfig, protocol::Mode, runner};
use freefall_linux::{CLIENT_NAME, real_backends};
use std::io::{self, IsTerminal, Read};
use std::process::{Command, Stdio};

const USAGE: &str = "--wayland [--drive] (--text TEXT | --ptt) [--brain URL] [--seconds N]";

fn enter() -> Result<String, String> {
    let mut line = String::new();
    if io::stdin()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?
        == 0
    {
        return Err("terminal closed".into());
    }
    Ok(line.trim().into())
}

fn record() -> Result<Vec<u8>, String> {
    eprintln!("Press Enter to talk, then Enter to stop (30 seconds maximum).");
    enter()?;
    let mut child = Command::new("arecord")
        .args([
            "-q", "-t", "raw", "-r", "24000", "-f", "S16_LE", "-c", "1", "-d", "30",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("arecord: {e}"))?;
    let mut pipe = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut pcm = Vec::new();
        pipe.read_to_end(&mut pcm).map(|_| pcm)
    });
    eprintln!("Recording. Press Enter to send.");
    let stop = enter();
    let killed = child.kill().is_ok();
    let status = child.wait().map_err(|e| e.to_string())?;
    let pcm = reader
        .join()
        .map_err(|_| "audio reader failed")?
        .map_err(|e| e.to_string())?;
    stop?;
    if (!killed && !status.success()) || pcm.is_empty() || pcm.len() % 2 != 0 {
        return Err("invalid ALSA recording".into());
    }
    Ok(pcm)
}

fn wayland(args: &[String]) -> Result<(), String> {
    let drive = args.first().is_some_and(|s| s == "--drive");
    let args = &args[usize::from(drive)..];
    let ptt = args.first().is_some_and(|s| s == "--ptt");
    let a = runner::parse_args(&args[usize::from(ptt)..])?;
    if a.fake
        || a.private.is_some()
        || a.mode != Mode::DryRun
        || ptt == a.text.is_some()
        || !(1..=600).contains(&a.seconds)
    {
        return Err(USAGE.into());
    }
    if !io::stdin().is_terminal() {
        return Err("Wayland requires an interactive terminal".into());
    }
    let backends = real_backends()?;
    let mut cfg = ClientConfig::new(CLIENT_NAME);
    eprintln!(
        "Shares the entire focused monitor with the local brain and its configured models. Ctrl-C in this terminal stops the client."
    );
    let word = if drive { "DRIVE" } else { "SHARE" };
    if drive {
        eprintln!(
            "Drive controls your real pointer and keyboard, including across apps. Risk confirmations are denied."
        )
    }
    eprintln!("Type {word} to consent to this session:");
    if enter()? != word {
        return Err("not authorized".into());
    }
    if drive {
        cfg.mode = Mode::Drive;
        cfg.drive_consent = true;
    }
    let audio = ptt.then(record).transpose()?;
    eprintln!(
        "Starting {:?} in 3 seconds. Focus the target on this monitor.",
        cfg.mode
    );
    std::thread::sleep(std::time::Duration::from_secs(3));
    for line in runner::run_session(cfg, &a, backends, audio.as_deref())? {
        println!("{line:?}")
    }
    Ok(())
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--fake") => {
            std::process::exit(runner::main(CLIENT_NAME, || Err("use --wayland".into())))
        }
        Some("--wayland") => {
            if let Err(e) = wayland(&args[1..]) {
                eprintln!("{e}");
                std::process::exit(1)
            }
        }
        Some("--help" | "-h") => println!("{USAGE}\n{}", runner::USAGE),
        _ => {
            eprintln!("{USAGE} or --fake");
            std::process::exit(2)
        }
    }
}
