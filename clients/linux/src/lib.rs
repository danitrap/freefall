//! Linux client. The real backend targets Sway, with dry-run by default.
pub mod atspi;
pub mod display;
pub mod proc;
pub mod wayland;

use freefall_client_core::backend::Backends;
pub const CLIENT_NAME: &str = "freefall-linux/0.1";

pub fn real_backends() -> Result<Backends, String> {
    if !cfg!(target_os = "linux")
        || display::detect(&|k| std::env::var(k).ok()) != display::DisplayServer::Wayland
    {
        return Err("requires a Linux Wayland session (Sway), or use --fake".into());
    }
    let desktop = wayland::Desktop::new(wayland::System)?;
    Ok(Backends {
        capture: Box::new(desktop.clone()),
        input: Box::new(desktop),
        probe: Box::new(proc::ProcProbe),
        ax: Box::new(wayland::NoAx),
    })
}
