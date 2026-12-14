// No console window on Windows for the release build.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(feature = "gui")]
mod app;
#[cfg(feature = "gui")]
mod clipimage;
#[cfg(feature = "gui")]
mod gamepointer;
#[cfg(feature = "gui")]
mod phonepage;
#[cfg(feature = "gui")]
mod phoneplay;
#[cfg(feature = "gui")] mod keyblock;
#[cfg(feature = "gui")]
mod ringer;
#[cfg(feature = "gui")]
mod winctl;

fn main() -> anyhow::Result<()> {
    if std::env::args().any(|a| a == "--headless") {
        return dysklink::headless::run();
    }
    #[cfg(feature = "gui")]
    {
        let args: Vec<String> = std::env::args().collect();
        if let Some(i) = args.iter().position(|a| a == "--snapshot") {
            let dir = args
                .get(i + 1)
                .ok_or_else(|| anyhow::anyhow!("--snapshot needs a folder"))?;
            return app::snapshot(dir.into());
        }
        // Windows has no console for the release build: a failure to start must show, or nothing would.
        let result = app::run();
        if let Err(error) = &result {
            log::error!("DyskLink couldn't start: {error:#}");
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("DyskLink couldn't start")
                .set_description(format!(
                    "{error:#}\n\nPairings and settings were left as they are. Details are in dysklink.log in {}.",
                    dysklink::platform::data_dir().display()
                ))
                .show();
        }
        result
    }
    #[cfg(not(feature = "gui"))]
    {
        eprintln!("Built without the window (feature \"gui\"). Run with --headless.");
        Ok(())
    }
}
