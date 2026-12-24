//! NoiseToggle for Linux: a volume wheel for channels of apps.

mod apps;
mod controller;
mod focus;
mod hud;
mod input;
mod link;
mod mixer;
mod settings;
mod tray;
mod wheel;
mod window;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use anyhow::{Context, bail};
use ksni::TrayMethods;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use controller::{Controller, Inputs};
use settings::Settings;

const HELP: &str = "\
noisetoggle            open the window, and run in the tray
noisetoggle --background    run in the tray only
noisetoggle --check    test the wheel, the sound system and focus detection
noisetoggle --preview FILE.png    draw the popup to a file
noisetoggle --version";

fn main() -> anyhow::Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    // The window has an event loop of its own.
    if arguments == ["--window"] {
        return window::run();
    }
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?.block_on(start(arguments))
}

async fn start(arguments: Vec<String>) -> anyhow::Result<()> {
    match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => run(true).await,
        ["--background"] => run(false).await,
        ["--check"] => check().await,
        ["--preview", file] => preview(file),
        ["--version"] => {
            println!("noisetoggle {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["--help" | "-h"] => {
            println!("{HELP}");
            Ok(())
        }
        _ => bail!("unknown option\n{HELP}"),
    }
}

async fn run(show: bool) -> anyhow::Result<()> {
    let Some(connection) = focus::claim().await? else {
        if show {
            return tokio::task::block_in_place(window::run);
        }
        println!("NoiseToggle is already running.");
        return Ok(());
    };
    let path = Settings::path();
    // A typo in the file must not be overwritten with defaults.
    let settings = Settings::load(&path)?;

    let (wheel_tx, wheel) = unbounded_channel();
    let (found_tx, wheel_found) = unbounded_channel();
    let (focus_tx, focus) = unbounded_channel();
    let (mixer_tx, mixer) = unbounded_channel();
    let (tray_tx, tray) = unbounded_channel();
    let (screens_tx, screens) = unbounded_channel();
    let (commands_tx, commands) = unbounded_channel();
    let capture = Arc::new(AtomicBool::new(false));

    let (window_tx, window_rx) = tokio::sync::watch::channel(link::Snapshot::default());
    let channels = mixer::channels_path(&path);
    let controller =
        Controller::new(settings.clone(), path, commands_tx, screens_tx, capture.clone(), window_tx);
    match link::listen() {
        Ok(listener) => {
            tokio::spawn(link::serve(listener, window_rx, tray_tx.clone()));
            if show {
                controller::open_window();
            }
        }
        Err(error) => eprintln!("window: {error:#}"),
    }
    let (ready_tx, tray_ready) = unbounded_channel();
    tokio::spawn(show_tray(tray_tx, ready_tx));
    tokio::spawn(mixer::run(channels, mixer_tx, commands));
    let devices = settings.wheel_devices;
    tokio::spawn(async move {
        if let Err(error) = input::run(devices, capture, wheel_tx, found_tx).await {
            eprintln!("wheel: {error:#}. Run \"noisetoggle --check\".");
        }
    });
    let bus = connection.clone();
    tokio::spawn(async move {
        if let Err(error) = focus::run(bus, focus_tx).await {
            eprintln!("focus: {error:#}");
        }
    });

    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        () = controller.run(Inputs { wheel, wheel_found, focus, mixer, tray, tray_ready, screens }) => {}
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
    focus::uninstall(&connection).await;
    Ok(())
}

/// Runs beside everything else: at login the panel may be slow to start, and
/// the wheel must not wait for it.
async fn show_tray(actions: UnboundedSender<tray::TrayAction>, ready: UnboundedSender<ksni::Handle<tray::Tray>>) {
    loop {
        let icon = tray::Tray { model: Default::default(), actions: actions.clone() };
        match icon.assume_sni_available(true).spawn().await {
            Ok(handle) => {
                let _ = ready.send(handle);
                return;
            }
            Err(error) => eprintln!("tray: {error}. Trying again."),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn check() -> anyhow::Result<()> {
    let Some(connection) = focus::claim().await? else {
        bail!("Quit NoiseToggle from its tray menu first, then run this again.");
    };
    let settings = Settings::load(&Settings::path())?;
    for line in input::describe(&settings.wheel_devices) {
        println!("{line}");
    }

    let (mixer_tx, mut mixer) = unbounded_channel();
    let (_commands, commands) = unbounded_channel();
    tokio::spawn(mixer::run(mixer::channels_path(&Settings::path()), mixer_tx, commands));
    match tokio::time::timeout(Duration::from_secs(5), mixer.recv()).await {
        Ok(Some(mixer::MixerEvent::State(state))) => {
            let playing: Vec<&str> =
                state.streams.iter().filter(|app| app.running()).map(|app| app.label.as_str()).collect();
            println!("ok    the sound system answers. Apps with sound: {}", if playing.is_empty() { "none".into() } else { playing.join(", ") });
        }
        Ok(Some(mixer::MixerEvent::Offline(reason))) => println!("FAIL  {reason}"),
        _ => println!("FAIL  the sound system did not answer"),
    }

    let (focus_tx, mut focus) = unbounded_channel();
    let bus = connection.clone();
    tokio::spawn(async move { focus::run(bus, focus_tx).await });
    match tokio::time::timeout(Duration::from_secs(5), focus.recv()).await {
        Ok(Some(pid)) => println!("ok    KDE reports the focused window (process {pid})"),
        _ => println!("FAIL  KDE did not report the focused window"),
    }

    println!("\nTurn and press your wheel now (10 seconds)...");
    let (wheel_tx, mut wheel) = unbounded_channel();
    let (found_tx, _found) = unbounded_channel();
    let reader = tokio::spawn(input::run(
        settings.wheel_devices, Arc::new(AtomicBool::new(true)), wheel_tx, found_tx,
    ));
    let mut seen = 0;
    let _ = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(action) = wheel.recv().await {
            seen += 1;
            println!("      {action:?}");
        }
    })
    .await;
    println!("{}", if seen > 0 { "ok    the wheel works" } else { "FAIL  no wheel movement arrived" });
    reader.abort();
    focus::uninstall(&connection).await;
    Ok(())
}

fn preview(file: &str) -> anyhow::Result<()> {
    let model = hud::paint::HudModel {
        title: "Game".into(),
        icon: "Game".into(),
        detail: "Half-Life 2".into(),
        volume: 0.64,
        peak: 0.55,
        adjusting: true,
        count: 3,
        ..Default::default()
    };
    let pixmap = hud::paint::render(&mut hud::paint::Fonts::load(), &model, 2);
    pixmap.save_png(file).context("cannot write the preview")
}
