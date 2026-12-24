//! The window: every channel with its volume and its apps.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use eframe::egui::{
    self, Align, Button, CentralPanel, Color32, CornerRadius, Frame, Id, Layout, Margin, RichText, ScrollArea, Slider,
    Stroke, TextEdit, TextureHandle, Ui, Vec2,
};

use crate::hud::paint;
use crate::link::{Request, Snapshot, socket_path};
use crate::mixer::{App, Channel, Command, UNMANAGED};

const BACK: Color32 = Color32::from_rgb(0x17, 0x18, 0x1B);
const CARD: Color32 = Color32::from_rgb(0x20, 0x21, 0x25);
const CONTROL: Color32 = Color32::from_rgb(0x2E, 0x30, 0x35);
const HOVER: Color32 = Color32::from_rgb(0x3A, 0x3C, 0x43);
const TEXT: Color32 = Color32::from_rgb(0xEC, 0xED, 0xEF);
const MUTED: Color32 = Color32::from_rgb(0xA1, 0xA4, 0xAB);
const ACCENT: Color32 = Color32::from_rgb(0x5B, 0xA8, 0xF5);
const PLAYING: Color32 = Color32::from_rgb(0x6F, 0xCF, 0x8B);
const WARNING: Color32 = Color32::from_rgb(0xF0, 0xB4, 0x5A);
/// After a change here, reports from before it are not shown.
const HOLD: Duration = Duration::from_millis(300);

pub fn run() -> anyhow::Result<()> {
    let socket = connect()?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("noisetoggle")
            .with_title("NoiseToggle")
            .with_inner_size([600.0, 840.0])
            .with_min_inner_size([440.0, 360.0]),
        ..Default::default()
    };
    eframe::run_native("NoiseToggle", options, Box::new(|setup| Ok(Box::new(Window::new(&setup.egui_ctx, socket)?))))
        .map_err(|error| anyhow!("cannot open the window: {error}"))
}

fn connect() -> anyhow::Result<UnixStream> {
    let path = socket_path()?;
    let mut tries = 0;
    loop {
        match UnixStream::connect(&path) {
            Ok(socket) => return Ok(socket),
            Err(_) if tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => return Err(error).context("NoiseToggle is not running"),
        }
    }
}

struct Window {
    socket: UnixStream,
    incoming: Receiver<Snapshot>,
    shown: Snapshot,
    /// Arrived during `hold`.
    waiting: Option<Snapshot>,
    hold: Option<Instant>,
    icons: HashMap<String, TextureHandle>,
    renaming: Option<(String, String)>,
    adding: Option<String>,
    focus_field: bool,
}

impl Window {
    fn new(context: &egui::Context, socket: UnixStream) -> std::io::Result<Self> {
        style(context);
        let (sender, incoming) = channel();
        let (reader, context) = (BufReader::new(socket.try_clone()?), context.clone());
        std::thread::spawn(move || {
            for line in reader.lines().map_while(Result::ok) {
                match serde_json::from_str(&line) {
                    Ok(snapshot) => {
                        if sender.send(snapshot).is_err() {
                            break;
                        }
                        context.request_repaint();
                    }
                    Err(error) => eprintln!("window: {error}"),
                }
            }
            drop(sender);
            context.request_repaint();
        });
        Ok(Self {
            socket,
            incoming,
            shown: Snapshot::default(),
            waiting: None,
            hold: None,
            icons: HashMap::new(),
            renaming: None,
            adding: None,
            focus_field: false,
        })
    }

    fn receive(&mut self, context: &egui::Context) {
        loop {
            match self.incoming.try_recv() {
                Ok(snapshot) => self.waiting = Some(snapshot),
                Err(TryRecvError::Empty) => break,
                // Quit from the tray, or replaced by a newer window.
                Err(TryRecvError::Disconnected) => {
                    context.send_viewport_cmd(egui::ViewportCommand::Close);
                    break;
                }
            }
        }
        if let Some(left) = self.hold.and_then(|until| until.checked_duration_since(Instant::now())) {
            context.request_repaint_after(left);
        } else if let Some(snapshot) = self.waiting.take() {
            self.shown = snapshot;
        }
    }

    fn send(&mut self, request: &Request) {
        self.hold = Some(Instant::now() + HOLD);
        if let Ok(mut line) = serde_json::to_string(request) {
            line.push('\n');
            let _ = self.socket.write_all(line.as_bytes());
        }
    }

    fn command(&mut self, command: Command) {
        // Shown at once; the report that confirms it follows.
        match &command {
            Command::SetLevel { channel, value } => {
                self.shown.state.channels.iter_mut().filter(|c| c.id == *channel).for_each(|c| c.volume = *value);
            }
            Command::SetMuted { channel, muted } => {
                self.shown.state.channels.iter_mut().filter(|c| c.id == *channel).for_each(|c| c.muted = *muted);
            }
            Command::SetAppVolume { identity, value } => {
                self.shown.state.streams.iter_mut().filter(|a| a.identity == *identity).for_each(|a| a.volume = *value);
            }
            Command::Assign { identity, channel } => {
                let apps = self.shown.state.streams.iter_mut();
                apps.filter(|a| a.identity == *identity).for_each(|a| a.channel_id.clone_from(channel));
            }
            _ => {}
        }
        self.send(&Request::Mixer(command));
    }

    fn icon(&mut self, context: &egui::Context, name: &str) -> TextureHandle {
        self.icons
            .entry(name.to_owned())
            .or_insert_with(|| {
                let pixels = egui::ColorImage::from_rgba_premultiplied([48, 48], &paint::icon(name, 48));
                context.load_texture(name, pixels, egui::TextureOptions::LINEAR)
            })
            .clone()
    }

    fn channel_card(&mut self, ui: &mut Ui, channel: &Channel) {
        let mut commands = Vec::new();
        let icon = self.icon(ui.ctx(), &channel.name);
        let apps = self.apps_in(&channel.id);
        let targeted = drop_target(ui, &channel.id);
        let response = card(targeted)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let tint = if channel.muted { MUTED } else { TEXT };
                    ui.add(egui::Image::new(&icon).fit_to_exact_size(Vec2::splat(22.0)).tint(tint));
                    ui.add_space(2.0);
                    if let Some((id, name)) = self.renaming.as_mut().filter(|(id, _)| *id == channel.id) {
                        match name_field(ui, name, "Name", &mut self.focus_field) {
                            Some(true) => {
                                commands.push(Command::RenameChannel { channel: id.clone(), name: name.clone() });
                                self.renaming = None;
                            }
                            Some(false) => self.renaming = None,
                            None => {}
                        }
                    } else {
                        let name = egui::Label::new(RichText::new(&channel.name).size(16.0).strong()).truncate();
                        ui.allocate_ui_with_layout(Vec2::new(118.0, 26.0), Layout::left_to_right(Align::Center), |ui| {
                            ui.set_min_width(118.0);
                            ui.add(name);
                        });
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.menu_button("…", |ui| {
                            ui.set_min_width(170.0);
                            if ui.button("Rename channel").clicked() {
                                self.renaming = Some((channel.id.clone(), channel.name.clone()));
                                self.focus_field = true;
                                ui.close_menu();
                            }
                            let removable = channel.id != "system";
                            if ui
                                .add_enabled(removable, Button::new("Remove channel"))
                                .on_hover_text("Its apps move to System")
                                .on_disabled_hover_text("New apps go here, so this one has to stay")
                                .clicked()
                            {
                                commands.push(Command::RemoveChannel { channel: channel.id.clone() });
                                ui.close_menu();
                            }
                        });
                        let mute = Button::new(RichText::new(if channel.muted { "Muted" } else { "Mute" })
                            .color(if channel.muted { WARNING } else { MUTED }));
                        if ui.add(mute.min_size(Vec2::new(66.0, 26.0))).clicked() {
                            commands.push(Command::SetMuted { channel: channel.id.clone(), muted: !channel.muted });
                        }
                        let percent = format!("{:.0}%", channel.volume * 100.0);
                        ui.add_sized([46.0, 24.0], egui::Label::new(RichText::new(percent).size(15.0).strong()));
                        let mut volume = channel.volume;
                        ui.spacing_mut().slider_width = (ui.available_width() - 10.0).max(60.0);
                        let slider = Slider::new(&mut volume, 0.0..=1.0).show_value(false).trailing_fill(true);
                        if ui.add(slider).changed() {
                            commands.push(Command::SetLevel { channel: channel.id.clone(), value: volume });
                        }
                    });
                });
                ui.add_space(4.0);
                self.app_row(ui, &apps, "Drag an app here", &mut commands);
            })
            .response;
        self.accept_drop(ui, &response, &channel.id, &mut commands);
        for command in commands {
            self.command(command);
        }
    }

    /// Running ones first.
    fn apps_in(&self, channel: &str) -> Vec<App> {
        let mut apps: Vec<App> =
            self.shown.state.streams.iter().filter(|app| app.channel_id == channel).cloned().collect();
        apps.sort_by_key(|app| (!app.running(), app.label.to_lowercase()));
        apps
    }

    fn accept_drop(&self, ui: &Ui, card: &egui::Response, channel: &str, commands: &mut Vec<Command>) {
        ui.data_mut(|data| data.insert_temp(Id::new(("card", channel)), card.rect));
        if let Some(identity) = card.dnd_release_payload::<String>() {
            commands.push(Command::Assign { identity: (*identity).clone(), channel: channel.to_owned() });
        }
    }

    fn app_row(&self, ui: &mut Ui, apps: &[App], empty: &str, commands: &mut Vec<Command>) {
        ui.horizontal_wrapped(|ui| {
            if apps.is_empty() {
                ui.label(RichText::new(empty).color(MUTED).small());
            }
            for app in apps {
                self.app_chip(ui, app, commands);
            }
        });
    }

    fn app_chip(&self, ui: &mut Ui, app: &App, commands: &mut Vec<Command>) {
        let (dot, color) = match (app.active, app.running()) {
            (true, _) => ("⏺  ", TEXT),
            (_, true) => ("⏸  ", TEXT),
            _ => ("", MUTED),
        };
        let mut text = egui::text::LayoutJob::default();
        let font = egui::TextStyle::Button.resolve(ui.style());
        let small = egui::FontId::proportional(9.0);
        text.append(dot, 0.0, egui::TextFormat { font_id: small, color: PLAYING, valign: Align::Center, ..Default::default() });
        text.append(&app.label, 0.0, egui::TextFormat { font_id: font, color, valign: Align::Center, ..Default::default() });
        // One button for both: a drag area around it would take its clicks.
        let chip = ui.add(Button::new(text.clone()).sense(egui::Sense::click_and_drag()));
        chip.dnd_set_drag_payload(app.identity.clone());
        if chip.dragged()
            && let Some(pointer) = ui.ctx().pointer_interact_pos()
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            egui::Area::new(Id::new("dragged app"))
                .order(egui::Order::Tooltip)
                .interactable(false)
                .fixed_pos(pointer + Vec2::splat(10.0))
                .show(ui.ctx(), |ui| ui.add(Button::new(text).fill(HOVER)));
        }
        let menu = Id::new(("app menu", &app.identity));
        if chip.clicked() {
            ui.memory_mut(|memory| memory.toggle_popup(menu));
        }
        let close = egui::PopupCloseBehavior::CloseOnClickOutside;
        egui::popup_below_widget(ui, menu, &chip, close, |ui| {
            ui.set_min_width(190.0);
            ui.label(RichText::new(format!("Move {} to", app.label)).color(MUTED).small());
            for channel in &self.shown.state.channels {
                if ui.selectable_label(channel.id == app.channel_id, &channel.name).clicked() {
                    commands.push(Command::Assign { identity: app.identity.clone(), channel: channel.id.clone() });
                    ui.memory_mut(|memory| memory.close_popup());
                }
            }
            if ui
                .selectable_label(app.channel_id == UNMANAGED, "No channel")
                .on_hover_text("The wheel does not change this app")
                .clicked()
            {
                commands.push(Command::Assign { identity: app.identity.clone(), channel: UNMANAGED.into() });
                ui.memory_mut(|memory| memory.close_popup());
            }
            ui.separator();
            if app.channel_id != UNMANAGED {
                ui.label(RichText::new("Volume of only this app").color(MUTED).small());
                let mut percent = app.volume * 100.0;
                let most = percent.max(100.0);
                if ui.add(Slider::new(&mut percent, 0.0..=most).suffix("%").fixed_decimals(0)).changed() {
                    commands.push(Command::SetAppVolume { identity: app.identity.clone(), value: percent / 100.0 });
                }
            }
            if !app.running() && ui.button("Forget this app").clicked() {
                commands.push(Command::Forget { identity: app.identity.clone() });
                ui.memory_mut(|memory| memory.close_popup());
            }
        });
    }

    fn unmanaged_card(&mut self, ui: &mut Ui) {
        let apps = self.apps_in(UNMANAGED);
        let mut commands = Vec::new();
        let response = card(drop_target(ui, UNMANAGED))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("No channel").size(16.0).strong());
                ui.label(RichText::new("The wheel never changes apps in here").color(MUTED).small());
                self.app_row(ui, &apps, "Drag an app here to keep the wheel off it", &mut commands);
            })
            .response;
        self.accept_drop(ui, &response, UNMANAGED, &mut commands);
        for command in commands {
            self.command(command);
        }
    }

    fn add_channel(&mut self, ui: &mut Ui) {
        let Some(name) = self.adding.as_mut() else {
            if ui.button("+  Add channel").clicked() {
                self.adding = Some(String::new());
                self.focus_field = true;
            }
            return;
        };
        let answer = ui.horizontal(|ui| {
            let typed = name_field(ui, name, "Channel name, then Enter", &mut self.focus_field);
            if ui.button("Add").clicked() { Some(true) } else { typed }
        });
        match answer.inner {
            Some(true) => {
                let name = std::mem::take(name);
                self.adding = None;
                self.command(Command::AddChannel { name });
            }
            // A click on "Add" leaves the field first; the click counts.
            Some(false) if ui.input(|input| input.key_pressed(egui::Key::Escape)) => self.adding = None,
            _ => {}
        }
    }

    fn wheel_settings(&mut self, ui: &mut Ui) {
        let mut settings = self.shown.settings.clone();
        egui::CollapsingHeader::new("Wheel settings").show(ui, |ui| {
            ui.checkbox(&mut settings.follow_focused_app, "Follow the app I am using");
            ui.add_enabled_ui(settings.follow_focused_app, |ui| {
                ui.checkbox(&mut settings.focused_app_only, "Change only that app, not its whole channel");
            });
            ui.checkbox(&mut settings.only_active_channels, "When I pick a channel by hand, skip silent ones");
            ui.checkbox(&mut settings.show_hud, "Show the popup");
            ui.horizontal(|ui| {
                ui.label("Each click changes the volume by");
                for step in [1, 2, 3, 5, 10] {
                    ui.selectable_value(&mut settings.step_percent, step, format!("{step}%"));
                }
            });
        });
        if settings != self.shown.settings {
            self.shown.settings = settings.clone();
            self.send(&Request::Settings(Box::new(settings)));
        }
    }
}

impl eframe::App for Window {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.show(context);
    }
}

impl Window {
    fn show(&mut self, context: &egui::Context) {
        self.receive(context);
        let panel = Frame::new().fill(BACK).inner_margin(Margin::same(16));
        CentralPanel::default().frame(panel).show(context, |ui| {
            ui.label(RichText::new("Channels").size(22.0).strong());
            ui.label(RichText::new("Drag an app to another channel, or click it to choose one.").color(MUTED));
            if !self.shown.online && !self.shown.status.is_empty() {
                ui.label(RichText::new(&self.shown.status).color(WARNING));
            }
            ui.add_space(6.0);
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                // Room for the scroll bar.
                ui.set_max_width(ui.available_width() - 8.0);
                for channel in self.shown.state.channels.clone() {
                    ui.push_id(&channel.id, |ui| self.channel_card(ui, &channel));
                }
                self.unmanaged_card(ui);
                self.add_channel(ui);
                ui.add_space(8.0);
                self.wheel_settings(ui);
                ui.add_space(4.0);
                ui.label(RichText::new(&self.shown.wheel).color(MUTED).small());
            });
        });
    }
}

/// `Some(true)` on Enter, `Some(false)` when left without it.
fn name_field(ui: &mut Ui, name: &mut String, hint: &str, focus: &mut bool) -> Option<bool> {
    let field = ui.add(TextEdit::singleline(name).hint_text(hint).char_limit(24).desired_width(180.0));
    if std::mem::take(focus) {
        field.request_focus();
    }
    field.lost_focus().then(|| ui.input(|input| input.key_pressed(egui::Key::Enter)) && !name.trim().is_empty())
}

/// Whether an app is being dragged over this card, by its place in the last frame.
fn drop_target(ui: &Ui, channel: &str) -> bool {
    egui::DragAndDrop::has_payload_of_type::<String>(ui.ctx())
        && ui
            .data(|data| data.get_temp::<egui::Rect>(Id::new(("card", channel))))
            .is_some_and(|rect| ui.rect_contains_pointer(rect))
}

fn card(targeted: bool) -> Frame {
    Frame::new()
        .fill(if targeted { CONTROL } else { CARD })
        .stroke(Stroke::new(1.0_f32, if targeted { ACCENT } else { CONTROL }))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 10))
}

fn style(context: &egui::Context) {
    context.set_theme(egui::Theme::Dark);
    // The desktop's own font first, for a familiar look and every script.
    let mut fonts = egui::FontDefinitions::default();
    let file = std::process::Command::new("fc-match").args(["-f", "%{file}", "sans-serif"]).output();
    if let Ok(output) = file
        && let Ok(path) = String::from_utf8(output.stdout)
        && (path.ends_with(".ttf") || path.ends_with(".otf"))
        && let Ok(bytes) = std::fs::read(path)
    {
        fonts.font_data.insert("desktop".into(), egui::FontData::from_owned(bytes).into());
        fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "desktop".into());
        context.set_fonts(fonts);
    }
    context.all_styles_mut(|style| {
        for font in style.text_styles.values_mut() {
            font.size = (font.size * 1.12).round();
        }
        style.spacing.item_spacing = Vec2::new(8.0, 7.0);
        style.spacing.button_padding = Vec2::new(10.0, 5.0);
        style.spacing.interact_size.y = 26.0;
        style.interaction.selectable_labels = false;
        let visuals = &mut style.visuals;
        visuals.panel_fill = BACK;
        visuals.window_fill = CARD;
        visuals.extreme_bg_color = BACK;
        visuals.selection.bg_fill = ACCENT.gamma_multiply(0.55);
        visuals.selection.stroke.color = TEXT;
        let widgets = &mut visuals.widgets;
        for (widget, fill) in [
            (&mut widgets.inactive, CONTROL), (&mut widgets.hovered, HOVER),
            (&mut widgets.active, HOVER), (&mut widgets.open, HOVER),
        ] {
            widget.bg_fill = fill;
            widget.weak_bg_fill = fill;
            widget.fg_stroke.color = TEXT;
            widget.corner_radius = CornerRadius::same(7);
        }
        widgets.noninteractive.fg_stroke.color = TEXT;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mixer::MixerState;
    use egui::{Event, Modifiers, PointerButton, Pos2, Rect, Shape};

    struct Screen {
        context: egui::Context,
        window: Window,
        sent: BufReader<UnixStream>,
        time: f64,
        shapes: Vec<Shape>,
    }

    impl Screen {
        fn new() -> Self {
            let context = egui::Context::default();
            let (ours, theirs) = UnixStream::pair().unwrap();
            theirs.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut window = Window::new(&context, ours).unwrap();
            let channel = |id: &str, name: &str| Channel { id: id.into(), name: name.into(), ..Default::default() };
            window.shown.online = true;
            window.shown.state = MixerState {
                channels: vec![channel("voicechat", "Voice Chat"), channel("music", "Music")],
                streams: vec![App {
                    identity: "vesktop".into(), label: "Vesktop".into(), channel_id: "voicechat".into(),
                    serials: vec![1], active: true, ..Default::default()
                }],
            };
            let mut screen = Self { context, window, sent: BufReader::new(theirs), time: 0.0, shapes: Vec::new() };
            screen.frame(vec![]);
            screen.frame(vec![]);
            screen
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 840.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let window = &mut self.window;
            let output = self.context.run(input, |context| window.show(context));
            self.shapes = output.shapes.into_iter().map(|clipped| clipped.shape).collect();
        }

        fn find(&self, text: &str) -> Pos2 {
            fn search(shape: &Shape, text: &str) -> Option<Pos2> {
                match shape {
                    Shape::Text(found) if found.galley.text().contains(text) => {
                        Some(found.visual_bounding_rect().center())
                    }
                    Shape::Vec(shapes) => shapes.iter().rev().find_map(|shape| search(shape, text)),
                    _ => None,
                }
            }
            self.shapes.iter().rev().find_map(|shape| search(shape, text)).unwrap_or_else(|| panic!("no {text:?}"))
        }

        fn button(&mut self, pos: Pos2, pressed: bool) {
            let event = Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            self.frame(vec![event]);
        }

        fn click(&mut self, text: &str) {
            let pos = self.find(text);
            self.frame(vec![Event::PointerMoved(pos)]);
            self.button(pos, true);
            self.button(pos, false);
            self.frame(vec![]);
            self.frame(vec![]);
        }

        fn answer(&mut self) -> Command {
            let mut line = String::new();
            self.sent.read_line(&mut line).unwrap();
            match serde_json::from_str(&line).unwrap() {
                Request::Mixer(command) => command,
                other => panic!("{other:?}"),
            }
        }
    }

    fn off_the_wheel() -> Command {
        Command::Assign { identity: "vesktop".into(), channel: UNMANAGED.into() }
    }

    #[test]
    fn clicking_an_app_offers_no_channel() {
        let mut screen = Screen::new();
        screen.click("Vesktop");
        screen.find("Move Vesktop to");
        // The menu is drawn over the box of the same name.
        screen.click("No channel");
        assert_eq!(screen.answer(), off_the_wheel());
        // And back again, from its new place.
        screen.click("Vesktop");
        screen.click("Music");
        assert_eq!(screen.answer(), Command::Assign { identity: "vesktop".into(), channel: "music".into() });
    }

    #[test]
    fn an_app_can_be_dragged_to_no_channel() {
        let mut screen = Screen::new();
        let (from, to) = (screen.find("Vesktop"), screen.find("Drag an app here to keep"));
        screen.frame(vec![Event::PointerMoved(from)]);
        screen.button(from, true);
        for step in 1..=5 {
            screen.frame(vec![Event::PointerMoved(from + (to - from) * (step as f32 / 5.0))]);
        }
        screen.button(to, false);
        assert_eq!(screen.answer(), off_the_wheel());
    }
}
