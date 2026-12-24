//! Channels without a mixer program. A channel is a volume shared by its
//! apps: each app's own stream volume in PipeWire is set to
//! channel volume x app volume. No audio passes through NoiseToggle, so
//! EasyEffects or any other effects keep working on the result.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::time::{Instant, sleep_until};

use crate::apps;
use crate::settings::write_atomic;

/// Channel of apps whose volume is not touched.
pub const UNMANAGED: &str = "ignore";
/// Where apps go that nothing is known about, and those of a removed channel.
const FALLBACK: &str = "system";
/// PipeWire's 100%.
const FULL: f64 = 65_536.0;
/// An app may be boosted this far in the desktop's own volume settings.
const BOOST: f64 = 1.5;
/// A volume read back right after it was set can still be the old one.
const SETTLE: Duration = Duration::from_millis(1_000);
const DEBOUNCE: Duration = Duration::from_millis(60);
const SAVE_DELAY: Duration = Duration::from_millis(500);
const PACTL_LIMIT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MixerState {
    pub channels: Vec<Channel>,
    #[serde(rename = "apps")]
    pub streams: Vec<App>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub volume: f64,
    pub muted: bool,
}

impl Default for Channel {
    fn default() -> Self {
        Self { id: String::new(), name: String::new(), volume: 1.0, muted: false }
    }
}

/// One application, remembered also while it is not running.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct App {
    pub identity: String,
    pub label: String,
    pub channel_id: String,
    /// Relative to its channel.
    pub volume: f64,
    /// `object.serial` of its streams. Empty while it is not running.
    pub serials: Vec<i64>,
    /// At least one stream is playing, not paused.
    pub active: bool,
}

impl Default for App {
    fn default() -> Self {
        Self {
            identity: String::new(),
            label: String::new(),
            channel_id: FALLBACK.into(),
            volume: 1.0,
            serials: Vec::new(),
            active: false,
        }
    }
}

impl App {
    pub fn running(&self) -> bool {
        !self.serials.is_empty()
    }
}

#[derive(Debug)]
pub enum MixerEvent {
    State(MixerState),
    Offline(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Command {
    SetLevel { channel: String, value: f64 },
    SetMuted { channel: String, muted: bool },
    SetAppVolume { identity: String, value: f64 },
    Assign { identity: String, channel: String },
    Forget { identity: String },
    AddChannel { name: String },
    RenameChannel { channel: String, name: String },
    RemoveChannel { channel: String },
}

fn default_state() -> MixerState {
    let channel = |id: &str, name: &str| Channel { id: id.into(), name: name.into(), ..Default::default() };
    MixerState {
        channels: vec![
            channel("game", "Game"),
            channel("voicechat", "Voice Chat"),
            channel("music", "Music"),
            channel("browser", "Browser"),
            channel(FALLBACK, "System"),
        ],
        streams: Vec::new(),
    }
}

/// A playing or paused stream as PipeWire reports it.
#[derive(Clone, Debug, PartialEq)]
struct Live {
    index: i64,
    identity: String,
    label: String,
    category: &'static str,
    volume: u32,
    muted: bool,
    paused: bool,
}

/// What a stream was last set to.
#[derive(Clone, Copy, Debug)]
struct Applied {
    volume: u32,
    /// Of the stream, which may be muted on its own.
    muted: bool,
    channel_muted: bool,
    at: Instant,
}

#[derive(Debug, PartialEq)]
struct Change {
    index: i64,
    volume: Option<u32>,
    muted: Option<bool>,
}

struct Engine {
    path: PathBuf,
    state: MixerState,
    live: Vec<Live>,
    applied: HashMap<i64, Applied>,
}

impl Engine {
    fn load(path: &Path) -> anyhow::Result<Self> {
        let mut state = match std::fs::read_to_string(path) {
            // A typo in the file must not be overwritten with defaults.
            Ok(text) => toml::from_str(&text).with_context(|| format!("{} is not valid", path.display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => default_state(),
            Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
        };
        if !state.channels.iter().any(|channel| channel.id == FALLBACK) {
            state.channels.push(Channel { id: FALLBACK.into(), name: "System".into(), ..Default::default() });
        }
        for channel in &mut state.channels {
            channel.volume = level(channel.volume, 1.0);
        }
        let known: Vec<String> = state.channels.iter().map(|channel| channel.id.clone()).collect();
        for app in &mut state.streams {
            app.volume = level(app.volume, BOOST);
            app.serials.clear();
            app.active = false;
            if app.channel_id != UNMANAGED && !known.contains(&app.channel_id) {
                app.channel_id = FALLBACK.into();
            }
        }
        Ok(Self { path: path.to_owned(), state, live: Vec::new(), applied: HashMap::new() })
    }

    fn save(&self) {
        let mut state = self.state.clone();
        for app in &mut state.streams {
            app.serials.clear();
            app.active = false;
        }
        let saved = toml::to_string_pretty(&state)
            .map_err(anyhow::Error::from)
            .and_then(|text| write_atomic(&self.path, &text));
        if let Err(error) = saved {
            eprintln!("mixer: cannot save the channels: {error:#}");
        }
    }

    fn channel(&mut self, id: &str) -> Option<&mut Channel> {
        self.state.channels.iter_mut().find(|channel| channel.id == id)
    }

    fn app(&mut self, identity: &str) -> Option<&mut App> {
        self.state.streams.iter_mut().find(|app| app.identity == identity)
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::SetLevel { channel, value } => {
                if let Some(channel) = self.channel(&channel) {
                    channel.volume = level(value, 1.0);
                }
            }
            Command::SetMuted { channel, muted } => {
                if let Some(channel) = self.channel(&channel) {
                    channel.muted = muted;
                }
            }
            Command::SetAppVolume { identity, value } => {
                if let Some(app) = self.app(&identity) {
                    app.volume = level(value, BOOST);
                }
            }
            Command::Assign { identity, channel } => {
                if (channel == UNMANAGED || self.channel(&channel).is_some())
                    && let Some(app) = self.app(&identity)
                {
                    app.channel_id = channel;
                }
            }
            // A running app would come straight back.
            Command::Forget { identity } => {
                self.state.streams.retain(|app| app.identity != identity || app.running());
            }
            Command::AddChannel { name } => {
                let name = name.trim();
                if !name.is_empty() {
                    let id = (1..)
                        .map(|number| format!("custom{number}"))
                        .find(|id| self.state.channels.iter().all(|channel| channel.id != *id))
                        .expect("there is always a free number");
                    self.state.channels.push(Channel { id, name: name.into(), ..Default::default() });
                }
            }
            Command::RenameChannel { channel, name } => {
                let name = name.trim();
                if !name.is_empty()
                    && let Some(channel) = self.channel(&channel)
                {
                    channel.name = name.into();
                }
            }
            Command::RemoveChannel { channel } => {
                if channel != FALLBACK {
                    self.state.channels.retain(|item| item.id != channel);
                    for app in self.state.streams.iter_mut().filter(|app| app.channel_id == channel) {
                        app.channel_id = FALLBACK.into();
                    }
                }
            }
        }
    }

    /// Takes in what plays now. True when it has to be looked at again,
    /// because a volume was set too recently to be believed.
    fn observe(&mut self, live: Vec<Live>, now: Instant) -> bool {
        let mut again = false;
        self.applied.retain(|index, _| live.iter().any(|stream| stream.index == *index));
        for app in &mut self.state.streams {
            app.serials.clear();
            app.active = false;
        }
        for stream in &live {
            let position = self.state.streams.iter().position(|app| app.identity == stream.identity);
            let known = position.is_some();
            let position = position.unwrap_or_else(|| {
                let channel_id = match self.state.channels.iter().any(|channel| channel.id == stream.category) {
                    true => stream.category,
                    false => FALLBACK,
                };
                self.state.streams.push(App {
                    identity: stream.identity.clone(),
                    label: stream.label.clone(),
                    channel_id: channel_id.into(),
                    // Keeps a volume chosen before NoiseToggle was there.
                    volume: level(f64::from(stream.volume) / FULL, BOOST),
                    ..Default::default()
                });
                self.state.streams.len() - 1
            });
            let app = &mut self.state.streams[position];
            app.label.clone_from(&stream.label);
            app.serials.push(stream.index);
            app.active |= !stream.paused;

            let Some(applied) = self.applied.get_mut(&stream.index).filter(|_| known) else { continue };
            let differs = applied.volume.abs_diff(stream.volume) > 400;
            if !differs && applied.muted == stream.muted {
                continue;
            }
            if now - applied.at < SETTLE {
                again = true;
                continue;
            }
            // Changed elsewhere: in the desktop's volume settings, or by the
            // app itself. That becomes the app's own volume.
            applied.muted = stream.muted;
            applied.volume = stream.volume;
            if app.channel_id == UNMANAGED || !differs {
                continue;
            }
            let channel = self.state.channels.iter().find(|channel| channel.id == app.channel_id);
            if let Some(channel) = channel.filter(|channel| channel.volume > 0.0) {
                app.volume = level(f64::from(stream.volume) / FULL / channel.volume, BOOST);
            }
        }
        self.live = live;
        again
    }

    /// The changes that bring every stream to its volume.
    fn plan(&mut self, now: Instant) -> Vec<Change> {
        let mut changes = Vec::new();
        for stream in &self.live {
            let Some(app) = self.state.streams.iter().find(|app| app.identity == stream.identity) else { continue };
            let before = self.applied.get(&stream.index).copied();
            let channel = self.state.channels.iter().find(|channel| channel.id == app.channel_id);
            let (volume, muted) = match channel {
                Some(channel) => (raw(channel.volume * app.volume), channel.muted),
                // Left alone. One that was managed gets its own volume back.
                None if before.is_some() => (raw(app.volume), false),
                None => continue,
            };
            let (old_volume, old_muted) =
                before.map_or((stream.volume, stream.muted), |old| (old.volume, old.channel_muted));
            // Muting a single app in the desktop's settings stays possible:
            // only a new stream or a change of the channel sets the mute.
            let change = Change {
                index: stream.index,
                volume: (volume.abs_diff(old_volume) > 1).then_some(volume),
                muted: (muted != old_muted).then_some(muted),
            };
            let written = change.volume.is_some() || change.muted.is_some();
            let at = match before {
                Some(old) if !written => old.at,
                _ => now,
            };
            if channel.is_some() {
                let stream_muted = change.muted.unwrap_or(before.map_or(stream.muted, |old| old.muted));
                self.applied.insert(stream.index, Applied { volume, muted: stream_muted, channel_muted: muted, at });
            } else {
                self.applied.remove(&stream.index);
            }
            if written {
                changes.push(change);
            }
        }
        changes
    }

    async fn push(&mut self) {
        for change in self.plan(Instant::now()) {
            let index = change.index.to_string();
            // A stream that ended meanwhile is no error.
            if let Some(volume) = change.volume {
                let _ = pactl(&["set-sink-input-volume", &index, &volume.to_string()]).await;
            }
            if let Some(muted) = change.muted {
                let _ = pactl(&["set-sink-input-mute", &index, if muted { "1" } else { "0" }]).await;
            }
        }
    }

    async fn refresh(&mut self) -> anyhow::Result<bool> {
        let list = pactl(&["--format=json", "list", "sink-inputs"]).await?;
        let list = serde_json::from_slice(&list).context("unexpected answer from pactl")?;
        let again = self.observe(parse(&list), Instant::now());
        self.push().await;
        Ok(again)
    }
}

fn level(value: f64, most: f64) -> f64 {
    if value.is_finite() { value.clamp(0.0, most) } else { 1.0 }
}

fn raw(volume: f64) -> u32 {
    (volume * FULL).round() as u32
}

async fn pactl(arguments: &[&str]) -> anyhow::Result<Vec<u8>> {
    let output = tokio::process::Command::new("pactl")
        .args(arguments)
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(PACTL_LIMIT, output)
        .await
        .context("the sound system does not answer")?
        .context("cannot run pactl")?;
    ensure!(output.status.success(), "the sound system is not running");
    Ok(output.stdout)
}

fn parse(list: &Value) -> Vec<Live> {
    let mut streams: Vec<Live> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|stream| {
            let properties = &stream["properties"];
            let text = |key: &str| properties[key].as_str().unwrap_or_default();
            // The effects themselves are no app: turning them down would
            // turn down everything.
            if text("application.id") == "com.github.wwmm.easyeffects"
                || text("application.name").eq_ignore_ascii_case("easyeffects")
                || text("node.name").starts_with("ee_")
                || text("node.name").starts_with("OpenXLR_")
                || text("node.name").starts_with("output.OpenXLR_")
            {
                return None;
            }
            let (binary, name) = (text("application.process.binary"), text("application.name"));
            let name = if name.is_empty() { text("node.name") } else { name };
            let identity = apps::identity(binary, name);
            if identity.is_empty() {
                return None;
            }
            let volume = stream["volume"].as_object()?.values().filter_map(|side| side["value"].as_u64()).max()?;
            Some(Live {
                index: stream["index"].as_i64()?,
                label: apps::label(binary, name),
                category: apps::category(&identity, binary, name, text("application.process.id").parse().ok()),
                identity,
                volume: u32::try_from(volume).ok()?,
                muted: stream["mute"].as_bool().unwrap_or(false),
                paused: stream["corked"].as_bool().unwrap_or(false),
            })
        })
        .collect();
    streams.sort_by_key(|stream| stream.index);
    streams
}

pub fn channels_path(settings: &Path) -> PathBuf {
    settings.with_file_name("channels.toml")
}

/// Runs for the life of the program, also over restarts of the sound system.
pub async fn run(path: PathBuf, events: UnboundedSender<MixerEvent>, mut commands: UnboundedReceiver<Command>) {
    let mut engine = match Engine::load(&path) {
        Ok(engine) => engine,
        Err(error) => {
            let _ = events.send(MixerEvent::Offline(format!("{error:#}")));
            return;
        }
    };
    loop {
        let error = match session(&mut engine, &events, &mut commands).await {
            Ok(()) => return,
            Err(error) => error,
        };
        if events.send(MixerEvent::Offline(format!("{error:#}"))).is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        // Volume changes asked for while offline must not land later.
        while commands.try_recv().is_ok() {}
    }
}

async fn at(when: Option<Instant>) {
    match when {
        Some(when) => sleep_until(when).await,
        None => std::future::pending().await,
    }
}

async fn session(
    engine: &mut Engine,
    events: &UnboundedSender<MixerEvent>,
    commands: &mut UnboundedReceiver<Command>,
) -> anyhow::Result<()> {
    let mut watcher = tokio::process::Command::new("pactl")
        .arg("subscribe")
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("cannot run pactl")?;
    let mut lines = BufReader::new(watcher.stdout.take().context("pactl has no output")?).lines();
    engine.applied.clear();
    let mut again = engine.refresh().await?;
    let mut sent = engine.state.clone();
    if events.send(MixerEvent::State(sent.clone())).is_err() {
        return Ok(());
    }
    let mut refresh_at = again.then(|| Instant::now() + SETTLE);
    let mut save_at = None;
    loop {
        tokio::select! {
            line = lines.next_line() => match line? {
                Some(line) if line.contains("sink-input") => {
                    let soon = Instant::now() + DEBOUNCE;
                    refresh_at = Some(refresh_at.map_or(soon, |at| soon.min(at)));
                }
                Some(_) => continue,
                None => bail!("the sound system stopped"),
            },
            command = commands.recv() => {
                let Some(command) = command else {
                    engine.save();
                    return Ok(());
                };
                engine.command(command);
                // A fast turn sends many; only the last volume is worth setting.
                while let Ok(command) = commands.try_recv() {
                    engine.command(command);
                }
                engine.push().await;
            }
            () = at(refresh_at) => {
                again = engine.refresh().await?;
                refresh_at = again.then(|| Instant::now() + SETTLE);
            }
            () = at(save_at) => {
                save_at = None;
                engine.save();
            }
        }
        if engine.state != sent {
            sent = engine.state.clone();
            save_at.get_or_insert(Instant::now() + SAVE_DELAY);
            if events.send(MixerEvent::State(sent.clone())).is_err() {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Engine {
        Engine { path: PathBuf::new(), state: default_state(), live: Vec::new(), applied: HashMap::new() }
    }

    fn live(index: i64, identity: &str, category: &'static str, volume: f64) -> Live {
        Live {
            index, identity: identity.into(), label: identity.into(), category,
            volume: raw(volume), muted: false, paused: false,
        }
    }

    fn set(channel: &str, value: f64) -> Command {
        Command::SetLevel { channel: channel.into(), value }
    }

    #[test]
    fn a_channel_moves_its_apps_and_no_others() {
        let mut engine = engine();
        let now = Instant::now();
        engine.observe(vec![live(1, "game", "game", 1.0), live(2, "spotify", "music", 0.5)], now);
        assert!(engine.plan(now).is_empty(), "nothing may jump at the start");
        engine.command(set("music", 0.5));
        assert_eq!(engine.plan(now), [Change { index: 2, volume: Some(raw(0.25)), muted: None }]);
        assert!(engine.plan(now).is_empty());
    }

    #[test]
    fn a_new_stream_of_a_known_app_gets_its_volume_and_mute() {
        let mut engine = engine();
        let now = Instant::now();
        engine.observe(vec![live(1, "game", "game", 1.0)], now);
        engine.command(set("game", 0.4));
        engine.command(Command::SetMuted { channel: "game".into(), muted: true });
        engine.plan(now);
        engine.observe(vec![], now);
        assert!(!engine.state.streams[0].running());
        engine.observe(vec![live(7, "game", "game", 1.0)], now);
        assert_eq!(engine.plan(now), [Change { index: 7, volume: Some(raw(0.4)), muted: Some(true) }]);
    }

    #[test]
    fn a_change_made_elsewhere_is_kept_but_a_late_report_is_not() {
        let mut engine = engine();
        let now = Instant::now();
        engine.observe(vec![live(1, "game", "game", 1.0)], now);
        engine.plan(now);
        engine.command(set("game", 0.5));
        engine.plan(now);
        assert!(engine.observe(vec![live(1, "game", "game", 1.0)], now), "too early to tell");
        assert_eq!(engine.state.streams[0].volume, 1.0);
        let later = now + SETTLE * 2;
        assert!(!engine.observe(vec![live(1, "game", "game", 0.25)], later));
        assert!((engine.state.streams[0].volume - 0.5).abs() < 0.001);
        assert!(engine.plan(later).is_empty(), "it must not be fought over");
    }

    #[test]
    fn muting_one_app_elsewhere_is_respected() {
        let mut engine = engine();
        let now = Instant::now();
        engine.observe(vec![live(1, "game", "game", 1.0)], now);
        engine.plan(now);
        let later = now + SETTLE * 2;
        engine.observe(vec![Live { muted: true, ..live(1, "game", "game", 1.0) }], later);
        assert!(engine.plan(later).iter().all(|change| change.muted.is_none()));
    }

    #[test]
    fn apps_left_alone_are_not_touched() {
        let mut engine = engine();
        let now = Instant::now();
        engine.observe(vec![live(1, "game", "game", 1.0)], now);
        engine.command(set("game", 0.5));
        engine.plan(now);
        engine.command(Command::Assign { identity: "game".into(), channel: UNMANAGED.into() });
        assert_eq!(engine.plan(now), [Change { index: 1, volume: Some(raw(1.0)), muted: None }]);
        engine.command(set("game", 0.1));
        engine.observe(vec![live(1, "game", "game", 0.3)], now);
        assert!(engine.plan(now).is_empty());
    }

    #[test]
    fn removing_a_channel_keeps_its_apps() {
        let mut engine = engine();
        engine.observe(vec![live(1, "game", "game", 1.0)], Instant::now());
        engine.command(Command::AddChannel { name: " Films ".into() });
        engine.command(Command::Assign { identity: "game".into(), channel: "custom1".into() });
        assert_eq!(engine.state.streams[0].channel_id, "custom1");
        engine.command(Command::RemoveChannel { channel: "custom1".into() });
        engine.command(Command::RemoveChannel { channel: FALLBACK.into() });
        assert_eq!(engine.state.streams[0].channel_id, FALLBACK);
        assert_eq!(engine.state.channels.len(), 5);
    }

    #[test]
    fn channels_survive_a_restart() {
        let path = std::env::temp_dir().join(format!("nt-channels-{}.toml", std::process::id()));
        let mut first = Engine::load(&path).unwrap();
        first.path = path.clone();
        first.observe(vec![live(1, "game", "game", 1.0)], Instant::now());
        first.command(set("game", 0.3));
        first.save();
        let second = Engine::load(&path).unwrap();
        assert_eq!(second.state.channels[0].volume, 0.3);
        assert_eq!(second.state.streams[0].channel_id, "game");
        assert!(!second.state.streams[0].running());
        std::fs::write(&path, "channels = 3").unwrap();
        assert!(Engine::load(&path).is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn reads_streams_and_skips_the_effects() {
        let list = serde_json::json!([
            {"index": 304, "mute": false, "corked": false,
             "volume": {"front-left": {"value": 65536}, "front-right": {"value": 32768}},
             "properties": {"application.name": "vesktop", "application.process.binary": "vesktop"}},
            {"index": 5, "volume": {"mono": {"value": 65536}},
             "properties": {"application.name": "easyeffects", "node.name": "ee_soe_output"}}
        ]);
        let streams = parse(&list);
        assert_eq!(streams.len(), 1);
        assert_eq!((streams[0].index, streams[0].volume, streams[0].category), (304, 65536, "voicechat"));
        assert_eq!(streams[0].label, "Vesktop");
    }
}
