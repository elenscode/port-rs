mod app;
mod config;
mod editor;
mod forward;
mod kube;
#[cfg(test)]
mod tests;
mod ui;

use std::{env, io::stdout, path::PathBuf};

use anyhow::{Context, Result, bail};
use crossterm::{
    event::{DisableBracketedPaste, EnableBracketedPaste, EventStream},
    execute,
};
use futures_util::StreamExt;

use app::App;
use kube::Kubectl;

fn config_path() -> Result<Option<PathBuf>> {
    let mut args = env::args_os().skip(1);
    match args.next().as_deref().and_then(|arg| arg.to_str()) {
        Some("--help" | "-h") => {
            println!(
                "port-rs  •  Kubernetes port forwarding TUI\n\nUsage: port-rs [--config PATH]\n\nPress ? in the dashboard for shortcuts."
            );
            Ok(None)
        }
        Some("--config") => {
            let path = args.next().context("Expected --config PATH")?;
            if args.next().is_some() {
                bail!("Usage: port-rs [--config PATH]");
            }
            Ok(Some(path.into()))
        }
        None => Ok(Some(
            dirs::config_dir()
                .context("No configuration directory")?
                .join("port-rs/config.toml"),
        )),
        _ => bail!("Usage: port-rs [--config PATH]"),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let Some(path) = config_path()? else {
        return Ok(());
    };
    let mut app = App::open(path, Kubectl::default())?;
    let mut terminal = ratatui::try_init()?;
    let result = run(&mut terminal, &mut app).await;
    app.dialog = app::Dialog::Main;
    app.manager.shutdown().await;
    let _ = execute!(stdout(), DisableBracketedPaste);
    ratatui::try_restore()?;
    result
}

async fn run(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> Result<()> {
    // The legacy Windows console does not implement bracketed paste.
    let _ = execute!(stdout(), EnableBracketedPaste);
    let mut events = EventStream::new();
    let signals = shutdown_signal();
    tokio::pin!(signals);
    loop {
        let screen = terminal.draw(|frame| ui::draw(frame, app))?.area;
        tokio::select! {
            event = events.next() => {
                let Some(event) = event else { break; };
                let event = event?;
                if ui::too_small(screen) && !app::is_quit(&event) { continue; }
                if app.event(event) { break; }
            }
            _ = app.manager.next() => app.manager.drain_ready(),
            _ = app.dialog.lookup() => {}
            signal = &mut signals => return signal,
        }
    }
    Ok(())
}

async fn shutdown_signal() -> Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        let mut hup = signal(SignalKind::hangup())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = term.recv() => {}
            _ = hup.recv() => {}
        }
    }
    #[cfg(windows)]
    {
        let mut close = tokio::signal::windows::ctrl_close()?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = close.recv() => {}
        }
    }
    Ok(())
}
