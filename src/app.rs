//! The window: connection toolbar, live chart, channel list and message log.

use std::{
    collections::VecDeque,
    path::PathBuf,
    time::{Duration, Instant},
};

use eframe::egui::{self, Color32, RichText, Theme};
use egui_plot::{HoverPosition, Line, Plot};
use serialport::SerialPortType;

use crate::{
    channels::{Channel, Channels},
    parser::Parser,
    session::{Config, Event, Session},
};

const BAUD_RATES: [u32; 12] = [
    1200, 2400, 4800, 9600, 19200, 38400, 57600, 74880, 115_200, 230_400, 460_800, 921_600,
];
const MAX_LOG_LINES: usize = 5_000;
const FRAME_INTERVAL: Duration = Duration::from_millis(33);

/// Colorblind-checked series colors, assigned to channels in order and never reused.
const SERIES_LIGHT: [u32; 8] = [
    0x257de0, 0xf47230, 0x00b894, 0xf2a600, 0xee7fac, 0x008a17, 0x6a4ce2, 0xec4647,
];
const SERIES_DARK: [u32; 8] = [
    0x338ced, 0xe76624, 0x00a888, 0xd28e05, 0xe24d8b, 0x0aac23, 0x9887ef, 0xeb6263,
];

#[derive(Clone, Copy, PartialEq)]
enum Window {
    Seconds(u32),
    All,
}

impl Window {
    const CHOICES: [Self; 5] = [
        Self::Seconds(10),
        Self::Seconds(30),
        Self::Seconds(60),
        Self::Seconds(300),
        Self::All,
    ];

    fn label(self) -> String {
        match self {
            Self::Seconds(s) if s >= 60 => format!("Last {} min", s / 60),
            Self::Seconds(s) => format!("Last {s} s"),
            Self::All => "Everything".to_owned(),
        }
    }
}

struct PortChoice {
    name: String,
    description: String,
}

struct LogLine {
    seconds: f64,
    content: String,
}

pub struct MonitorApp {
    database: PathBuf,
    demo: bool,

    ports: Vec<PortChoice>,
    port: String,
    baud_rate: u32,
    custom_baud: bool,

    session: Option<Session>,
    /// When the running session started receiving; `None` while opening or idle.
    live_since: Option<Instant>,
    /// The session on screen, which stays there after it ends.
    session_id: Option<i64>,
    message_count: u64,
    error: Option<String>,

    parser: Parser,
    channels: Channels,
    log: VecDeque<LogLine>,

    window: Window,
    stacked: bool,
    paused: bool,
}

impl MonitorApp {
    pub fn new(ctx: &egui::Context, database: PathBuf, demo: bool) -> Self {
        for (theme, surface) in [(Theme::Light, 0xffffff), (Theme::Dark, 0x191919)] {
            ctx.style_mut_of(theme, |style| style.visuals.extreme_bg_color = rgb(surface));
        }
        let mut app = Self {
            database,
            demo,
            ports: Vec::new(),
            port: String::new(),
            baud_rate: 115_200,
            custom_baud: false,
            session: None,
            live_since: None,
            session_id: None,
            message_count: 0,
            error: None,
            parser: Parser::default(),
            channels: Channels::default(),
            log: VecDeque::new(),
            window: Window::Seconds(30),
            stacked: false,
            paused: false,
        };
        app.refresh_ports();
        if demo {
            app.connect();
        }
        app
    }

    fn refresh_ports(&mut self) {
        if self.demo {
            self.port = "DEMO".to_owned();
            self.ports = vec![PortChoice {
                name: self.port.clone(),
                description: "simulated sensors".to_owned(),
            }];
            return;
        }
        match serialport::available_ports() {
            Ok(ports) => {
                self.ports = ports
                    .into_iter()
                    .map(|port| PortChoice {
                        description: describe(&port.port_type),
                        name: port.port_name,
                    })
                    .collect();
                // "COM10" belongs after "COM9".
                self.ports.sort_by_key(|p| (p.name.len(), p.name.clone()));
            }
            Err(e) => {
                self.ports.clear();
                self.error = Some(format!("Could not list COM ports: {e}"));
            }
        }
        if !self.ports.iter().any(|p| p.name == self.port) {
            // Prefer a USB device, which is most likely the microcontroller.
            self.port = self
                .ports
                .iter()
                .find(|p| p.description.starts_with("USB"))
                .or(self.ports.first())
                .map(|p| p.name.clone())
                .unwrap_or_default();
        }
    }

    fn connect(&mut self) {
        self.error = None;
        self.session_id = None;
        self.message_count = 0;
        self.parser = Parser::default();
        self.channels = Channels::default();
        self.log.clear();
        self.paused = false;
        self.session = Some(Session::spawn(Config {
            port: self.port.clone(),
            baud_rate: self.baud_rate,
            database: self.database.clone(),
            demo: self.demo,
        }));
    }

    fn receive(&mut self) {
        let Some(session) = &self.session else { return };
        let mut ended = false;
        for event in session.events.try_iter() {
            match event {
                Event::Started { session_id, at } => {
                    self.session_id = Some(session_id);
                    self.live_since = Some(at);
                }
                Event::Message { seconds, content } => {
                    let readings = self.parser.parse(&content);
                    self.message_count += 1;
                    // We may have joined halfway through the first line ("3.5" of
                    // "23.5"), so it is logged but not plotted.
                    if self.message_count > 1 {
                        self.channels.add(seconds, readings, SERIES_LIGHT.len());
                    }
                    if self.log.len() == MAX_LOG_LINES {
                        self.log.pop_front();
                    }
                    self.log.push_back(LogLine { seconds, content });
                }
                Event::Ended { error } => {
                    self.error = error;
                    ended = true;
                }
            }
        }
        if ended {
            self.session = None;
            self.live_since = None;
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(self.session.is_none(), |ui| {
                ui.label("COM port");
                let selected = if self.port.is_empty() {
                    "No ports found".to_owned()
                } else {
                    self.port.clone()
                };
                egui::ComboBox::from_id_salt("port")
                    .selected_text(selected)
                    .width(110.0)
                    .show_ui(ui, |ui| {
                        for port in &self.ports {
                            let text = if port.description.is_empty() {
                                port.name.clone()
                            } else {
                                format!("{} ({})", port.name, port.description)
                            };
                            ui.selectable_value(&mut self.port, port.name.clone(), text);
                        }
                    });
                if ui.button("Refresh").clicked() {
                    self.refresh_ports();
                }

                ui.add_space(8.0);
                ui.label("Baud rate");
                let selected = if self.custom_baud {
                    "Custom".to_owned()
                } else {
                    self.baud_rate.to_string()
                };
                egui::ComboBox::from_id_salt("baud")
                    .selected_text(selected)
                    .width(80.0)
                    .show_ui(ui, |ui| {
                        for rate in BAUD_RATES {
                            let current = !self.custom_baud && self.baud_rate == rate;
                            if ui.selectable_label(current, rate.to_string()).clicked() {
                                self.baud_rate = rate;
                                self.custom_baud = false;
                            }
                        }
                        ui.selectable_value(&mut self.custom_baud, true, "Custom");
                    });
                if self.custom_baud {
                    ui.add(egui::DragValue::new(&mut self.baud_rate).range(50..=12_000_000))
                        .on_hover_text("Click to type a baud rate");
                }
            });

            ui.add_space(8.0);
            match &self.session {
                None => {
                    let button = egui::Button::new("Connect");
                    if ui.add_enabled(!self.port.is_empty(), button).clicked() {
                        self.connect();
                    }
                }
                Some(session) => {
                    let label = if self.live_since.is_some() {
                        "Disconnect"
                    } else {
                        "Cancel"
                    };
                    let button = egui::Button::new(label);
                    if ui.add_enabled(!session.is_stopping(), button).clicked() {
                        session.request_stop();
                    }
                }
            }
        });
    }

    fn status_bar(&self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let state = match (&self.session, self.live_since) {
                (Some(session), _) if session.is_stopping() => "Stopping",
                (Some(_), Some(_)) => "Recording",
                (Some(_), None) => "Opening port",
                (None, _) => "Disconnected",
            };
            ui.strong(state);
            if let Some(id) = self.session_id {
                ui.separator();
                ui.label(format!("Session {id}"));
                ui.separator();
                ui.label(format!("{} messages", self.message_count));
            }
            ui.separator();
            ui.weak(format!("Database: {}", self.database.display()));
        });
    }

    fn channel_list(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.strong("Channels");
        ui.add_space(4.0);
        if self.channels.0.is_empty() {
            ui.weak("Numeric readings will be listed here.");
            return;
        }
        let dark = ui.visuals().dark_mode;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (index, channel) in self.channels.0.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    let color = series_color(index, dark);
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                    if let Some(color) = color {
                        ui.painter().rect_filled(rect, 3.0, color);
                    }
                    let value = channel.latest().map(format_value).unwrap_or_default();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(value).monospace());
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                            ui.add_enabled(
                                color.is_some(),
                                egui::Checkbox::new(&mut channel.visible, channel.name.as_str()),
                            )
                            .on_disabled_hover_text(
                                "Only the first 8 channels are plotted. This one is still logged.",
                            );
                        });
                    });
                });
            }
        });
    }

    fn message_log(&self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.strong("Messages");
        let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
        egui::ScrollArea::both()
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show_rows(ui, row_height, self.log.len(), |ui, rows| {
                for line in self.log.range(rows) {
                    let text = format!("{:>10.3}  {}", line.seconds, line.content);
                    ui.add(
                        egui::Label::new(RichText::new(text).monospace())
                            .wrap_mode(egui::TextWrapMode::Extend),
                    );
                }
            });
    }

    fn charts(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("window")
                .selected_text(self.window.label())
                .show_ui(ui, |ui| {
                    for choice in Window::CHOICES {
                        ui.selectable_value(&mut self.window, choice, choice.label());
                    }
                });
            ui.selectable_value(&mut self.stacked, false, "Overlay");
            ui.selectable_value(&mut self.stacked, true, "Stacked")
                .on_hover_text("One chart per channel, for readings on different scales");
            ui.add_space(8.0);
            let label = if self.paused { "Resume" } else { "Pause" };
            if ui.button(label).clicked() {
                self.paused = !self.paused;
            }
            if self.paused {
                ui.weak("Drag to pan, Ctrl+scroll to zoom.");
                if self.live_since.is_some() {
                    ui.weak("Logging continues.");
                }
            }
        });
        ui.add_space(4.0);

        let dark = ui.visuals().dark_mode;
        let visible: Vec<(&Channel, Color32)> = self
            .channels
            .0
            .iter()
            .enumerate()
            .filter(|(_, channel)| channel.visible)
            .filter_map(|(index, channel)| Some((channel, series_color(index, dark)?)))
            .collect();

        if visible.is_empty() {
            let text = if !self.channels.0.is_empty() {
                "All channels are hidden."
            } else if self.live_since.is_some() {
                "Waiting for numeric readings, such as \"23.5,48\" or \"temp:23.5\"."
            } else {
                "Choose a COM port and baud rate, then connect."
            };
            ui.centered_and_justified(|ui| ui.weak(text));
            return;
        }

        let live_range = (!self.paused).then(|| self.live_range());
        if self.stacked {
            let spacing = ui.spacing().item_spacing.y;
            let count = visible.len() as f32;
            let height = ((ui.available_height() - spacing * (count - 1.0)) / count).max(110.0);
            egui::ScrollArea::vertical().show(ui, |ui| {
                for series in &visible {
                    chart(ui, &series.0.name, height, live_range, &[*series]);
                }
            });
        } else {
            let height = ui.available_height();
            chart(ui, "overlay", height, live_range, &visible);
        }
    }

    /// The time range to show while following live data.
    fn live_range(&self) -> (f64, f64) {
        let now = match self.live_since {
            Some(start) => start.elapsed().as_secs_f64(),
            None => self.log.back().map_or(0.0, |line| line.seconds),
        };
        match self.window {
            Window::Seconds(s) => {
                let length = f64::from(s);
                let end = now.max(length);
                (end - length, end)
            }
            Window::All => {
                let first = self.channels.0.iter().filter_map(Channel::first_x);
                let start = first.fold(now, f64::min);
                (start, now.max(start + 1.0))
            }
        }
    }
}

impl eframe::App for MonitorApp {
    // Runs even while the window is minimized, so events don't pile up.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive();
        if self.session.is_some() {
            ctx.request_repaint_after(FRAME_INTERVAL);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, format!("Error: {error}"));
            }
            ui.add_space(4.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::bottom("messages")
            .resizable(true)
            .default_size(170.0)
            .min_size(80.0)
            .show(ui, |ui| self.message_log(ui));
        egui::Panel::right("channels")
            .resizable(true)
            .default_size(210.0)
            .min_size(140.0)
            .show(ui, |ui| self.channel_list(ui));
        egui::CentralPanel::default().show(ui, |ui| self.charts(ui));
    }

    fn on_exit(&mut self) {
        // While the port is still opening there is nothing to save, and waiting could
        // hang the exit.
        if let Some(session) = self.session.take()
            && self.live_since.is_some()
        {
            session.stop_and_wait();
        }
    }
}

/// Draws one chart. With `live_range` it follows the data; without, the user navigates.
fn chart(
    ui: &mut egui::Ui,
    id: &str,
    height: f32,
    live_range: Option<(f64, f64)>,
    series: &[(&Channel, Color32)],
) {
    let interactive = live_range.is_none();
    let buckets = (ui.available_width() as usize).max(100);
    let mut plot = Plot::new(("chart", id))
        .height(height)
        .allow_drag(interactive)
        .allow_zoom(interactive)
        .allow_scroll(false)
        .allow_boxed_zoom(interactive)
        .allow_axis_zoom_drag(interactive)
        .allow_double_click_reset(false)
        .link_axis(egui::Id::unique("time axis"), [interactive, false])
        .link_cursor(egui::Id::unique("time cursor"), [true, false])
        .y_axis_min_width(48.0)
        .x_axis_formatter(|mark, _| format!("{} s", format_value(mark.value)))
        .label_formatter(|hover| match hover {
            HoverPosition::NearDataPoint {
                plot_name,
                position,
                ..
            } => Some(format!(
                "{plot_name}: {}\n{:.3} s",
                format_value(position.y),
                position.x
            )),
            HoverPosition::Elsewhere { .. } => None,
        });
    if let [(channel, _)] = series {
        plot = plot.y_axis_label(channel.name.as_str());
    }
    plot.show(ui, |plot_ui| {
        let (from, to) = live_range.unwrap_or_else(|| {
            let bounds = plot_ui.plot_bounds();
            (bounds.min()[0], bounds.max()[0])
        });
        let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
        for (channel, color) in series {
            let points = channel.view(from, to, buckets);
            for point in &points {
                low = low.min(point[1]);
                high = high.max(point[1]);
            }
            plot_ui.line(
                Line::new(channel.name.as_str(), points)
                    .color(*color)
                    .width(2.0),
            );
        }
        if live_range.is_some() {
            plot_ui.set_plot_bounds_x(from..=to);
            if low <= high {
                // A flat line still needs some height to be drawn in.
                let margin = ((high - low) * 0.08)
                    .max(high.abs().max(low.abs()) * 1e-3)
                    .max(1e-6);
                plot_ui.set_plot_bounds_y(low - margin..=high + margin);
            }
        }
    });
}

fn describe(port_type: &SerialPortType) -> String {
    match port_type {
        SerialPortType::UsbPort(usb) => match &usb.product {
            Some(product) => format!("USB: {product}"),
            None => "USB".to_owned(),
        },
        SerialPortType::BluetoothPort => "Bluetooth".to_owned(),
        SerialPortType::PciPort | SerialPortType::Unknown => String::new(),
    }
}

fn series_color(index: usize, dark: bool) -> Option<Color32> {
    let colors = if dark { SERIES_DARK } else { SERIES_LIGHT };
    colors.get(index).copied().map(rgb)
}

fn rgb(hex: u32) -> Color32 {
    let [_, r, g, b] = hex.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

/// Up to four decimals, without trailing zeros.
fn format_value(value: f64) -> String {
    if value != 0.0 && (value.abs() < 1e-3 || value.abs() >= 1e9) {
        return format!("{value:.3e}");
    }
    let text = format!("{value:.4}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}
