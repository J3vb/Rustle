//! Installing a downloaded update: swap the running exe for the new one and
//! start it. The caller quits right after.

use std::path::Path;

use anyhow::Context;
use tracing::info;

pub fn install_and_restart(new_exe: &Path) -> anyhow::Result<()> {
    self_replace::self_replace(new_exe).context("replacing rustle.exe")?;
    let exe = std::env::current_exe().context("finding rustle.exe")?;
    let _starting = crate::spawn::lock();
    std::process::Command::new(&exe).spawn().context("starting the new version")?;
    let _ = std::fs::remove_file(new_exe);
    info!("update installed, restarting");
    Ok(())
}
