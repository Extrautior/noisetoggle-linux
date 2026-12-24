//! Popup window: a layer-shell overlay that shows above fullscreen games,
//! takes no clicks and no keyboard focus, and exists only while visible.

mod icons;
pub mod paint;

use anyhow::{Context, anyhow};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, Region};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::channel::{self, Channel, Sender};
use smithay_client_toolkit::reexports::calloop::EventLoop;
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{wl_output, wl_shm, wl_surface};
use smithay_client_toolkit::reexports::client::{Connection, QueueHandle};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm, registry_handlers,
};
use tokio::sync::mpsc::UnboundedSender;

use paint::{Fonts, HEIGHT, HudModel, WIDTH};

const MARGIN: i32 = 24;

pub enum HudCommand {
    Show { model: HudModel, opacity: f32, output: String },
    Hide,
}

struct Hud {
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layers: LayerShell,
    shm: Shm,
    pool: SlotPool,
    fonts: Fonts,
    queue: QueueHandle<Self>,
    window: Option<Window>,
    announce: UnboundedSender<Vec<String>>,
    closed: bool,
}

struct Window {
    layer: LayerSurface,
    output: String,
    model: HudModel,
    opacity: f32,
    scale: u32,
    configured: bool,
}

/// Starts the popup thread. Screens are announced as they come and go.
pub fn spawn(announce: UnboundedSender<Vec<String>>) -> Sender<HudCommand> {
    let (sender, commands) = channel::channel();
    std::thread::spawn(move || {
        if let Err(error) = run(commands, announce) {
            eprintln!("popup: {error:#}. The wheel keeps working without it.");
        }
    });
    sender
}

fn run(commands: Channel<HudCommand>, announce: UnboundedSender<Vec<String>>) -> anyhow::Result<()> {
    let connection = Connection::connect_to_env().context("no Wayland desktop")?;
    let (globals, events) = registry_queue_init::<Hud>(&connection)?;
    let queue = events.handle();
    let shm = Shm::bind(&globals, &queue)?;
    let mut hud = Hud {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &queue),
        compositor: CompositorState::bind(&globals, &queue)?,
        layers: LayerShell::bind(&globals, &queue).context("this desktop has no overlay support")?,
        pool: SlotPool::new((WIDTH * HEIGHT * 4 * 4) as usize, &shm)?,
        shm,
        fonts: Fonts::load(),
        queue: queue.clone(),
        window: None,
        announce,
        closed: false,
    };

    let mut event_loop = EventLoop::<Hud>::try_new()?;
    WaylandSource::new(connection, events)
        .insert(event_loop.handle())
        .map_err(|error| anyhow!("{error}"))?;
    event_loop
        .handle()
        .insert_source(commands, |event, _, hud| match event {
            channel::Event::Msg(HudCommand::Show { model, opacity, output }) => hud.show(model, opacity, output),
            channel::Event::Msg(HudCommand::Hide) => hud.window = None,
            channel::Event::Closed => hud.closed = true,
        })
        .map_err(|error| anyhow!("{error}"))?;
    while !hud.closed {
        event_loop.dispatch(None, &mut hud)?;
    }
    Ok(())
}

impl Hud {
    fn show(&mut self, model: HudModel, opacity: f32, output: String) {
        if let Some(window) = self.window.as_mut().filter(|window| window.output == output) {
            if window.model != model || window.opacity != opacity {
                window.model = model;
                window.opacity = opacity;
                self.draw();
            }
            return;
        }
        let target = self
            .outputs
            .outputs()
            .find(|candidate| self.output_name(candidate).as_ref() == Some(&output));
        let surface = self.compositor.create_surface(&self.queue);
        // An empty input region lets clicks through to the game.
        if let Ok(region) = Region::new(&self.compositor) {
            surface.set_input_region(Some(region.wl_region()));
        }
        let layer = self.layers.create_layer_surface(
            &self.queue, surface, Layer::Overlay, Some("noisetoggle-hud"), target.as_ref(),
        );
        layer.set_anchor(Anchor::BOTTOM | Anchor::RIGHT);
        layer.set_margin(0, MARGIN, MARGIN, 0);
        layer.set_size(WIDTH, HEIGHT);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        self.window = Some(Window { layer, output, model, opacity, scale: 1, configured: false });
    }

    fn draw(&mut self) {
        let Some(window) = self.window.as_ref().filter(|window| window.configured) else { return };
        let pixmap = paint::render(&mut self.fonts, &window.model, window.scale);
        let (width, height) = (pixmap.width() as i32, pixmap.height() as i32);
        let (buffer, pixels) =
            match self.pool.create_buffer(width, height, width * 4, wl_shm::Format::Argb8888) {
                Ok(created) => created,
                Err(error) => return eprintln!("popup: {error}"),
            };
        let opacity = (window.opacity * 255.0) as u32;
        // RGBA to the little-endian ARGB that Wayland expects, both premultiplied.
        for (to, from) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(pixmap.data().as_chunks::<4>().0) {
            for (index, source) in [2, 1, 0, 3].into_iter().enumerate() {
                to[index] = (u32::from(from[source]) * opacity / 255) as u8;
            }
        }
        let surface = window.layer.wl_surface();
        surface.set_buffer_scale(window.scale as i32);
        surface.damage_buffer(0, 0, width, height);
        if let Err(error) = buffer.attach_to(surface) {
            eprintln!("popup: {error}");
        }
        window.layer.commit();
    }

    fn output_name(&self, output: &wl_output::WlOutput) -> Option<String> {
        self.outputs.info(output)?.name
    }

    fn announce_outputs(&self, except: Option<&wl_output::WlOutput>) {
        let outputs = self.outputs.outputs().filter(|output| Some(output) != except);
        let mut names: Vec<String> = outputs.filter_map(|output| self.output_name(&output)).collect();
        names.sort();
        let _ = self.announce.send(names);
    }
}

impl LayerShellHandler for Hud {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.window = None;
    }

    fn configure(
        &mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, _: LayerSurfaceConfigure, _: u32,
    ) {
        if let Some(window) = self.window.as_mut().filter(|window| window.layer == *layer) {
            window.configured = true;
            self.draw();
        }
    }
}

impl CompositorHandler for Hud {
    fn scale_factor_changed(
        &mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, factor: i32,
    ) {
        if let Some(window) = self.window.as_mut().filter(|window| window.layer.wl_surface() == surface) {
            window.scale = factor.clamp(1, 4) as u32;
            self.draw();
        }
    }
    fn transform_changed(
        &mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform,
    ) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(
        &mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput,
    ) {}
    fn surface_leave(
        &mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput,
    ) {}
}

impl OutputHandler for Hud {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.announce_outputs(None);
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.announce_outputs(None);
    }
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.announce_outputs(Some(&output));
    }
}

impl ShmHandler for Hud {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Hud {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_compositor!(Hud);
delegate_output!(Hud);
delegate_shm!(Hud);
delegate_layer!(Hud);
delegate_registry!(Hud);
