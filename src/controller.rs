//! Ties wheel, focus, mixer, popup and tray together.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SendError;
use std::time::Duration;

use rust_decimal::Decimal;
use rust_decimal::prelude::{FromPrimitive, ToPrimitive};
use serde_json::Value;
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::{Instant, sleep_until, timeout};

use crate::apps::{self, Stream};
use crate::hud::{self, HudCommand};
use crate::hud::paint::HudModel;
use crate::mixer::{self, App, Channel, MixerEvent, MixerState};
use crate::settings::Settings;
use crate::tray::{self, Tray, TrayAction, TrayModel};
use crate::wheel::{self, WheelAction, WheelCommand, WheelSettings, WheelState, WheelView};

/// Sink OpenXLR creates for a channel: this prefix and the channel id.
const CHANNEL_SINK: &str = "OpenXLR_ch_";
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
    /// One app, by OpenXLR identity.
    App(String),
}

pub struct Controller {
    pub settings: Settings,
    pub settings_path: PathBuf,
    pub commands: UnboundedSender<Value>,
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
    peaks: HashMap<String, f32>,
    last_active: HashMap<String, Instant>,
    wheel: WheelState,
    selection: Option<String>,
    target: Option<Target>,
    recent: Vec<(Target, String, f64, Instant)>,
    hide_at: Option<Instant>,
    started: Instant,
    shown: TrayModel,
}

impl Controller {
    pub fn new(
        settings: Settings,
        settings_path: PathBuf,
        commands: UnboundedSender<Value>,
        screens_found: UnboundedSender<Vec<String>>,
        capture: Arc<AtomicBool>,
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
            status: "Connecting to OpenXLR…".into(),
            wheels: Vec::new(),
            screens: Vec::new(),
            focused: 0,
            unmatched: 0,
            streams: Vec::new(),
            streams_read: None,
            reading: false,
            streams_tx,
            streams_rx,
            peaks: HashMap::new(),
            last_active: HashMap::new(),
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
                if !self.online {
                    eprintln!("mixer: connected to OpenXLR");
                }
                self.online = true;
                self.status = "Connected to OpenXLR".into();
                let before = std::mem::replace(&mut self.state, state);
                // OpenXLR leaves out the volume of an app that is quiet.
                for app in self.state.streams.iter_mut().filter(|app| app.live_volume.is_none()) {
                    app.live_volume =
                        before.streams.iter().find(|old| old.identity == app.identity).and_then(|old| old.live_volume);
                }
                let now = Instant::now();
                self.recent.retain(|(_, _, _, at)| now - *at < SETTLE);
                for (target, mix, value, _) in &self.recent {
                    store(&mut self.state, target, mix, *value);
                }
                self.capture.store(true, Ordering::Relaxed);
                self.render("");
            }
            MixerEvent::Meters(peaks) => {
                let now = Instant::now();
                for (id, peak) in &peaks {
                    if *peak >= self.settings.activity_threshold {
                        self.last_active.insert(id.clone(), now);
                    }
                }
                self.peaks = peaks;
                self.render("");
            }
            MixerEvent::Refused(reason) => {
                eprintln!("mixer: {reason}");
                self.recent.clear();
                self.render(&reason);
            }
            MixerEvent::Offline(reason) => {
                if self.online || self.status != reason {
                    eprintln!("mixer: {reason}");
                }
                self.online = false;
                self.status = reason;
                self.capture.store(false, Ordering::Relaxed);
                self.peaks.clear();
                self.last_active.clear();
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
            && apps::focused(&self.streams, self.focused).into_iter().any(|stream| !self.channels_of(stream).is_empty());
        if known {
            return;
        }
        match timeout(STREAMS_WAIT, self.streams_rx.recv()).await {
            Ok(Some(streams)) => self.streams_found(streams),
            // Not again for every click of the same turn.
            _ => self.streams_read = Some(Instant::now()),
        }
    }

    fn mix(&self) -> String {
        let known = |id: &str| self.state.mixes.iter().any(|mix| mix.id == id);
        if known(&self.settings.mix) {
            return self.settings.mix.clone();
        }
        self.state.default_monitor_mix.clone().unwrap_or_else(|| "monitor".into())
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
        let now = Instant::now();
        let hold = Duration::from_millis(self.settings.active_hold_ms);
        let mix = self.mix();
        let focused: HashSet<&str> = if self.settings.follow_focused_app {
            apps::focused(&self.streams, self.focused)
                .into_iter()
                .flat_map(|stream| self.channels_of(stream))
                .collect()
        } else {
            HashSet::new()
        };
        let keep = self.wheel.retains_inactive_selection(&self.wheel_settings());
        let mut shown = Vec::new();
        let mut channels = Vec::new();
        for channel in self.state.channels.iter().filter(|channel| !channel.hardware && !channel.microphone) {
            let session_channel = focused.contains(channel.id.as_str());
            // A quiet moment in the focused game must not hand the wheel to
            // the music, so its channel always counts as playing.
            let active = session_channel
                || self.last_active.get(&channel.id).is_some_and(|at| now - *at <= hold);
            let selected = self.selection.as_ref() == Some(&channel.id);
            if self.settings.only_active_channels && !active && !(keep && selected) {
                continue;
            }
            channels.push(wheel::Channel {
                id: shown.len() as u64,
                active,
                session_channel,
                peak: Decimal::from_f32(self.peaks.get(&channel.id).copied().unwrap_or(0.0)).unwrap_or_default(),
                mix: channel
                    .levels
                    .get(&mix)
                    .and_then(|level| Decimal::from_f64(*level))
                    .map(|level| wheel::Mix { id: 0, level }),
            });
            shown.push(channel);
        }
        (WheelView { foreground_process_id: self.focused, channels }, shown)
    }

    /// Where a stream plays. A paused or starting one is not connected to any
    /// channel; OpenXLR still knows which one it belongs to.
    fn channels_of<'a>(&'a self, stream: &'a Stream) -> Vec<&'a str> {
        let playing: Vec<_> = stream.sinks.iter().filter_map(|sink| sink.strip_prefix(CHANNEL_SINK)).collect();
        if !playing.is_empty() {
            return playing;
        }
        apps::app_for(&self.state.streams, stream).map(|app| app.channel_id.as_str()).into_iter().collect()
    }

    fn focused_app(&self) -> Option<&App> {
        apps::focused(&self.streams, self.focused)
            .into_iter()
            .find_map(|stream| apps::app_for(&self.state.streams, stream))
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
            // Guessing could make it jump, and its channel must stay as it is.
            let Some(current) = app.live_volume else {
                let status = format!("{} has not played yet", app.label);
                self.target = None;
                self.render(&status);
                return;
            };
            // An app that OpenXLR boosted above 100% may come down from there.
            let level = (current + step).clamp(0.0, current.max(1.0));
            let identity = app.identity.clone();
            let _ = self.commands.send(mixer::set_app_volume(&identity, level));
            self.changed(Target::App(identity), String::new(), level);
            self.render("");
            return;
        }

        let (view, channels) = self.view();
        let ids: Vec<String> = channels.iter().map(|channel| channel.id.clone()).collect();
        let selected = ids.iter().position(|id| Some(id) == self.selection.as_ref());
        self.wheel.select(selected.unwrap_or(0));
        let wanted = self.wheel.process(action, now, &settings, &view);
        let chosen = ids.get(self.wheel.selected()).cloned();
        if self.settings.follow_focused_app && !view.channels.iter().any(|channel| channel.session_channel) && self.unmatched != self.focused {
            self.unmatched = self.focused;
            eprintln!("focus: process {} plays nothing the mixer knows: {:?}", self.focused, apps::focused(&self.streams, self.focused));
        }
        self.selection = chosen.clone();
        self.target = chosen.map(Target::Channel);
        let mix = self.mix();
        for command in wanted {
            if let WheelCommand::SetVolume { channel, level, .. } = command {
                let (id, level) = (&ids[channel as usize], level.to_f64().unwrap_or(0.0));
                let _ = self.commands.send(mixer::set_level(id, &mix, level));
                self.changed(Target::Channel(id.clone()), mix.clone(), level);
            }
        }
        self.render("");
    }

    fn changed(&mut self, target: Target, mix: String, level: f64) {
        store(&mut self.state, &target, &mix, level);
        self.recent.retain(|(old, old_mix, _, _)| *old != target || *old_mix != mix);
        self.recent.push((target.clone(), mix, level, Instant::now()));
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
                    volume: app.live_volume.unwrap_or(0.0),
                    peak: self.peaks.get(&app.channel_id).copied().unwrap_or(0.0),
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
        let (channel, mix) = (channels[position], self.mix());
        let mix_name = self.state.mixes.iter().find(|item| item.id == mix).map_or(mix.as_str(), |item| &item.name);
        HudModel {
            title: channel.name.clone(),
            icon: channel.name.clone(),
            detail: format!("{mix_name} · {} of {}", position + 1, channels.len()),
            volume: channel.levels.get(&mix).copied().unwrap_or(0.0),
            muted: channel.muted_in.contains(&mix),
            peak: self.peaks.get(&channel.id).copied().unwrap_or(0.0),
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
            TrayAction::Assign { identity, channel } => {
                let _ = self.commands.send(mixer::assign_app(&identity, &channel));
                self.streams_read = None;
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
            TrayAction::OpenMixer => {
                if let Err(error) = tokio::process::Command::new("openxlr").spawn() {
                    eprintln!("cannot open OpenXLR: {error}");
                }
            }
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
            mix: self.mix(),
            mixes: self.state.mixes.iter().map(|mix| (mix.id.clone(), mix.name.clone())).collect(),
            channels: self
                .state
                .channels
                .iter()
                .filter(|channel| channel.takes_apps())
                .map(|channel| (channel.id.clone(), channel.name.clone()))
                .collect(),
            apps: tray::running_apps(&self.state.streams),
            screens: self.screens.clone(),
        };
        if model != self.shown {
            self.shown = model.clone();
            if let Some(tray) = &self.tray {
                tray.update(|tray| tray.model = model).await;
            }
        }
    }
}

fn store(state: &mut MixerState, target: &Target, mix: &str, level: f64) {
    match target {
        Target::Channel(id) => {
            if let Some(channel) = state.channels.iter_mut().find(|channel| channel.id == *id) {
                channel.levels.insert(mix.to_owned(), level);
            }
        }
        Target::App(identity) => {
            if let Some(app) = state.streams.iter_mut().find(|app| app.identity == *identity) {
                app.live_volume = Some(level);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn controller() -> (Controller, UnboundedReceiver<Value>) {
        let (commands, sent) = unbounded_channel();
        let (screens, _) = unbounded_channel();
        let settings = Settings { show_hud: false, ..Default::default() };
        let mut controller =
            Controller::new(settings, PathBuf::new(), commands, screens, Arc::default());
        let channel = |id: &str, level| Channel {
            id: id.into(),
            name: id.into(),
            levels: HashMap::from([("monitor".to_owned(), level)]),
            ..Default::default()
        };
        controller.mixer_event(MixerEvent::State(MixerState {
            channels: vec![channel("game", 0.5), channel("music", 0.8)],
            streams: vec![App {
                identity: "game.x86".into(), channel_id: "game".into(), serial: 9,
                active: true, live_volume: Some(1.0), ..Default::default()
            }],
            default_monitor_mix: Some("monitor".into()),
            ..Default::default()
        }));
        controller.streams = vec![Stream { pid: 4242, serial: 9, sinks: vec!["OpenXLR_ch_game".into()], ..Default::default() }];
        controller.streams_read = Some(Instant::now());
        // Music is loud, the game is silent.
        controller.mixer_event(MixerEvent::Meters(HashMap::from([("music".to_owned(), 0.9)])));
        (controller, sent)
    }

    #[tokio::test]
    async fn the_focused_game_wins_over_louder_music() {
        let (mut controller, mut sent) = controller();
        controller.focused = 4242;
        controller.turn(WheelAction::CounterClockwise).await;
        assert_eq!(sent.try_recv().unwrap(), mixer::set_level("game", "monitor", 0.48));
    }

    #[tokio::test]
    async fn a_focused_game_that_is_paused_keeps_the_wheel() {
        let (mut controller, mut sent) = controller();
        controller.focused = 4242;
        controller.streams[0].sinks.clear();
        controller.turn(WheelAction::CounterClockwise).await;
        assert_eq!(sent.try_recv().unwrap(), mixer::set_level("game", "monitor", 0.48));
    }

    #[tokio::test]
    async fn without_a_match_the_loudest_channel_is_used() {
        let (mut controller, mut sent) = controller();
        controller.turn(WheelAction::Clockwise).await;
        assert_eq!(sent.try_recv().unwrap(), mixer::set_level("music", "monitor", 0.82));
    }

    #[tokio::test]
    async fn app_only_mode_leaves_the_channel_alone() {
        let (mut controller, mut sent) = controller();
        controller.settings.focused_app_only = true;
        controller.focused = 4242;
        controller.turn(WheelAction::CounterClockwise).await;
        assert_eq!(sent.try_recv().unwrap(), mixer::set_app_volume("game.x86", 0.98));
        assert!(sent.try_recv().is_err());
    }

    #[tokio::test]
    async fn app_only_mode_never_moves_the_channel_of_a_quiet_app() {
        let (mut controller, mut sent) = controller();
        controller.settings.focused_app_only = true;
        controller.focused = 4242;
        // Left out after it was known: the known volume still counts.
        let mut quiet = controller.state.clone();
        quiet.streams[0].live_volume = None;
        controller.mixer_event(MixerEvent::State(quiet));
        controller.turn(WheelAction::CounterClockwise).await;
        assert_eq!(sent.try_recv().unwrap(), mixer::set_app_volume("game.x86", 0.98));
        // Never known: nothing moves.
        controller.state.streams[0].live_volume = None;
        controller.turn(WheelAction::CounterClockwise).await;
        assert!(sent.try_recv().is_err());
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
        assert_eq!(sent.try_recv().unwrap(), mixer::set_level("game", "monitor", 0.48));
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
        assert_eq!(controller.state.channels[0].levels["monitor"], 0.48);
    }
}
