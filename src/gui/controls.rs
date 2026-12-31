use crate::{
    Profile, UsbDevice,
    config::{Config, Monitor, Trigger},
};
use eframe::egui::*;

fn fonts(ctx: &Context) {
    // Read the system's own fonts, falling back to egui's built-in font set.
    let mut defs = FontDefinitions::default();
    #[cfg(target_os = "macos")]
    let faces = [
        ("/System/Library/Fonts/HelveticaNeue.ttc".into(), 0),
        ("/System/Library/Fonts/HelveticaNeue.ttc".into(), 1),
    ];
    #[cfg(windows)]
    let faces = {
        let root = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default())
            .join("Fonts");
        [(root.join("segoeui.ttf"), 0), (root.join("seguisb.ttf"), 0)]
    };
    let mut bold = defs.families[&FontFamily::Proportional].clone();
    for ((path, index), key) in faces.into_iter().zip(["body", "bold"]) {
        let path: std::path::PathBuf = path;
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let mut face = FontData::from_owned(bytes);
        face.index = index;
        defs.font_data.insert(key.to_owned(), face.into());
        if key == "body" {
            defs.families
                .get_mut(&FontFamily::Proportional)
                .unwrap()
                .insert(0, key.into());
        } else {
            bold.insert(0, key.into());
        }
    }
    defs.families
        .insert(FontFamily::Name("heading".into()), bold);
    ctx.set_fonts(defs);
}

pub fn emphasis(text: impl Into<String>) -> RichText {
    RichText::new(text).family(FontFamily::Name("heading".into()))
}

pub fn theme(ctx: &Context) {
    fonts(ctx);
    ctx.set_theme(ThemePreference::System);
    ctx.all_styles_mut(|s| {
        for style in [TextStyle::Button, TextStyle::Body] {
            s.text_styles.insert(style, FontId::proportional(14.5));
        }
        s.spacing.item_spacing = vec2(10., 9.);
        s.spacing.button_padding = vec2(12., 7.);
        s.spacing.interact_size.y = 32.;
        s.spacing.icon_width = 18.;
        s.spacing.icon_spacing = 7.;
        let v = &mut s.visuals;
        let rgb = Color32::from_rgb;
        let dark = v.dark_mode;
        let choose = |light, night| if dark { night } else { light };
        let ink = choose(rgb(32, 35, 57), rgb(239, 241, 252));
        let muted = choose(rgb(91, 100, 124), rgb(175, 182, 206));
        let accent = choose(rgb(77, 61, 210), rgb(174, 166, 255));
        let field = choose(rgb(244, 245, 250), rgb(44, 47, 64));
        let hover = choose(rgb(235, 233, 255), rgb(56, 55, 87));
        let selected = choose(rgb(226, 223, 255), rgb(66, 62, 108));
        let line = choose(rgb(222, 225, 236), rgb(62, 66, 86));

        v.override_text_color = Some(ink);
        v.weak_text_color = Some(muted);
        v.selection.bg_fill = selected;
        v.selection.stroke = Stroke::new(1.7_f32, accent);
        v.hyperlink_color = accent;
        v.error_fg_color = choose(rgb(171, 43, 48), rgb(255, 143, 148));
        v.panel_fill = choose(field, rgb(22, 24, 34));
        v.window_fill = choose(Color32::WHITE, rgb(32, 35, 48));
        v.window_stroke = Stroke::new(1.0_f32, line);
        v.extreme_bg_color = field;
        v.disabled_alpha = 0.45;
        let widgets = &mut v.widgets;
        widgets.noninteractive.bg_stroke = v.window_stroke;
        for (w, fill) in [
            (&mut widgets.inactive, field),
            (&mut widgets.hovered, hover),
            (&mut widgets.open, selected),
            (&mut widgets.active, selected),
        ] {
            w.corner_radius = CornerRadius::same(7);
            w.fg_stroke = Stroke::new(1.5_f32, ink);
            w.bg_stroke = v.window_stroke;
            w.weak_bg_fill = fill;
            w.bg_fill = fill;
        }
        widgets.hovered.bg_stroke = Stroke::new(1.0_f32, accent);
    });
}

pub fn success(v: &Visuals) -> Color32 {
    if v.dark_mode {
        Color32::from_rgb(89, 222, 177)
    } else {
        Color32::from_rgb(0, 125, 86)
    }
}

pub fn subtle(s: impl Into<String>) -> RichText {
    RichText::new(s).size(13.5).weak()
}

pub fn dot(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(8., 12.), Sense::hover());
    ui.painter().circle_filled(r.center(), 3.7, color);
}

pub fn primary(ui: &mut Ui, s: &str) -> Response {
    ui.add(
        Button::new(emphasis(s).color(Color32::WHITE))
            .fill(if ui.visuals().dark_mode {
                Color32::from_rgb(98, 79, 223)
            } else {
                ui.visuals().hyperlink_color
            })
            .stroke(Stroke::NONE)
            .min_size(vec2(142., 38.))
            .corner_radius(8),
    )
    .on_hover_cursor(CursorIcon::PointingHand)
}

pub fn secondary(s: &str) -> Button<'_> {
    Button::new(s).min_size(vec2(106., 38.)).corner_radius(8)
}

pub fn link(ui: &mut Ui, s: &str) -> Response {
    ui.add(
        Button::new(
            RichText::new(s)
                .size(14.)
                .color(ui.visuals().hyperlink_color),
        )
        .frame(false),
    )
    .on_hover_cursor(CursorIcon::PointingHand)
}

pub fn heading(ui: &mut Ui, title: &str, right: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(31.);
        ui.label(emphasis(title).size(17.).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), right);
    });
}

pub fn card(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(ui.visuals().window_fill)
        .inner_margin(Margin::symmetric(18, 15))
        .stroke(ui.visuals().window_stroke)
        .corner_radius(13)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            body(ui);
        });
}

fn usb_combo(ui: &mut Ui, devices: &[UsbDevice], label: &str, width: f32) -> Option<Trigger> {
    let mut choice = None;
    ComboBox::from_id_salt("usb")
        .selected_text(label)
        .width(width)
        .truncate()
        .height(300.)
        .show_ui(ui, |ui| {
            ui.set_max_width(width);
            if devices.is_empty() {
                ui.label("No USB devices found.");
            }
            for (i, d) in devices.iter().enumerate() {
                ui.push_id(i, |ui| {
                    let id = d.id();
                    let text = format!("{}    {id}", d.name);
                    if ui.selectable_label(false, text).clicked() {
                        choice = Some(Trigger {
                            name: Some(d.name.clone()),
                            id: id.clone(),
                            serial: None,
                        });
                    }
                    if let Some(serial) = &d.serial
                        && ui
                            .selectable_label(false, subtle(format!("      Only serial {serial}")))
                            .clicked()
                    {
                        choice = Some(Trigger {
                            name: Some(d.name.clone()),
                            id,
                            serial: Some(serial.clone()),
                        });
                    }
                });
            }
        });
    choice
}

pub fn trigger_row(ui: &mut Ui, t: &mut Trigger, devices: &[UsbDevice]) -> bool {
    let found = devices.iter().find(|d| t.matches(d));
    let name = found.map_or(t.name.as_deref().unwrap_or("USB device"), |d| &d.name);
    let mut label = format!("{name}    {}", t.id);
    if let Some(serial) = &t.serial {
        label.push_str(&format!("    {serial}"));
    }
    ui.horizontal(|ui| {
        if let Some(new) = usb_combo(ui, devices, &label, ui.available_width() - 174.) {
            *t = new;
        }
        let (color, state) = if found.is_some() {
            (success(ui.visuals()), "Connected")
        } else {
            (ui.visuals().weak_text_color(), "Waiting")
        };
        dot(ui, color);
        ui.label(RichText::new(state).size(13.5).color(color));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(
                Button::new(RichText::new("×").size(20.).weak())
                    .frame(false)
                    .min_size(vec2(28., 28.)),
            )
            .on_hover_text("Remove trigger")
            .clicked()
        })
        .inner
    })
    .inner
}

pub fn add_trigger(
    ui: &mut Ui,
    devices: &[UsbDevice],
    id: &mut String,
    current: &[Trigger],
) -> Option<Trigger> {
    let mut chosen = None;
    ui.push_id("new trigger", |ui| {
        ui.horizontal(|ui| {
            chosen = usb_combo(
                ui,
                devices,
                "Choose a USB device",
                ui.available_width() - 241.,
            );
            ui.label(subtle("or"));
            ui.add(
                TextEdit::singleline(id)
                    .hint_text("VID:PID")
                    .desired_width(100.)
                    .char_limit(9)
                    .margin(Margin::symmetric(8, 7)),
            );
            let t = Trigger::parse(id.trim()).ok();
            if ui.add_enabled(t.is_some(), Button::new("Add")).clicked() {
                chosen = t;
            }
        });
    });
    if let Some(t) = &chosen
        && current
            .iter()
            .any(|c| c.id.eq_ignore_ascii_case(&t.id) && c.serial == t.serial)
    {
        return None;
    }
    chosen
}

fn input_choice(ui: &mut Ui, p: Profile, input: &mut String, width: f32) {
    let current = p.inputs().iter().find(|(name, _)| *name == input);
    let custom = current.is_none();
    ComboBox::from_id_salt("port")
        .width(if custom { width * 0.52 } else { width })
        .truncate()
        .selected_text(current.map_or("Custom", |(name, _)| name))
        .show_ui(ui, |ui| {
            for &(name, code) in p.inputs() {
                ui.selectable_value(input, name.to_string(), format!("{name}    0x{code:02X}"));
            }
            if ui.selectable_label(custom, "Custom code…").clicked() && !custom {
                *input = format!("0x{:02X}", p.value(input).unwrap_or_default());
            }
        });
    if custom {
        ui.add(
            TextEdit::singleline(input)
                .desired_width((width * 0.48 - 28.).max(60.))
                .margin(Margin::symmetric(7, 7)),
        );
    }
}

pub fn monitor_row(ui: &mut Ui, m: &mut Monitor) {
    ui.columns(2, |columns| {
        columns[0].label(subtle("Input protocol"));
        let previous = m.profile;
        ComboBox::from_id_salt("profile")
            .selected_text(m.profile.to_string())
            .width(columns[0].available_width())
            .show_ui(&mut columns[0], |ui| {
                for p in [Profile::Standard, Profile::Lg] {
                    ui.selectable_value(&mut m.profile, p, p.to_string());
                }
            });
        if m.profile != previous {
            if m.profile.value(&m.on_connect).is_err() {
                m.on_connect = "HDMI 1".into();
            }
            if m.on_disconnect
                .as_ref()
                .is_some_and(|p| m.profile.value(p).is_err())
            {
                m.on_disconnect = None;
            }
        }
        columns[1].label(subtle("Port for this computer"));
        columns[1]
            .horizontal(|ui| input_choice(ui, m.profile, &mut m.on_connect, ui.available_width()));
    });
}

pub fn disconnect_row(ui: &mut Ui, m: &mut Monitor) {
    ui.horizontal(|ui| {
        let mut enabled = m.on_disconnect.is_some();
        if ui
            .checkbox(&mut enabled, "Switch to another port on disconnect")
            .changed()
        {
            m.on_disconnect = enabled.then(|| {
                if m.on_connect == "HDMI 1" {
                    "DisplayPort 1".into()
                } else {
                    "HDMI 1".into()
                }
            });
        }
        if let Some(port) = &mut m.on_disconnect {
            input_choice(ui, m.profile, port, ui.available_width().min(245.));
        }
    });
}

pub fn timing(ui: &mut Ui, c: &mut Config) {
    ui.columns(2, |cols| {
        cols[0].horizontal(|ui| {
            ui.add(
                DragValue::new(&mut c.poll_ms)
                    .range(100..=10_000)
                    .speed(10)
                    .suffix(" ms"),
            );
            ui.label("USB scan interval");
        });
        cols[1].horizontal(|ui| {
            ui.add(
                DragValue::new(&mut c.debounce_ms)
                    .range(0..=30_000)
                    .speed(10)
                    .suffix(" ms"),
            );
            ui.label("Stable connection");
        });
        cols[0].horizontal(|ui| {
            ui.add(DragValue::new(&mut c.retries).range(0..=30));
            ui.label("Retry attempts");
        });
        cols[1].horizontal(|ui| {
            ui.add(
                DragValue::new(&mut c.retry_ms)
                    .range(100..=30_000)
                    .speed(25)
                    .suffix(" ms"),
            );
            ui.label("Retry delay");
        });
    });
}

/// Sample the full icon once per display scale. A single bilinear sample from
/// the 256px source misses most of the thin strokes at the header's size.
pub struct HeaderIcon {
    source: image::RgbaImage,
    texture: Option<TextureHandle>,
}

impl HeaderIcon {
    pub fn new(icon: IconData) -> Self {
        // Filter premultiplied colors so transparent pixels cannot tint the edges.
        let mut source = image::RgbaImage::from_raw(icon.width, icon.height, icon.rgba)
            .expect("valid decoded icon");
        for pixel in source.pixels_mut() {
            let [r, g, b, a] = pixel.0;
            pixel.0 = Color32::from_rgba_unmultiplied(r, g, b, a).to_array();
        }
        Self {
            source,
            texture: None,
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let scale = ui.pixels_per_point();
        let pixels = (48. * scale).round() as u32;
        let size = [pixels as usize; 2];
        if self.texture.as_ref().is_some_and(|t| t.size() != size) {
            self.texture = None;
        }
        let texture = self.texture.get_or_insert_with(|| {
            let resized =
                image::imageops::resize(&self.source, pixels, pixels, image::imageops::Lanczos3);
            ui.ctx().load_texture(
                "app-icon",
                ColorImage::from_rgba_premultiplied(size, &resized),
                TextureOptions::LINEAR,
            )
        });
        ui.image((texture.id(), Vec2::splat(pixels as f32 / scale)));
    }
}
