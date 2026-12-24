//! Tray icon and its menu.

use ksni::menu::{CheckmarkItem, MenuItem, RadioGroup, RadioItem, StandardItem, SubMenu};
use tokio::sync::mpsc::UnboundedSender;

use crate::mixer::App;
use crate::settings::Settings;

/// OpenXLR's name for "do not manage this app".
const UNMANAGED: &str = "ignore";
const STEPS: [u32; 5] = [1, 2, 3, 5, 10];

pub enum TrayAction {
    Assign { identity: String, channel: String },
    Settings(Box<Settings>),
    OpenMixer,
    Quit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppEntry {
    pub label: String,
    pub identity: String,
    pub channel: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrayModel {
    pub status: String,
    pub wheel: String,
    pub online: bool,
    pub settings: Settings,
    pub mix: String,
    pub mixes: Vec<(String, String)>,
    pub channels: Vec<(String, String)>,
    pub apps: Vec<AppEntry>,
    pub screens: Vec<String>,
}

pub struct Tray {
    pub model: TrayModel,
    pub actions: UnboundedSender<TrayAction>,
}

pub fn running_apps(apps: &[App]) -> Vec<AppEntry> {
    let mut entries: Vec<AppEntry> = apps
        .iter()
        .filter(|app| (app.active || app.running) && !app.identity.is_empty())
        .map(|app| AppEntry {
            label: if app.label.is_empty() { app.identity.clone() } else { app.label.clone() },
            identity: app.identity.clone(),
            channel: app.channel_id.clone(),
        })
        .collect();
    entries.sort_by_key(|entry| entry.label.to_lowercase());
    entries
}

/// Menu labels treat an underscore as a shortcut marker.
fn label(text: &str) -> String {
    text.replace('_', "__")
}

fn note(text: &str) -> MenuItem<Tray> {
    StandardItem { label: label(text), enabled: false, ..Default::default() }.into()
}

impl Tray {
    fn change(&mut self, edit: impl FnOnce(&mut Settings)) {
        edit(&mut self.model.settings);
        let _ = self.actions.send(TrayAction::Settings(Box::new(self.model.settings.clone())));
    }

    fn checkmark(&self, text: &str, checked: bool, enabled: bool, field: fn(&mut Settings) -> &mut bool) -> MenuItem<Self> {
        CheckmarkItem {
            label: text.into(),
            checked,
            enabled,
            activate: Box::new(move |tray: &mut Self| {
                tray.change(|settings| {
                    let value = field(settings);
                    *value = !*value;
                });
            }),
            ..Default::default()
        }
        .into()
    }

    fn choice(
        text: &str,
        names: Vec<String>,
        selected: Option<usize>,
        select: impl Fn(&mut Self, usize) + Send + 'static,
    ) -> MenuItem<Self> {
        SubMenu {
            label: label(text),
            submenu: vec![
                RadioGroup {
                    // Past the end selects nothing.
                    selected: selected.unwrap_or(usize::MAX),
                    select: Box::new(select),
                    options: names
                        .iter()
                        .map(|name| RadioItem { label: label(name), ..Default::default() })
                        .collect(),
                }
                .into(),
            ],
            ..Default::default()
        }
        .into()
    }

    fn app(&self, app: &AppEntry) -> MenuItem<Self> {
        let mut channels = self.model.channels.clone();
        channels.push((UNMANAGED.into(), "Leave alone".into()));
        let selected = channels.iter().position(|(id, _)| *id == app.channel);
        let place = selected.map_or(app.channel.as_str(), |index| &channels[index].1);
        let (ids, names): (Vec<_>, Vec<_>) = channels.iter().cloned().unzip();
        let identity = app.identity.clone();
        Self::choice(&format!("{}  →  {place}", app.label), names, selected, move |tray, index| {
            if let Some(channel) = ids.get(index) {
                let _ = tray.actions.send(TrayAction::Assign { identity: identity.clone(), channel: channel.clone() });
            }
        })
    }
}

impl ksni::Tray for Tray {
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "noisetoggle".into()
    }

    fn title(&self) -> String {
        "NoiseToggle".into()
    }

    fn icon_name(&self) -> String {
        "noisetoggle".into()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "NoiseToggle".into(),
            description: format!("{}\n{}", self.model.status, self.model.wheel),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let settings = &self.model.settings;
        let mut menu = vec![note(&self.model.status), note(&self.model.wheel), MenuItem::Separator];

        menu.push(note("Running apps"));
        if self.model.online {
            menu.extend(self.model.apps.iter().map(|app| self.app(app)));
        }
        if !self.model.online || self.model.apps.is_empty() {
            menu.push(note("Start an app with sound to see it here"));
        }
        menu.push(MenuItem::Separator);

        let follow = settings.follow_focused_app;
        menu.push(self.checkmark("Wheel follows the focused app", follow, true, |s| &mut s.follow_focused_app));
        menu.push(self.checkmark(
            "Change only that app, not its channel", settings.focused_app_only, follow, |s| &mut s.focused_app_only,
        ));
        menu.push(self.checkmark(
            "Skip silent channels", settings.only_active_channels, true, |s| &mut s.only_active_channels,
        ));
        menu.push(self.checkmark("Show popup", settings.show_hud, true, |s| &mut s.show_hud));

        menu.push(Self::choice(
            "Volume step",
            STEPS.iter().map(|step| format!("{step}%")).collect(),
            STEPS.iter().position(|step| *step == settings.step_percent),
            |tray, index| tray.change(|settings| settings.step_percent = STEPS[index]),
        ));
        let (ids, names): (Vec<_>, Vec<_>) = self.model.mixes.iter().cloned().unzip();
        let selected = ids.iter().position(|id| *id == self.model.mix);
        menu.push(Self::choice("Mix", names, selected, move |tray, index| {
            tray.change(|settings| settings.mix = ids[index].clone());
        }));
        let mut screens = vec![String::new()];
        screens.extend(self.model.screens.iter().cloned());
        let names = screens.iter().map(|name| if name.is_empty() { "Screen in use".into() } else { name.clone() });
        let (names, selected) = (names.collect(), screens.iter().position(|name| *name == settings.hud_output));
        menu.push(Self::choice("Popup screen", names, selected, move |tray, index| {
            tray.change(|settings| settings.hud_output = screens[index].clone());
        }));

        menu.push(MenuItem::Separator);
        for (text, action) in [
            ("Open OpenXLR mixer", (|| TrayAction::OpenMixer) as fn() -> TrayAction),
            ("Quit", || TrayAction::Quit),
        ] {
            menu.push(
                StandardItem {
                    label: text.into(),
                    activate: Box::new(move |tray: &mut Self| {
                        let _ = tray.actions.send(action());
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }
        menu
    }
}
