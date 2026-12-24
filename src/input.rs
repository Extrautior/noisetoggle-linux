//! Volume wheels and media keys, read from evdev.
//!
//! A grabbed device reaches only this program, which keeps the desktop from
//! changing the system volume as well. Every other key on it (play, next) is
//! passed on through a virtual device, and so is the wheel itself while
//! there is no sound system.

use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Context;
use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, Device, EventSummary, EventType, InputEvent, KeyCode};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::wheel::WheelAction;

const PASS_THROUGH: &str = "NoiseToggle media keys";
const RESCAN: Duration = Duration::from_secs(3);

fn action(key: KeyCode) -> Option<WheelAction> {
    match key {
        KeyCode::KEY_VOLUMEUP => Some(WheelAction::Clockwise),
        KeyCode::KEY_VOLUMEDOWN => Some(WheelAction::CounterClockwise),
        KeyCode::KEY_MUTE => Some(WheelAction::Press),
        _ => None,
    }
}

/// Devices to take over: named ones, or anything with volume keys that is
/// not a keyboard for typing or a mouse.
fn wanted(device: &Device, names: &[String]) -> bool {
    let name = device.name().unwrap_or_default().to_lowercase();
    let Some(keys) = device.supported_keys() else { return false };
    if !keys.contains(KeyCode::KEY_VOLUMEUP) || name == PASS_THROUGH.to_lowercase() {
        return false;
    }
    if !names.is_empty() {
        return names.iter().any(|wanted| name.contains(&wanted.to_lowercase()));
    }
    !keys.contains(KeyCode::KEY_A) && !keys.contains(KeyCode::BTN_LEFT)
}

fn nodes() -> Vec<(PathBuf, u64)> {
    std::fs::read_dir("/dev/input")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("event"))
        // A replugged device can get the same path, but never the same inode.
        .filter_map(|entry| Some((entry.path(), entry.metadata().ok()?.ino())))
        .collect()
}

fn pass_through() -> anyhow::Result<VirtualDevice> {
    // Every key except mouse and gamepad buttons, which would make the
    // desktop take this for a pointer or a controller.
    let keys: AttributeSet<KeyCode> =
        (1..0x100).chain(0x160..0x2c0).map(KeyCode::new).collect();
    let builder = VirtualDevice::builder().context("no access to /dev/uinput")?;
    Ok(builder.name(PASS_THROUGH).with_keys(&keys)?.build()?)
}

/// Takes over wheels as they come and go. `capture` is false while there is
/// no mixer to control. Devices are left alone unless their other keys can
/// be passed on.
pub async fn run(
    names: Vec<String>,
    capture: Arc<AtomicBool>,
    actions: UnboundedSender<WheelAction>,
    found: UnboundedSender<String>,
) -> anyhow::Result<()> {
    let mut output = pass_through()?;
    let (forward, mut forwarded) = unbounded_channel::<InputEvent>();
    let mut seen = HashSet::new();
    let mut scan = tokio::time::interval(RESCAN);
    loop {
        tokio::select! {
            _ = scan.tick() => {
                let present = nodes();
                seen.retain(|node| present.contains(node));
                for node in present {
                    // An unreadable node is tried again: permissions arrive
                    // shortly after the device does.
                    if seen.contains(&node) {
                        continue;
                    }
                    let Ok(device) = Device::open(&node.0) else { continue };
                    seen.insert(node);
                    if wanted(&device, &names) {
                        let name = device.name().unwrap_or("unnamed device").to_owned();
                        match take(device, capture.clone(), actions.clone(), forward.clone()) {
                            Ok(()) => { let _ = found.send(name); }
                            Err(error) => eprintln!("wheel: cannot take over {name}: {error:#}"),
                        }
                    }
                }
            }
            Some(event) = forwarded.recv() => output.emit(&[event])?,
        }
    }
}

fn take(
    mut device: Device,
    capture: Arc<AtomicBool>,
    actions: UnboundedSender<WheelAction>,
    forward: UnboundedSender<InputEvent>,
) -> anyhow::Result<()> {
    device.grab()?;
    let mut events = device.into_event_stream()?;
    tokio::spawn(async move {
        let mut passed = HashSet::new();
        // Ends when the device is unplugged.
        while let Ok(event) = events.next_event().await {
            let EventSummary::Key(_, key, value) = event.destructure() else { continue };
            match route(key, value, capture.load(Ordering::Relaxed), &mut passed) {
                Route::Wheel(action) => { let _ = actions.send(action); }
                Route::Pass => { let _ = forward.send(InputEvent::new(EventType::KEY.0, key.0, value)); }
                Route::Drop => {}
            }
        }
        for key in passed {
            let _ = forward.send(InputEvent::new(EventType::KEY.0, key, 0));
        }
    });
    Ok(())
}

#[derive(Debug, PartialEq)]
enum Route {
    Wheel(WheelAction),
    Pass,
    Drop,
}

/// A key goes where its press went, so no key stays stuck down when the
/// mixer comes or goes in between.
fn route(key: KeyCode, value: i32, capture: bool, passed: &mut HashSet<u16>) -> Route {
    let ours = action(key).filter(|_| capture);
    match (value, ours) {
        (1, Some(action)) => Route::Wheel(action),
        (1, None) => {
            passed.insert(key.0);
            Route::Pass
        }
        (0, _) if passed.remove(&key.0) => Route::Pass,
        (2, _) if passed.contains(&key.0) => Route::Pass,
        // Holding a volume key keeps turning; holding mute does not repeat.
        (2, Some(action)) if action != WheelAction::Press => Route::Wheel(action),
        _ => Route::Drop,
    }
}

/// `noisetoggle --check`: what is there and whether it may be used.
pub fn describe(names: &[String]) -> Vec<String> {
    let mut lines = Vec::new();
    match pass_through() {
        Ok(_) => lines.push("ok    media keys can be passed on (/dev/uinput)".to_owned()),
        Err(error) => lines.push(format!("FAIL  {error:#}")),
    }
    let (mut denied, mut wheels) = (0, 0);
    for (path, _) in nodes() {
        match Device::open(&path) {
            Ok(device) if wanted(&device, names) => {
                wheels += 1;
                let id = device.input_id();
                lines.push(format!(
                    "ok    wheel: {} ({:04x}:{:04x}) {}",
                    device.name().unwrap_or("unnamed"), id.vendor(), id.product(), path.display()
                ));
            }
            Ok(_) => {}
            Err(_) => denied += 1,
        }
    }
    if wheels == 0 {
        lines.push(format!(
            "FAIL  no volume wheel found ({denied} devices are not readable, which is normal for keyboards and mice)"
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_ticks_are_taken_and_other_keys_pass() {
        let mut passed = HashSet::new();
        assert_eq!(route(KeyCode::KEY_VOLUMEUP, 1, true, &mut passed), Route::Wheel(WheelAction::Clockwise));
        assert_eq!(route(KeyCode::KEY_VOLUMEUP, 0, true, &mut passed), Route::Drop);
        assert_eq!(route(KeyCode::KEY_PLAYPAUSE, 1, true, &mut passed), Route::Pass);
        assert_eq!(route(KeyCode::KEY_PLAYPAUSE, 0, true, &mut passed), Route::Pass);
        assert_eq!(route(KeyCode::KEY_MUTE, 2, true, &mut passed), Route::Drop);
    }

    #[test]
    fn a_key_pressed_offline_is_released_online() {
        let mut passed = HashSet::new();
        assert_eq!(route(KeyCode::KEY_VOLUMEUP, 1, false, &mut passed), Route::Pass);
        assert_eq!(route(KeyCode::KEY_VOLUMEUP, 0, true, &mut passed), Route::Pass);
        assert!(passed.is_empty());
    }
}
