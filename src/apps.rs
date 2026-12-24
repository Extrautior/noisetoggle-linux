//! Which PipeWire streams belong to the focused window, and where they play.

use std::collections::HashMap;
use std::process::Stdio;

use anyhow::ensure;
use serde_json::Value;

use crate::mixer::App;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stream {
    pub serial: i64,
    pub pid: u32,
    pub flatpak: Option<String>,
    pub binary: String,
    pub name: String,
    /// `node.name` of the sinks it plays into.
    pub sinks: Vec<String>,
}

pub async fn snapshot() -> anyhow::Result<Vec<Stream>> {
    let output = tokio::process::Command::new("pw-dump")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    ensure!(output.status.success(), "pw-dump failed");
    Ok(parse(&serde_json::from_slice(&output.stdout)?))
}

fn number(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

fn parse(dump: &Value) -> Vec<Stream> {
    let objects = dump.as_array().map(Vec::as_slice).unwrap_or_default();
    let kind = |object: &Value, suffix: &str| {
        object["type"].as_str().is_some_and(|name| name.ends_with(suffix))
    };
    let mut clients = HashMap::new();
    let mut names = HashMap::new();
    let mut links: HashMap<i64, Vec<i64>> = HashMap::new();
    for object in objects {
        let (Some(id), info) = (object["id"].as_i64(), &object["info"]) else { continue };
        if kind(object, ":Client") {
            clients.insert(id, &info["props"]);
        } else if kind(object, ":Node") {
            names.insert(id, info["props"]["node.name"].as_str().unwrap_or_default());
        } else if kind(object, ":Link")
            && let (Some(from), Some(to)) =
                (info["output-node-id"].as_i64(), info["input-node-id"].as_i64())
        {
            links.entry(from).or_default().push(to);
        }
    }

    let mut streams = Vec::new();
    for object in objects.iter().filter(|object| kind(object, ":Node")) {
        let props = &object["info"]["props"];
        if props["media.class"].as_str() != Some("Stream/Output/Audio") {
            continue;
        }
        let client = number(&props["client.id"]).and_then(|id| clients.get(&id).copied());
        // PulseAudio programs publish their details on the node, native
        // PipeWire programs mostly on their client.
        let property = |key: &str| -> &Value {
            match &props[key] {
                Value::Null => client.map_or(&Value::Null, |client| &client[key]),
                value => value,
            }
        };
        let text = |key: &str| property(key).as_str().unwrap_or_default().to_owned();
        let pid = number(property("application.process.id"))
            .or_else(|| number(property("pipewire.sec.pid")))
            .and_then(|pid| u32::try_from(pid).ok());
        let mut sinks: Vec<String> = object["id"]
            .as_i64()
            .and_then(|id| links.get(&id))
            .into_iter()
            .flatten()
            .filter_map(|sink| names.get(sink).map(|name| (*name).to_owned()))
            .collect();
        sinks.sort();
        sinks.dedup();
        streams.push(Stream {
            serial: number(&props["object.serial"]).unwrap_or(-1),
            pid: pid.unwrap_or(0),
            flatpak: Some(text("pipewire.access.portal.app_id")).filter(|id| !id.is_empty()),
            binary: text("application.process.binary"),
            name: text("application.name"),
            sinks,
        });
    }
    streams
}

/// Streams of the focused process: its own, those of its child processes
/// (browsers play from a helper), or those of the same Flatpak.
pub fn focused<'a>(streams: &'a [Stream], focused_pid: u32) -> Vec<&'a Stream> {
    if focused_pid <= 1 {
        return Vec::new();
    }
    let flatpak = flatpak_id(focused_pid);
    select(streams, focused_pid, flatpak.as_deref(), parent)
}

fn select<'a>(
    streams: &'a [Stream],
    focused: u32,
    flatpak: Option<&str>,
    parent: impl Fn(u32) -> Option<u32>,
) -> Vec<&'a Stream> {
    // A sandboxed stream reports a pid from its own namespace, which could
    // be any unrelated process out here.
    let host = || streams.iter().filter(|stream| stream.flatpak.is_none() && stream.pid > 1);
    let own: Vec<_> = host().filter(|stream| stream.pid == focused).collect();
    if !own.is_empty() {
        return own;
    }
    if flatpak.is_some() {
        return streams.iter().filter(|stream| stream.flatpak.as_deref() == flatpak).collect();
    }
    host()
        .filter(|stream| {
            std::iter::successors(Some(stream.pid), |pid| parent(*pid))
                .take(32)
                .any(|pid| pid == focused)
        })
        .collect()
}

fn parent(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The process name sits in parentheses and may itself contain any of them.
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(1)?.parse().ok().filter(|pid| *pid > 1)
}

fn flatpak_id(pid: u32) -> Option<String> {
    let info = std::fs::read_to_string(format!("/proc/{pid}/root/.flatpak-info")).ok()?;
    info.lines().find_map(|line| line.strip_prefix("name=").map(str::to_owned))
}

/// OpenXLR's entry for a stream. It keeps one per app, under the program's
/// name or, for Windows games, a key of lowercase letters and digits.
pub fn app_for<'a>(apps: &'a [App], stream: &Stream) -> Option<&'a App> {
    let key = |name: &str| -> String {
        let name = name.to_lowercase();
        let name = name.strip_suffix(".exe").unwrap_or(&name);
        name.chars().filter(|c| c.is_alphanumeric()).collect()
    };
    let live = || apps.iter().filter(|app| app.active);
    live().find(|app| app.serial == stream.serial).or_else(|| {
        [&stream.binary, &stream.name].into_iter().map(|name| key(name)).find_map(|wanted| {
            live().find(|app| !wanted.is_empty() && key(&app.identity) == wanted)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dump() -> Value {
        json!([
            {"id": 1, "type": "PipeWire:Interface:Client",
             "info": {"props": {"pipewire.sec.pid": 700, "application.name": "native"}}},
            {"id": 10, "type": "PipeWire:Interface:Node",
             "info": {"props": {"media.class": "Audio/Sink", "node.name": "game-sink"}}},
            {"id": 20, "type": "PipeWire:Interface:Node",
             "info": {"props": {"media.class": "Stream/Output/Audio", "object.serial": 99,
                "application.process.id": "500", "application.process.binary": "Game.exe"}}},
            {"id": 21, "type": "PipeWire:Interface:Node",
             "info": {"props": {"media.class": "Stream/Output/Audio", "client.id": 1}}},
            {"id": 30, "type": "PipeWire:Interface:Link",
             "info": {"output-node-id": 20, "input-node-id": 10}},
            {"id": 31, "type": "PipeWire:Interface:Link",
             "info": {"output-node-id": 20, "input-node-id": 10}}
        ])
    }

    #[test]
    fn reads_pids_and_sinks_from_nodes_and_clients() {
        let streams = parse(&dump());
        assert_eq!(streams.len(), 2);
        assert_eq!((streams[0].pid, streams[0].serial), (500, 99));
        assert_eq!(streams[0].sinks, ["game-sink"]);
        assert_eq!((streams[1].pid, streams[1].name.as_str()), (700, "native"));
    }

    #[test]
    fn focus_matches_own_then_child_processes_but_never_unrelated_ones() {
        let streams = parse(&dump());
        // 500 is a child of 400, which is a child of 300.
        let parent = |pid| HashMap::from([(500, 400), (400, 300)]).get(&pid).copied();
        for pid in [500, 400, 300] {
            let found = select(&streams, pid, None, parent);
            assert_eq!(found.len(), 1, "focused {pid}");
            assert_eq!(found[0].pid, 500);
        }
        assert!(select(&streams, 999, None, parent).is_empty());
    }

    #[test]
    fn flatpaks_match_by_app_id_not_by_sandbox_pid() {
        let stream = Stream { pid: 500, flatpak: Some("com.discordapp.Discord".into()), ..Default::default() };
        let streams = [stream];
        assert!(select(&streams, 500, None, |_| None).is_empty());
        assert_eq!(select(&streams, 80, Some("com.discordapp.Discord"), |_| None).len(), 1);
    }

    #[test]
    fn windows_games_match_openxlr_keys() {
        let app = App { identity: "halflife2".into(), serial: 1, active: true, ..Default::default() };
        let stream = Stream { binary: "Half-Life 2.exe".into(), serial: 2, ..Default::default() };
        assert!(app_for(std::slice::from_ref(&app), &stream).is_some());
        assert!(app_for(&[app], &Stream::default()).is_none());
    }
}
