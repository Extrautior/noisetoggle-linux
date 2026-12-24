//! Ties wheel, focus, mixer, popup and tray together.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SendError;
use std::time::Duration;

use rust_decimal::Decimal;
use rust_decimal::prelude::{FromPrimitive, ToPrimitive};
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::watch;
use tokio::time::{Instant, sleep_until, timeout};

use crate::apps::{self, Stream};
use crate::hud::{self, HudCommand};
use crate::hud::paint::HudModel;
use crate::link::Snapshot;
use crate::mixer::{App, Channel, Command, MixerEvent, MixerState, UNMANAGED};
use crate::settings::Settings;
use crate::tray::{self, Tray, TrayAction, TrayModel};
use crate::wheel::{self, WheelAction, WheelCommand, WheelSettings, WheelState, WheelView};

/// The mixer reports a level back a moment after it was set. Until then an
/// older report must not pull the wheel back.
const SETTLE: Duration = Duration::from_millis(600);
/// Time between attempts to bring back a popup lost to a desktop restart.
const HUD_RETRY: Duration = Duration::from_secs(3);
const STREAMS_FRESH: Duration = Duration::from_millis(1_500);
/// The longest a turn waits to learn where the focused app plays.
const STREAMS_WAIT: Duration = Duration::from_millis(400);
const STREAMS_LIMIT: Duration = Duration::from_secs(5);

pub struct Inputs {
    pub wheel: UnboundedReceiver<WheelAction>,
    pub wheel_found: UnboundedReceiver<String>,
    pub focus: UnboundedReceiver<u32>,
    pub mixer: UnboundedReceiver<MixerEvent>,
    pub tray: UnboundedReceiver<TrayAction>,
    pub tray_ready: UnboundedReceiver<ksni::Handle<Tray>>,
    pub screens: UnboundedReceiver<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq)]
enum Target {
    Channel(String),
    /// One app, by identity.
    App(String),
}

pub struct Controller {
    pub settings: Settings,
    pub settings_path: PathBuf,
    pub commands: UnboundedSender<Command>,
    pub hud: Sender<HudCommand>,
    /// Where the popup reports the screens.
    screens_found: UnboundedSender<Vec<String>>,
    hud_started: Instant,
    tray: Option<ksni::Handle<Tray>>,
    /// Tells the wheel reader whether to take the wheel or pass it on.
    pub capture: Arc<AtomicBool>,
    state: MixerState,
    online: bool,
    status: String,
    wheels: Vec<String>,
    screens: Vec<String>,
    focused: u32,
    /// Focused process last reported as having no channel.
    unmatched: u32,
    streams: Vec<Stream>,
    streams_read: Option<Instant>,
    /// A look at the streams is under way; its answer arrives in `streams_rx`.
    reading: bool,
    streams_tx: UnboundedSender<Option<Vec<Stream>>>,
    streams_rx: UnboundedReceiver<Option<Vec<Stream>>>,
    /// Channel of the last focused app that plays. The wheel falls back to it.
    last_focused: Option<String>,
    /// What the window shows.
    window: watch::Sender<Snapshot>,
    wheel: WheelState,
    selection: Option<String>,
    target: Option<Target>,
    recent: Vec<(Target, f64, Instant)>,
    hide_at: Option<Instant>,
    started: Instant,
    shown: TrayModel,
}

impl Controller {
    pub fn new(
        settings: Settings,
        settings_path: PathBuf,
        commands: UnboundedSender<Command>,
        screens_found: UnboundedSender<Vec<String>>,
        capture: Arc<AtomicBool>,
        window: watch::Sender<Snapshot>,
    ) -> Self {
        let (streams_tx, streams_rx) = unbounded_channel();
        Self {
            wheel: WheelState::for_foreground_follow(settings.follow_focused_app),
            settings,
            settings_path,
            commands,
            hud: hud::spawn(screens_found.clone()),
            screens_found,
            hud_started: Instant::now(),
            tray: None,
            capture,
            state: MixerState::default(),
            online: false,
            status: "Starting…".into(),
            wheels: Vec::new(),
            screens: Vec::new(),
            focused: 0,
            unmatched: 0,
            streams: Vec::new(),
            streams_read: None,
            reading: false,
            streams_tx,
            streams_rx,
            last_focused: None,
            window,
            selection: None,
            target: None,
            recent: Vec::new(),
            hide_at: None,
            started: Instant::now(),
            shown: TrayModel::default(),
        }
    }

    pub async fn run(mut self, mut inputs: Inputs) {
        loop {
            let hide_at = self.hide_at;
            let hide = async {
                match hide_at {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                Some(action) = inputs.wheel.recv() => self.turn(action).await,
                Some(event) = inputs.mixer.recv() => self.mixer_event(event),
                Some(pid) = inputs.focus.recv() => {
                    self.focused = pid;
                    self.read_streams();
                }
                Some(streams) = self.streams_rx.recv() => self.streams_found(streams),
                Some(name) = inputs.wheel_found.recv() => {
                    eprintln!("wheel: using {name}");
                    if !self.wheels.contains(&name) {
                        self.wheels.push(name);
                    }
                }
                Some(tray) = inputs.tray_ready.recv() => {
                    self.tray = Some(tray);
                    self.shown = TrayModel::default();
                }
                Some(screens) = inputs.screens.recv() => self.screens = screens,
                Some(action) = inputs.tray.recv() => {
                    if matches!(action, TrayAction::Quit) {
                        return;
                    }
                    self.tray_action(action);
                }
                () = hide => {
                    self.hide_at = None;
                    self.target = None;
                    let _ = self.hud.send(HudCommand::Hide);
                }
                else => return,
            }
            self.update_tray().await;
        }
    }

    fn mixer_event(&mut self, event: MixerEvent) {
        match event {
            MixerEvent::State(state) => {
                self.online = true;
                self.status = "Ready".into();
                self.state = state;
                let now = Instant::now();
                self.recent.retain(|(_, _, at)| now - *at < SETTLE);
                for (target, value, _) in &self.recent {
                    store(&mut self.state, target, *value);
                }
                self.capture.store(true, Ordering::Relaxed);
                self.remember_focus();
                self.render("");
            }
            MixerEvent::Offline(reason) => {
                if self.online || self.status != reason {
                    eprintln!("mixer: {reason}");
                }
                self.online = false;
                self.status = reason;
                self.capture.store(false, Ordering::Relaxed);
            }
        }
    }

    /// Asks PipeWire what plays where, without waiting for the answer: a busy
    /// computer can take long over it, and the wheel must not feel that.
    fn read_streams(&mut self) {
        if self.reading {
            return;
        }
        self.reading = true;
        let answer = self.streams_tx.clone();
        tokio::spawn(async move {
            let streams = match timeout(STREAMS_LIMIT, apps::snapshot()).await {
                Ok(Ok(streams)) => Some(streams),
                Ok(Err(error)) => {
                    eprintln!("apps: {error:#}");
                    None
                }
                Err(_) => {
                    eprintln!("apps: PipeWire took too long to answer");
                    None
                }
            };
            let _ = answer.send(streams);
        });
    }

    fn streams_found(&mut self, streams: Option<Vec<Stream>>) {
        self.reading = false;
        self.streams_read = Some(Instant::now());
        if let Some(streams) = streams {
            self.streams = streams;
            self.remember_focus();
        }
    }

    fn remember_focus(&mut self) {
        let channel = apps::focused(&self.streams, self.focused)
            .into_iter()
            .find_map(|stream| self.channel_of(stream).map(str::to_owned));
        if channel.is_some() {
            self.last_focused = channel;
        }
    }

    /// Brings the streams up to date for a turn. It waits, and only briefly,
    /// when nothing is known yet about the focused app.
    async fn refresh_streams(&mut self) {
        if self.streams_read.is_some_and(|at| at.elapsed() <= STREAMS_FRESH) {
            return;
        }
        self.read_streams();
        let known = self.streams_read.is_some()
            && apps::focused(&self.streams, self.focused).into_iter().any(|stream| self.channel_of(stream).is_some());
        if known {
            return;
        }
        match timeout(STREAMS_WAIT, self.streams_rx.recv()).await {
            Ok(Some(streams)) => self.streams_found(streams),
            // Not again for every click of the same turn.
            _ => self.streams_read = Some(Instant::now()),
        }
    }

    fn wheel_settings(&self) -> WheelSettings {
        WheelSettings {
            select_foreground_on_press: self.settings.follow_focused_app,
            hud_auto_hide_milliseconds: self.settings.hud_hide_ms,
            step_percent: Decimal::from(self.settings.step_percent),
        }
    }

    /// The channels the wheel can choose from now.
    fn view(&self) -> (WheelView, Vec<&Channel>) {
        let focused: HashSet<&str> = if self.settings.follow_focused_app {
            apps::focused(&self.streams, self.focused)
                .into_iter()
                .filter_map(|stream| self.channel_of(stream))
                .collect()
        } else {
            HashSet::new()
        };
        let keep = self.wheel.retains_inactive_selection(&self.wheel_settings());
        let mut shown = Vec::new();
        let mut channels = Vec::new();
        for channel in &self.state.channels {
            let session_channel = focused.contains(channel.id.as_str());
            // A quiet moment in the focused game must not hand the wheel to
            // the music, so its channel always counts as playing.
            let active = session_channel
                || self.state.streams.iter().any(|app| app.active && app.channel_id == channel.id);
            let selected = self.selection.as_ref() == Some(&channel.id);
            if self.settings.only_active_channels && !active && !(keep && selected) {
                continue;
            }
            channels.push(wheel::Channel {
                id: shown.len() as u64,
                active,
                session_channel,
                // Without a match the wheel takes the highest: the channel
                // of the app used last.
                peak: Decimal::from(u8::from(self.last_focused.as_ref() == Some(&channel.id))),
                mix: Decimal::from_f64(channel.volume).map(|level| wheel::Mix { id: 0, level }),
            });
            shown.push(channel);
        }
        (WheelView { foreground_process_id: self.focused, channels }, shown)
    }

    /// The channel a stream belongs to. None for one that is left alone.
    fn channel_of<'a>(&'a self, stream: &Stream) -> Option<&'a str> {
        let id = apps::app_for(&self.state.streams, stream)?.channel_id.as_str();
        self.state.channels.iter().any(|channel| channel.id == id).then_some(id)
    }

    fn focused_app(&self) -> Option<&App> {
        apps::focused(&self.streams, self.focused)
            .into_iter()
            .filter_map(|stream| apps::app_for(&self.state.streams, stream))
            .find(|app| app.channel_id != UNMANAGED)
    }

    async fn turn(&mut self, action: WheelAction) {
        if !self.online {
            return;
        }
        if self.settings.follow_focused_app {
            self.refresh_streams().await;
        }
        let settings = self.wheel_settings();
        let now = self.started.elapsed();
        self.hide_at = Some(Instant::now() + Duration::from_millis(self.settings.hud_hide_ms));

        if self.settings.follow_focused_app
            && self.settings.focused_app_only
            && action != WheelAction::Press
            && !self.wheel.is_manual(now, &settings)
            && let Some(app) = self.focused_app()
        {
            let step = f64::from(self.settings.step_percent) / 100.0;
            let step = if action == WheelAction::Clockwise { step } else { -step };
            let current = app.volume;
            // An app that was boosted above 100% may come down from there.
            let level = (current + step).clamp(0.0, current.max(1.0));
            let identity = app.identity.clone();
            let _ = self.commands.send(Command::SetAppVolume { identity: identity.clone(), value: level });
            self.changed(Target::App(identity), level);
            self.render("");
            return;
        }

        let (view, channels) = self.view();
        let ids: Vec<String> = channels.iter().map(|channel| channel.id.clone()).collect();
        let channels_muted: Vec<String> =
            channels.iter().filter(|channel| channel.muted).map(|channel| channel.id.clone()).collect();
        let selected = ids.iter().position(|id| Some(id) == self.selection.as_ref());
        self.wheel.select(selected.unwrap_or(0));
        let wanted = self.wheel.process(action, now, &settings, &view);
        let chosen = ids.get(self.wheel.selected()).cloned();
        if self.settings.follow_focused_app && !view.channels.iter().any(|channel| channel.session_channel) && self.unmatched != self.focused {
            self.unmatched = self.focused;
            eprintln!("focus: process {} plays nothing: {:?}", self.focused, apps::focused(&self.streams, self.focused));
        }
        self.selection = chosen.clone();
        self.target = chosen.map(Target::Channel);
        for command in wanted {
            if let WheelCommand::SetVolume { channel, level, .. } = command {
                let (id, level) = (&ids[channel as usize], level.to_f64().unwrap_or(0.0));
                let _ = self.commands.send(Command::SetLevel { channel: id.clone(), value: level });
                // Turning a muted channel would seem to do nothing.
                if channels_muted.contains(id) {
                    let _ = self.commands.send(Command::SetMuted { channel: id.clone(), muted: false });
                }
                self.changed(Target::Channel(id.clone()), level);
            }
        }
        self.render("");
    }

    fn changed(&mut self, target: Target, level: f64) {
        store(&mut self.state, &target, level);
        self.recent.retain(|(old, _, _)| *old != target);
        self.recent.push((target.clone(), level, Instant::now()));
        self.target = Some(target);
    }

    /// Redraws the popup if it is up.
    fn render(&mut self, status: &str) {
        if self.hide_at.is_none() || !self.settings.show_hud {
            return;
        }
        let show = HudCommand::Show {
            model: self.model(status),
            opacity: self.settings.hud_opacity,
            output: self.settings.hud_output.clone(),
        };
        // The popup ends with the desktop's window manager, which may be back.
        if let Err(SendError(show)) = self.hud.send(show)
            && self.hud_started.elapsed() > HUD_RETRY
        {
            self.hud = hud::spawn(self.screens_found.clone());
            self.hud_started = Instant::now();
            let _ = self.hud.send(show);
        }
    }

    fn model(&self, status: &str) -> HudModel {
        let message = |text: &str| HudModel { status: text.to_owned(), ..Default::default() };
        if !status.is_empty() {
            return message(status);
        }
        if let Some(Target::App(identity)) = &self.target {
            return match self.state.streams.iter().find(|app| app.identity == *identity) {
                Some(app) => HudModel {
                    title: app.label.clone(),
                    icon: self.channel_name(&app.channel_id).to_owned(),
                    detail: format!("Only this app · {}", self.channel_name(&app.channel_id)),
                    volume: app.volume,
                    adjusting: true,
                    ..Default::default()
                },
                None => message("Listening…"),
            };
        }
        let (_, channels) = self.view();
        let position = channels.iter().position(|channel| Some(&channel.id) == self.selection.as_ref());
        let Some(position) = position else {
            return message(if channels.is_empty() { "Nothing is playing" } else { "Listening…" });
        };
        let channel = channels[position];
        let apps: Vec<&str> = self.state.streams.iter()
            .filter(|app| app.running() && app.channel_id == channel.id)
            .map(|app| app.label.as_str())
            .collect();
        HudModel {
            title: channel.name.clone(),
            icon: channel.name.clone(),
            detail: if apps.is_empty() { "No app is playing".into() } else { apps.join(", ") },
            volume: channel.volume,
            muted: channel.muted,
            peak: 0.0,
            adjusting: self.wheel.adjusting(),
            selected: position,
            count: channels.len(),
            status: String::new(),
        }
    }

    fn channel_name<'a>(&'a self, id: &'a str) -> &'a str {
        self.state.channels.iter().find(|channel| channel.id == id).map_or(id, |channel| &channel.name)
    }

    fn tray_action(&mut self, action: TrayAction) {
        match action {
            TrayAction::Mixer(command) => {
                // The window's own change must win over a turn just before it.
                self.recent.clear();
                let _ = self.commands.send(command);
            }
            TrayAction::Settings(settings) => {
                if settings.follow_focused_app != self.settings.follow_focused_app {
                    self.wheel = WheelState::for_foreground_follow(settings.follow_focused_app);
                }
                self.settings = *settings;
                if let Err(error) = self.settings.save(&self.settings_path) {
                    eprintln!("settings: {error:#}");
                }
            }
            TrayAction::OpenWindow => open_window(),
            TrayAction::Quit => {}
        }
    }

    /// The menu is rebuilt only when something in it changed; the mixer
    /// reports state far more often than that.
    async fn update_tray(&mut self) {
        let model = TrayModel {
            status: self.status.clone(),
            wheel: if self.wheels.is_empty() {
                "No volume wheel found".into()
            } else {
                format!("Wheel: {}", self.wheels.join(", "))
            },
            online: self.online,
            settings: self.settings.clone(),
            channels: self.state.channels.iter().map(|channel| (channel.id.clone(), channel.name.clone())).collect(),
            apps: tray::running_apps(&self.state.streams),
            screens: self.screens.clone(),
        };
        let snapshot = Snapshot {
            state: self.state.clone(),
            settings: model.settings.clone(),
            status: model.status.clone(),
            wheel: model.wheel.clone(),
            online: model.online,
        };
        self.window.send_if_modified(|old| {
            let new = *old != snapshot;
            if new {
                *old = snapshot;
            }
            new
        });
        if model != self.shown {
            self.shown = model.clone();
            if let Some(tray) = &self.tray {
                tray.update(|tray| tray.model = model).await;
            }
        }
    }
}

/// A program of its own, so that nothing in it can hold up the wheel.
pub fn open_window() {
    let started = std::env::current_exe()
        .and_then(|program| tokio::process::Command::new(program).arg("--window").spawn());
    match started {
        Ok(mut window) => {
            tokio::spawn(async move { window.wait().await });
        }
        Err(error) => eprintln!("cannot open the window: {error}"),
    }
}

fn store(state: &mut MixerState, target: &Target, level: f64) {
    match target {
        Target::Channel(id) => {
            if let Some(channel) = state.channels.iter_mut().find(|channel| channel.id == *id) {
                channel.volume = level;
            }
        }
        Target::App(identity) => {
            if let Some(app) = state.streams.iter_mut().find(|app| app.identity == *identity) {
                app.volume = level;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn controller() -> (Controller, UnboundedReceiver<Command>) {
        let (commands, sent) = unbounded_channel();
        let (screens, _) = unbounded_channel();
        let settings = Settings { show_hud: false, ..Default::default() };
        let window = watch::channel(Snapshot::default()).0;
        let mut controller =
            Controller::new(settings, PathBuf::new(), commands, screens, Arc::default(), window);
        let channel = |id: &str, volume| Channel { id: id.into(), name: id.into(), volume, muted: false };
        let app = |id: &str, channel: &str, serial| App {
            identity: id.into(), channel_id: channel.into(), serials: vec![serial], active: true, ..Default::default()
        };
        controller.mixer_event(MixerEvent::State(MixerState {
            channels: vec![channel("game", 0.5), channel("music", 0.8)],
            streams: vec![app("game", "game", 9), app("spotify", "music", 10)],
        }));
        controller.streams = vec![Stream { pid: 4242, serial: 9, ..Default::default() }];
        controller.streams_read = Some(Instant::now());
        (controller, sent)
    }

    fn set(channel: &str, value: f64) -> Command {
        Command::SetLevel { channel: channel.into(), value }
    }

    #[tokio::test]
    async fn the_focused_game_gets_the_wheel() {
        let (mut controller, mut sent) = controller();
        controller.last_focused = Some("music".into());
        controller.focused = 4242;
        controller.turn(WheelAction::CounterClockwise).await;
        assert_eq!(sent.try_recv().unwrap(), set("game", 0.48));
        assert!(sent.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_focused_game_that_is_paused_keeps_the_wheel() {
        let (mut controller, mut sent) = controller();
        controller.focused = 4242;
        controller.state.streams[0].active = false;
        controller.turn(WheelAction::CounterClockwise).await;
        assert_eq!(sent.try_recv().unwrap(), set("game", 0.48));
    }

    #[tokio::test]
    async fn without_a_match_the_app_used_last_is_changed() {
        let (mut controller, mut sent) = controller();
        controller.last_focused = Some("music".into());
        controller.turn(WheelAction::Clockwise).await;
        assert_eq!(sent.try_recv().unwrap(), set("music", 0.82));
    }

    #[tokio::test]
    async fn turning_a_muted_channel_unmutes_it() {
        let (mut controller, mut sent) = controller();
        controller.focused = 4242;
        controller.state.channels[0].muted = true;
        controller.turn(WheelAction::Clockwise).await;
        assert_eq!(sent.try_recv().unwrap(), set("game", 0.52));
        assert_eq!(sent.try_recv().unwrap(), Command::SetMuted { channel: "game".into(), muted: false });
    }

    #[tokio::test]
    async fn app_only_mode_leaves_the_channel_alone() {
        let (mut controller, mut sent) = controller();
        controller.settings.focused_app_only = true;
        controller.focused = 4242;
        controller.turn(WheelAction::CounterClockwise).await;
        assert_eq!(sent.try_recv().unwrap(), Command::SetAppVolume { identity: "game".into(), value: 0.98 });
        assert!(sent.try_recv().is_err());
    }

    #[tokio::test]
    async fn an_app_left_alone_never_gets_the_wheel() {
        let (mut controller, mut sent) = controller();
        controller.state.streams[0].channel_id = UNMANAGED.into();
        controller.last_focused = Some("music".into());
        controller.focused = 4242;
        for app_only in [false, true] {
            controller.settings.focused_app_only = app_only;
            controller.turn(WheelAction::Clockwise).await;
            assert!(matches!(sent.try_recv().unwrap(), Command::SetLevel { channel, .. } if channel == "music"));
        }
    }

    #[tokio::test]
    async fn a_slow_answer_does_not_hold_up_a_known_app() {
        let (mut controller, mut sent) = controller();
        controller.focused = 4242;
        // Out of date, and an answer that never comes.
        controller.streams_read = Instant::now().checked_sub(Duration::from_secs(60));
        controller.reading = true;
        let started = Instant::now();
        for _ in 0..10 {
            controller.turn(WheelAction::CounterClockwise).await;
        }
        assert!(started.elapsed() < Duration::from_millis(200));
        assert_eq!(sent.try_recv().unwrap(), set("game", 0.48));
        // An unknown app is waited for once, not at every click.
        controller.focused = 1;
        controller.streams_read = None;
        let started = Instant::now();
        for _ in 0..10 {
            controller.turn(WheelAction::CounterClockwise).await;
        }
        assert!(started.elapsed() < Duration::from_millis(800));
    }

    #[tokio::test]
    async fn an_older_report_does_not_undo_a_fresh_turn() {
        let (mut controller, _sent) = controller();
        controller.focused = 4242;
        let stale = controller.state.clone();
        controller.turn(WheelAction::CounterClockwise).await;
        controller.mixer_event(MixerEvent::State(stale));
        assert_eq!(controller.state.channels[0].volume, 0.48);
    }
}
