//! Client for the OpenXLR daemon's local WebSocket API.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::UnixStream;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::Message;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MixerState {
    pub channels: Vec<Channel>,
    pub mixes: Vec<Mix>,
    pub streams: Vec<App>,
    pub default_monitor_mix: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub levels: HashMap<String, f64>,
    pub muted_in: Vec<String>,
    pub hardware: bool,
    pub microphone: bool,
    pub capture_source: Option<String>,
}

impl Channel {
    /// Apps can be put in it. Hardware and capture inputs are excluded.
    pub fn takes_apps(&self) -> bool {
        !self.hardware && self.capture_source.is_none()
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Mix {
    pub id: String,
    pub name: String,
}

/// One application as OpenXLR remembers it, running or not.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct App {
    pub serial: i64,
    pub label: String,
    pub identity: String,
    pub channel_id: String,
    pub active: bool,
    pub running: bool,
    pub live_volume: Option<f64>,
}

#[derive(Debug)]
pub enum MixerEvent {
    State(MixerState),
    /// Highest side of each channel's meter, by channel id.
    Meters(HashMap<String, f32>),
    /// The daemon refused a command.
    Refused(String),
    Offline(String),
}

pub fn set_level(channel: &str, mix: &str, value: f64) -> Value {
    json!({"cmd": "setLevel", "channel": channel, "mix": mix, "value": value})
}

pub fn set_app_volume(identity: &str, value: f64) -> Value {
    json!({"cmd": "setAppVolume", "identity": identity, "value": value})
}

pub fn assign_app(identity: &str, channel: &str) -> Value {
    json!({"cmd": "assignApp", "identity": identity, "channel": channel})
}

fn socket_path() -> anyhow::Result<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    Ok(PathBuf::from(base).join("openxlr/control.sock"))
}

/// Stays connected for the life of the program, retrying when OpenXLR restarts.
pub async fn run(events: UnboundedSender<MixerEvent>, mut commands: UnboundedReceiver<Value>) {
    let mut delay = Duration::from_secs(1);
    loop {
        let mut connected = false;
        let error = match session(&events, &mut commands, &mut connected).await {
            Ok(()) => return,
            Err(error) => error,
        };
        if events.send(MixerEvent::Offline(format!("{error:#}"))).is_err() {
            return;
        }
        if connected {
            delay = Duration::from_secs(1);
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_secs(8));
        // Volume changes asked for while offline must not land later.
        while commands.try_recv().is_ok() {}
    }
}

async fn session(
    events: &UnboundedSender<MixerEvent>,
    commands: &mut UnboundedReceiver<Value>,
    connected: &mut bool,
) -> anyhow::Result<()> {
    let stream = UnixStream::connect(socket_path()?).await.context("OpenXLR is not running")?;
    let (socket, _) = tokio_tungstenite::client_async("ws://localhost/ws", stream)
        .await
        .context("OpenXLR refused the connection")?;
    let (mut write, mut read) = socket.split();
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(command) => write.send(Message::text(command.to_string())).await?,
                None => return Ok(()),
            },
            message = read.next() => match message {
                Some(message) => {
                    if let Message::Text(text) = message?
                        && let Some(event) = parse(&text)?
                    {
                        *connected = true;
                        if events.send(event).is_err() {
                            return Ok(());
                        }
                    }
                }
                None => bail!("OpenXLR closed the connection"),
            },
        }
    }
}

fn parse(text: &str) -> anyhow::Result<Option<MixerEvent>> {
    let mut message: Value = serde_json::from_str(text)?;
    Ok(match message["type"].as_str() {
        Some("state") => match message["mixer"].take() {
            Value::Null => Some(MixerEvent::Offline("OpenXLR is waiting for audio".into())),
            mixer => Some(MixerEvent::State(
                serde_json::from_value(mixer).context("unexpected OpenXLR state")?,
            )),
        },
        Some("meters") => {
            let levels = message["levels"].as_object().into_iter().flatten();
            Some(MixerEvent::Meters(
                levels
                    .filter_map(|(key, value)| {
                        let sides = value.as_array()?.iter().filter_map(Value::as_f64);
                        Some((key.strip_prefix("ch:")?.to_owned(), sides.fold(0.0, f64::max) as f32))
                    })
                    .collect(),
            ))
        }
        Some("error") => Some(MixerEvent::Refused(
            message["message"].as_str().unwrap_or("OpenXLR refused a command").to_owned(),
        )),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_state_and_meters() {
        let state = r#"{"type":"state","mixer":{"channels":[{"id":"game","name":"Game",
            "levels":{"monitor":0.5},"mutedIn":[],"captureSource":null}],
            "streams":[{"label":"Balatro","identity":"balatro","channelId":"game","active":true}],
            "defaultMonitorMix":"monitor","somethingNew":1}}"#;
        let Some(MixerEvent::State(state)) = parse(state).unwrap() else { panic!() };
        assert_eq!(state.channels[0].levels["monitor"], 0.5);
        assert!(state.channels[0].takes_apps());
        assert_eq!(state.streams[0].channel_id, "game");

        let meters = r#"{"type":"meters","levels":{"ch:game":[0.2,0.7],"mix:monitor":[1,1]}}"#;
        let Some(MixerEvent::Meters(levels)) = parse(meters).unwrap() else { panic!() };
        assert_eq!(levels, HashMap::from([("game".to_owned(), 0.7)]));
    }

    #[test]
    fn a_daemon_without_a_mixer_counts_as_offline() {
        assert!(matches!(
            parse(r#"{"type":"state","mixer":null}"#).unwrap(),
            Some(MixerEvent::Offline(_))
        ));
        assert!(parse(r#"{"type":"plugins"}"#).unwrap().is_none());
    }
}
