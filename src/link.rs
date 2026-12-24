//! Between the tray program and its window: lines of JSON over a private
//! socket. The window shows snapshots and sends back what was clicked.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

use crate::mixer::{Command, MixerState};
use crate::settings::Settings;
use crate::tray::TrayAction;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub state: MixerState,
    pub settings: Settings,
    pub status: String,
    pub wheel: String,
    pub online: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Request {
    Mixer(Command),
    Settings(Box<Settings>),
}

pub fn socket_path() -> anyhow::Result<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    Ok(PathBuf::from(base).join("noisetoggle/window.sock"))
}

/// Only the one running copy calls this, so an existing socket is a leftover.
pub fn listen() -> anyhow::Result<UnixListener> {
    let path = socket_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

pub async fn serve(listener: UnixListener, snapshots: watch::Receiver<Snapshot>, actions: UnboundedSender<TrayAction>) {
    let newest = watch::Sender::new(0_u64);
    while let Ok((stream, _)) = listener.accept().await {
        // Opening the window again replaces the one that is already open,
        // which may be hidden behind others.
        newest.send_modify(|number| *number += 1);
        let mut replaced = newest.subscribe();
        let (snapshots, actions) = (snapshots.clone(), actions.clone());
        tokio::spawn(async move {
            tokio::select! {
                _ = replaced.changed() => {}
                result = talk(stream, snapshots, actions) => if let Err(error) = result {
                    eprintln!("window: {error:#}");
                }
            }
        });
    }
}

async fn talk(
    stream: UnixStream,
    mut snapshots: watch::Receiver<Snapshot>,
    actions: UnboundedSender<TrayAction>,
) -> anyhow::Result<()> {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    snapshots.mark_changed();
    loop {
        tokio::select! {
            changed = snapshots.changed() => {
                changed?;
                let mut line = serde_json::to_string(&*snapshots.borrow_and_update())?;
                line.push('\n');
                write.write_all(line.as_bytes()).await?;
            }
            line = lines.next_line() => {
                let Some(line) = line? else { return Ok(()) };
                let _ = actions.send(match serde_json::from_str(&line)? {
                    Request::Mixer(command) => TrayAction::Mixer(command),
                    Request::Settings(settings) => TrayAction::Settings(settings),
                });
            }
        }
    }
}
