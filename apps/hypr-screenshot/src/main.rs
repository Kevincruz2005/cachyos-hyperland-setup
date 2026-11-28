// SPDX-License-Identifier: MIT
use gtk::{cairo, gdk, gio, glib, prelude::*};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use hypr_screenshot_rs::{image, palette, process};
use image::{Image, Point, Rect, Result, Tool};
use std::{
    cell::RefCell,
    fs,
    path::PathBuf,
    process::Command,
    rc::{Rc, Weak},
    time::Duration,
};
type Shared = Rc<RefCell<Option<Session>>>;
type WeakSession = Weak<RefCell<Option<Session>>>;
#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Crop,
    Decide,
    Edit,
    Ocr,
}
struct Editor {
    image: Image,
    tool: Tool,
    color: (f64, f64, f64),
    width: f64,
    points: Vec<Point>,
    origin: Option<Point>,
    area: gtk::DrawingArea,
    card: gtk::Box,
    status: gtk::Label,
    undo: gtk::Button,
    buttons: Vec<(Tool, gtk::ToggleButton)>,
}
struct Fixture {
    output: PathBuf,
    step: u8,
}
struct Session {
    app: gtk::Application,
    window: gtk::ApplicationWindow,
    overlay: gtk::Overlay,
    area: gtk::DrawingArea,
    palette: palette::Palette,
    full: cairo::ImageSurface,
    cropped: Option<cairo::ImageSurface>,
    crop: Rect,
    temp: tempfile::TempDir,
    png: PathBuf,
    phase: Phase,
    drag: Option<(Point, Point)>,
    card: Option<gtk::Box>,
    controls: Vec<gtk::Button>,
    status: gtk::Label,
    editor: Option<Editor>,
    ocr: Option<process::Job>,
    ocr_timer: Option<glib::SourceId>,
    weak: WeakSession,
    fixture: Option<Fixture>,
}
fn access(weak: &WeakSession, f: impl FnOnce(&mut Session)) {
    if let Some(shared) = weak.upgrade() {
        if let Some(s) = shared.borrow_mut().as_mut() {
            f(s)
        }
    }
}
fn button(label: &str, weak: &WeakSession, action: fn(&mut Session)) -> gtk::Button {
    let b = gtk::Button::with_label(label);
    let w = weak.clone();
    b.connect_clicked(move |_| access(&w, action));
    b
}
impl Session {
    fn new(
        app: &gtk::Application,
        weak: WeakSession,
        fixture: Option<(PathBuf, PathBuf)>,
    ) -> Result<Self> {
        let temp = tempfile::Builder::new().prefix("hypr_snip_rs_").tempdir()?;
        let screen = temp.path().join("screen.png");
        if let Some((source, _)) = &fixture {
            fs::copy(source, &screen)?;
        } else {
            let monitors = Command::new("timeout")
                .args(["--signal=KILL", "3s", "hyprctl", "-j", "monitors"])
                .output()?;
            let monitors: serde_json::Value = serde_json::from_slice(&monitors.stdout)?;
            let list = monitors
                .as_array()
                .ok_or("Cannot determine display layout")?;
            if list.len() != 1 || list[0]["transform"].as_i64().unwrap_or(0) != 0 {
                return Err("This tool supports one unrotated output. Use Noctalia's native screenshot UI for other layouts.".into());
            }
            process::run(Command::new("grim").arg(&screen), 3)?;
        }
        let full = image::read_png(&screen)?;
        if full.width() <= 0 || full.height() <= 0 {
            return Err("Screenshot has no pixels".into());
        }
        let palette = palette::load(&palette::path());
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Screenshot")
            .build();
        window.init_layer_shell();
        window.set_namespace(Some("hypr-screenshot"));
        window.set_layer(Layer::Overlay);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        window.set_exclusive_zone(-1);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true)
        }
        let overlay = gtk::Overlay::new();
        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_vexpand(true);
        overlay.set_child(Some(&area));
        window.set_child(Some(&overlay));
        window.set_cursor_from_name(Some("crosshair"));
        let mut css = palette
            .iter()
            .map(|(k, v)| format!("@define-color snip_{k} {v};\n"))
            .collect::<String>();
        css.push_str(include_str!("style.css"));
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&css);
        gtk::style_context_add_provider_for_display(
            &gdk::Display::default().ok_or("No display")?,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let w = weak.clone();
        area.set_draw_func(move |_, cr, width, height| {
            if let Some(rc) = w.upgrade() {
                if let Some(s) = rc.borrow().as_ref() {
                    let _ = s.draw(cr, width, height);
                }
            }
        });
        let drag = gtk::GestureDrag::new();
        let w = weak.clone();
        drag.connect_drag_begin(move |_, x, y| {
            access(&w, |s| {
                if s.phase == Phase::Crop {
                    s.drag = Some(((x, y), (x, y)));
                    s.area.queue_draw();
                }
            })
        });
        let w = weak.clone();
        drag.connect_drag_update(move |_, x, y| {
            access(&w, |s| {
                if s.phase == Phase::Crop {
                    if let Some((start, _)) = s.drag {
                        s.drag = Some((start, (start.0 + x, start.1 + y)));
                        s.area.queue_draw();
                    }
                }
            })
        });
        let w = weak.clone();
        drag.connect_drag_end(move |_, dx, dy| access(&w, |s| s.end_crop(dx, dy)));
        area.add_controller(drag);
        let key = gtk::EventControllerKey::new();
        key.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = weak.clone();
        key.connect_key_pressed(move |_, key, _, mods| {
            let mut handled = false;
            access(&w, |s| handled = s.key(key, mods));
            if handled {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        window.add_controller(key);
        let w = weak.clone();
        window.connect_close_request(move |_| {
            access(&w, |s| s.quit());
            glib::Propagation::Proceed
        });
        let png = temp.path().join("cropped.png");
        Ok(Self {
            app: app.clone(),
            window,
            overlay,
            area,
            palette,
            full,
            cropped: None,
            crop: Rect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            },
            temp,
            png,
            phase: Phase::Crop,
            drag: None,
            card: None,
            controls: Vec::new(),
            status: gtk::Label::new(None),
            editor: None,
            ocr: None,
            ocr_timer: None,
            weak,
            fixture: fixture.map(|(_, output)| Fixture { output, step: 0 }),
        })
    }
    fn paint(&self, c: &cairo::Context, key: &str, alpha: f64) {
        let (r, g, b) = palette::rgb(&self.palette, key);
        c.set_source_rgba(r, g, b, alpha)
    }
    fn draw(&self, c: &cairo::Context, w: i32, h: i32) -> Result<()> {
        if w <= 0 || h <= 0 {
            return Ok(());
        }
        c.save()?;
        c.scale(
            w as f64 / self.full.width() as f64,
            h as f64 / self.full.height() as f64,
        );
        c.set_source_surface(&self.full, 0., 0.)?;
        c.paint()?;
        c.restore()?;
        c.set_source_rgba(0., 0., 0., 0.45);
        c.paint()?;
        if self.phase == Phase::Crop {
            self.paint(c, "surface", 0.96);
            c.rectangle((w as f64 - 540.) / 2., 35., 540., 42.);
            c.fill()?;
            self.paint(c, "on_surface", 1.);
            c.select_font_face(
                "sans-serif",
                cairo::FontSlant::Normal,
                cairo::FontWeight::Normal,
            );
            c.set_font_size(14.);
            let text = "Drag to select   |   [F] Full screen   |   [Esc] Cancel";
            let ext = c.text_extents(text)?;
            c.move_to((w as f64 - ext.width()) / 2., 62.);
            c.show_text(text)?;
            if let Some((a, b)) = self.drag {
                let x = a.0.min(b.0);
                let y = a.1.min(b.1);
                let rw = (a.0 - b.0).abs();
                let rh = (a.1 - b.1).abs();
                c.save()?;
                c.rectangle(x, y, rw, rh);
                c.clip();
                c.scale(
                    w as f64 / self.full.width() as f64,
                    h as f64 / self.full.height() as f64,
                );
                c.set_source_surface(&self.full, 0., 0.)?;
                c.paint()?;
                c.restore()?;
                self.paint(c, "primary", 1.);
                c.set_line_width(2.);
                c.rectangle(x, y, rw, rh);
                c.stroke()?;
                let r = image::selection(
                    x,
                    y,
                    rw,
                    rh,
                    self.full.width(),
                    self.full.height(),
                    w as f64,
                    h as f64,
                );
                let badge = format!("{} × {}", r.w, r.h);
                c.set_font_size(12.);
                let ext = c.text_extents(&badge)?;
                let by = if y > 34. {
                    y - 27.
                } else {
                    (y + rh + 8.).min(h as f64 - 26.)
                };
                let bx = x.min(w as f64 - ext.width() - 22.).max(0.);
                self.paint(c, "surface", 0.97);
                c.rectangle(bx, by, ext.width() + 16., 22.);
                c.fill()?;
                self.paint(c, "on_surface", 1.);
                c.move_to(bx + 8., by + 15.);
                c.show_text(&badge)?;
            }
        }
        Ok(())
    }
    fn end_crop(&mut self, dx: f64, dy: f64) {
        if self.phase != Phase::Crop {
            return;
        }
        if let Some((a, _)) = self.drag.take() {
            let b = (a.0 + dx, a.1 + dy);
            let (w, h) = ((a.0 - b.0).abs(), (a.1 - b.1).abs());
            if w >= 10. && h >= 10. {
                let r = image::selection(
                    a.0.min(b.0),
                    a.1.min(b.1),
                    w,
                    h,
                    self.full.width(),
                    self.full.height(),
                    self.area.width() as f64,
                    self.area.height() as f64,
                );
                self.finalize(r);
            }
            self.area.queue_draw();
        }
    }
    fn full(&mut self) {
        self.finalize(Rect {
            x: 0,
            y: 0,
            w: self.full.width(),
            h: self.full.height(),
        })
    }
    fn finalize(&mut self, r: Rect) {
        if r.w <= 0 || r.h <= 0 {
            return;
        }
        let result = (|| -> Result<_> {
            let surf = image::copy_region(&self.full, r)?;
            image::write_png(&surf, &self.png)?;
            Ok(surf)
        })();
        match result {
            Ok(surf) => {
                self.crop = r;
                self.cropped = Some(surf);
                self.phase = Phase::Decide;
                self.window.set_cursor_from_name(None);
                self.decision();
                self.area.queue_draw();
            }
            Err(e) => self.error(&e.to_string()),
        }
    }
    fn remove_card(&mut self) {
        if let Some(card) = self.card.take() {
            self.overlay.remove_overlay(&card);
        }
    }
    fn decision(&mut self) {
        self.remove_card();
        self.controls.clear();
        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("decision-card");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        let title = gtk::Label::new(Some("Screenshot captured"));
        title.add_css_class("decision-title");
        title.set_halign(gtk::Align::Start);
        card.append(&title);
        self.status = gtk::Label::new(Some(&format!(
            "Area: {} × {} px · [E] Edit · [O] Copy text",
            self.crop.w, self.crop.h
        )));
        self.status.add_css_class("decision-sub");
        self.status.set_halign(gtk::Align::Start);
        self.status.set_wrap(true);
        self.status.set_max_width_chars(65);
        card.append(&self.status);
        let preview = gtk::Picture::for_filename(&self.png);
        preview.set_can_shrink(true);
        preview.set_content_fit(gtk::ContentFit::Contain);
        let scale = (440. / self.crop.w as f64)
            .min(240. / self.crop.h as f64)
            .min(1.);
        preview.set_size_request(
            (self.crop.w as f64 * scale).round().max(160.) as i32,
            (self.crop.h as f64 * scale).round().max(90.) as i32,
        );
        preview.add_css_class("preview-box");
        preview.set_halign(gtk::Align::Center);
        card.append(&preview);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        actions.set_halign(gtk::Align::Center);
        for (label, callback, style) in [
            ("Copy [C]", Self::copy as fn(&mut Self), "btn-copy"),
            ("Save [Enter]", Self::save, "btn-save"),
            ("Cancel [Esc]", Self::quit, "btn-cancel"),
            ("Edit [E]", Self::edit, "btn-cancel"),
        ] {
            let b = button(label, &self.weak, callback);
            b.add_css_class(style);
            actions.append(&b);
            if label != "Cancel [Esc]" {
                self.controls.push(b);
            }
        }
        card.append(&actions);
        self.overlay.add_overlay(&card);
        self.card = Some(card);
    }
    fn edit(&mut self) {
        if self.phase != Phase::Decide {
            return;
        }
        let image = match Image::new(self.cropped.as_ref().unwrap()) {
            Ok(i) => i,
            Err(e) => {
                self.error(&e.to_string());
                return;
            }
        };
        let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
        card.add_css_class("decision-card");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        let tools = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let mut buttons = Vec::new();
        for (tool, label) in [
            (Tool::Pen, "Pen [P]"),
            (Tool::Arrow, "Arrow [A]"),
            (Tool::Rectangle, "Box [R]"),
            (Tool::Blur, "Blur [B]"),
            (Tool::Cover, "Cover [X]"),
        ] {
            let b = gtk::ToggleButton::with_label(label);
            b.add_css_class("editor-tool");
            let w = self.weak.clone();
            b.connect_clicked(move |_| access(&w, |s| s.tool(tool)));
            tools.append(&b);
            buttons.push((tool, b));
        }
        let undo = button("Undo", &self.weak, Self::undo);
        undo.set_tooltip_text(Some("Undo (Ctrl+Z); up to 20 edits / 64 MiB"));
        undo.set_sensitive(false);
        tools.append(&undo);
        card.append(&tools);
        let options = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        options.append(&gtk::Label::new(Some("Color")));
        let colors = gtk::DropDown::from_strings(&["Red", "Yellow", "White", "Black"]);
        let w = self.weak.clone();
        colors.connect_selected_notify(move |d| {
            access(&w, |s| {
                if let Some(e) = s.editor.as_mut() {
                    e.color = [
                        (0.95, 0.25, 0.25),
                        (1., 0.8, 0.1),
                        (1., 1., 1.),
                        (0., 0., 0.),
                    ][d.selected().min(3) as usize]
                }
            })
        });
        options.append(&colors);
        options.append(&gtk::Label::new(Some("Width")));
        let widths = gtk::DropDown::from_strings(&["Thin", "Medium", "Thick"]);
        widths.set_selected(1);
        let w = self.weak.clone();
        widths.connect_selected_notify(move |d| {
            access(&w, |s| {
                if let Some(e) = s.editor.as_mut() {
                    e.width = [2., 4., 8.][d.selected().min(2) as usize]
                }
            })
        });
        options.append(&widths);
        card.append(&options);
        let area = gtk::DrawingArea::new();
        let scale = ((self.area.width() - 112).max(120) as f64 / image.surface.width() as f64)
            .min((self.area.height() - 360).max(80) as f64 / image.surface.height() as f64)
            .min(1.);
        area.set_size_request(
            (image.surface.width() as f64 * scale).round().max(1.) as i32,
            (image.surface.height() as f64 * scale).round().max(1.) as i32,
        );
        area.set_hexpand(true);
        area.set_cursor_from_name(Some("crosshair"));
        area.add_css_class("preview-box");
        let w = self.weak.clone();
        area.set_draw_func(move |_, c, _, _| {
            if let Some(rc) = w.upgrade() {
                if let Some(s) = rc.borrow().as_ref() {
                    if let Some(e) = &s.editor {
                        let _ = e.draw(c);
                    }
                }
            }
        });
        let drag = gtk::GestureDrag::new();
        let w = self.weak.clone();
        drag.connect_drag_begin(move |_, x, y| {
            access(&w, |s| {
                if let Some(e) = s.editor.as_mut() {
                    e.begin(x, y)
                }
            })
        });
        let w = self.weak.clone();
        drag.connect_drag_update(move |_, x, y| {
            access(&w, |s| {
                if let Some(e) = s.editor.as_mut() {
                    e.update(x, y)
                }
            })
        });
        let w = self.weak.clone();
        drag.connect_drag_end(move |_, x, y| {
            access(&w, |s| {
                if let Some(e) = s.editor.as_mut() {
                    e.end(x, y)
                }
            })
        });
        area.add_controller(drag);
        card.append(&area);
        let status = gtk::Label::new(Some(
            "Drag on the image. Blur softens; Cover hides sensitive text.",
        ));
        status.set_wrap(true);
        status.set_max_width_chars(90);
        status.add_css_class("decision-sub");
        card.append(&status);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        actions.set_halign(gtk::Align::Center);
        actions.append(&button("Apply [Enter]", &self.weak, Self::apply));
        actions.append(&button("Discard edits [Esc]", &self.weak, Self::discard));
        card.append(&actions);
        self.editor = Some(Editor {
            image,
            tool: Tool::Pen,
            color: (0.95, 0.25, 0.25),
            width: 4.,
            points: Vec::new(),
            origin: None,
            area,
            card: card.clone(),
            status,
            undo,
            buttons,
        });
        self.remove_card();
        self.phase = Phase::Edit;
        self.overlay.add_overlay(&card);
        self.card = Some(card);
        self.tool(Tool::Pen);
    }
    fn tool(&mut self, tool: Tool) {
        if let Some(e) = self.editor.as_mut() {
            e.tool = tool;
            for (t, b) in &e.buttons {
                b.set_active(*t == tool)
            }
        }
    }
    fn undo(&mut self) {
        if let Some(e) = self.editor.as_mut() {
            e.points.clear();
            e.origin = None;
            if let Err(error) = e.image.undo() {
                e.status.set_text(&error.to_string())
            }
            e.undo.set_sensitive(e.image.can_undo());
            e.area.queue_draw();
        }
    }
    fn apply(&mut self) {
        self.finish_edit(true)
    }
    fn discard(&mut self) {
        self.finish_edit(false)
    }
    fn finish_edit(&mut self, apply: bool) {
        if self.phase != Phase::Edit {
            return;
        }
        if apply {
            let pending = self.temp.path().join("pending.png");
            let image = &self.editor.as_ref().unwrap().image.surface;
            let result = image::write_png(image, &pending).and_then(|_| {
                fs::rename(&pending, &self.png)?;
                Ok(())
            });
            if let Err(e) = result {
                let _ = fs::remove_file(pending);
                self.editor
                    .as_ref()
                    .unwrap()
                    .status
                    .set_text(&format!("Cannot apply edits: {e}"));
                return;
            }
            self.cropped = Some(image.clone());
        }
        self.remove_card();
        self.editor = None;
        self.phase = Phase::Decide;
        self.decision();
    }
    fn error(&self, message: &str) {
        if self.fixture.is_some() {
            eprintln!("{message}")
        }
        self.status.set_text(message);
        if self.phase == Phase::Crop && self.fixture.is_none() {
            process::notify("Screenshot error", message)
        }
    }
    fn copy(&mut self) {
        if self.phase != Phase::Decide {
            return;
        }
        let result = if let Some(f) = &self.fixture {
            fs::copy(&self.png, f.output.join("copied.png"))
                .map(|_| ())
                .map_err(Into::into)
        } else {
            process::copy(&self.png, "image/png")
        };
        match result {
            Ok(()) => {
                if self.fixture.is_none() {
                    process::notify("Screenshot copied", "Image copied to clipboard.");
                    self.quit()
                }
            }
            Err(e) => self.error(&e.to_string()),
        }
    }
    fn save(&mut self) {
        if self.phase != Phase::Decide {
            return;
        }
        let result = (|| -> Result<()> {
            let dir = if let Some(f) = &self.fixture {
                f.output.clone()
            } else {
                PathBuf::from(std::env::var_os("HOME").ok_or("HOME is unset")?)
                    .join("Pictures/Screenshots")
            };
            fs::create_dir_all(&dir)?;
            let name = if self.fixture.is_some() {
                "saved.png".to_owned()
            } else {
                format!(
                    "Screenshot_{}.png",
                    glib::DateTime::now_local()?.format("%Y-%m-%d_%H-%M-%S-%f")?
                )
            };
            let dest = dir.join(name);
            let mut out = tempfile::NamedTempFile::new_in(&dir)?;
            std::io::copy(&mut fs::File::open(&self.png)?, &mut out)?;
            out.as_file().sync_all()?;
            out.persist_noclobber(&dest)?;
            if self.fixture.is_none() {
                process::copy(&dest, "image/png")?;
                process::notify(
                    "Screenshot saved",
                    "Saved to Pictures/Screenshots and copied to clipboard.",
                );
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                if self.fixture.is_none() {
                    self.quit()
                }
            }
            Err(e) => self.error(&e.to_string()),
        }
    }
    fn ocr(&mut self) {
        if self.phase != Phase::Decide {
            return;
        }
        match process::Job::ocr(&self.png) {
            Err(e) => self.error(&e.to_string()),
            Ok(job) => {
                self.ocr = Some(job);
                self.phase = Phase::Ocr;
                for button in &self.controls {
                    button.set_sensitive(false);
                }
                self.status.set_text("Reading English text… [Esc] cancels");
                let w = self.weak.clone();
                self.ocr_timer = Some(glib::timeout_add_local(
                    Duration::from_millis(100),
                    move || {
                        let mut running = false;
                        access(&w, |s| running = s.poll_ocr());
                        if running {
                            glib::ControlFlow::Continue
                        } else {
                            glib::ControlFlow::Break
                        }
                    },
                ));
            }
        }
    }
    fn poll_ocr(&mut self) -> bool {
        let result = self.ocr.as_mut().unwrap().poll();
        if matches!(result, Ok(None)) {
            return true;
        }
        self.ocr = None;
        self.ocr_timer = None;
        for button in &self.controls {
            button.set_sensitive(true);
        }
        let result = result.and_then(|text| {
            let text = text.unwrap();
            if text.is_empty() {
                return Err("No text found. Try a tighter crop with clearer letters.".into());
            }
            let textfile = self.temp.path().join("text.txt");
            fs::write(&textfile, &text)?;
            if let Some(f) = &self.fixture {
                fs::write(f.output.join("ocr.txt"), text)?;
            } else {
                process::copy(&textfile, "text/plain;charset=utf-8")?;
                process::notify(
                    "Text copied",
                    "Recognized English text copied to clipboard.",
                );
            }
            Ok(())
        });
        match result {
            Ok(()) => {
                if self.fixture.is_some() {
                    self.phase = Phase::Decide;
                    self.status.set_text("OCR fixture passed");
                } else {
                    self.quit()
                }
            }
            Err(e) => {
                self.phase = Phase::Decide;
                self.error(&e.to_string());
            }
        }
        false
    }
    fn quit(&mut self) {
        if let Some(timer) = self.ocr_timer.take() {
            timer.remove()
        }
        self.ocr = None;
        self.editor = None;
        self.window.set_visible(false);
        self.app.quit();
    }
    fn key(&mut self, k: gdk::Key, mods: gdk::ModifierType) -> bool {
        let ch = k.to_unicode().map(|c| c.to_ascii_lowercase());
        let enter = k == gdk::Key::Return || k == gdk::Key::KP_Enter;
        if k == gdk::Key::Escape {
            if self.phase == Phase::Edit {
                self.discard()
            } else {
                self.quit()
            }
            return true;
        }
        match self.phase {
            Phase::Crop => {
                if ch == Some('f') {
                    self.full();
                    return true;
                }
            }
            Phase::Decide => {
                if enter {
                    self.save();
                    return true;
                }
                match ch {
                    Some('c') => self.copy(),
                    Some('o') => self.ocr(),
                    Some('e') => self.edit(),
                    _ => return false,
                }
                return true;
            }
            Phase::Edit => {
                if enter {
                    self.apply();
                    return true;
                }
                if mods.contains(gdk::ModifierType::CONTROL_MASK) && ch == Some('z') {
                    self.undo();
                    return true;
                }
                if mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK) {
                    return false;
                }
                let tool = match ch {
                    Some('p') => Tool::Pen,
                    Some('a') => Tool::Arrow,
                    Some('r') => Tool::Rectangle,
                    Some('b') => Tool::Blur,
                    Some('x') => Tool::Cover,
                    _ => return false,
                };
                self.tool(tool);
                return true;
            }
            Phase::Ocr => return true,
        }
        false
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if let Some(timer) = self.ocr_timer.take() {
            timer.remove()
        }
        self.ocr = None;
    }
}
impl Editor {
    fn geometry(&self) -> (f64, f64, f64) {
        let w = self.area.width() as f64;
        let h = self.area.height() as f64;
        let iw = self.image.surface.width() as f64;
        let ih = self.image.surface.height() as f64;
        let scale = (w / iw).min(h / ih).max(0.0001);
        (scale, (w - iw * scale) / 2., (h - ih * scale) / 2.)
    }
    fn point(&self, x: f64, y: f64, clamp: bool) -> Option<Point> {
        let (s, ox, oy) = self.geometry();
        let (x, y) = ((x - ox) / s, (y - oy) / s);
        let (w, h) = (
            self.image.surface.width() as f64,
            self.image.surface.height() as f64,
        );
        if !clamp && (x < 0. || y < 0. || x > w || y > h) {
            None
        } else {
            Some((x.clamp(0., w), y.clamp(0., h)))
        }
    }
    fn begin(&mut self, x: f64, y: f64) {
        if let Some(p) = self.point(x, y, false) {
            self.origin = Some((x, y));
            self.points = vec![p];
            self.area.queue_draw()
        }
    }
    fn update(&mut self, dx: f64, dy: f64) {
        if let Some((x, y)) = self.origin {
            let p = self.point(x + dx, y + dy, true).unwrap();
            if self.tool == Tool::Pen {
                if self.points.len() < 20000 {
                    self.points.push(p)
                }
            } else {
                self.points.truncate(1);
                self.points.push(p)
            }
            self.area.queue_draw()
        }
    }
    fn end(&mut self, dx: f64, dy: f64) {
        if self.origin.is_none() {
            return;
        }
        self.update(dx, dy);
        match self
            .image
            .apply(self.tool, &self.points, self.color, self.width)
        {
            Ok(_) => self
                .status
                .set_text("Enter applies edits; then C copies, O reads text, Enter saves."),
            Err(e) => self.status.set_text(&e.to_string()),
        };
        self.points.clear();
        self.origin = None;
        self.undo.set_sensitive(self.image.can_undo());
        self.area.queue_draw();
    }
    fn draw(&self, c: &cairo::Context) -> Result<()> {
        let (s, ox, oy) = self.geometry();
        c.translate(ox, oy);
        c.scale(s, s);
        c.set_source_surface(&self.image.surface, 0., 0.)?;
        c.paint()?;
        c.rectangle(
            0.,
            0.,
            self.image.surface.width() as f64,
            self.image.surface.height() as f64,
        );
        c.clip();
        if !self.points.is_empty() {
            if matches!(self.tool, Tool::Blur | Tool::Cover) {
                let (x, y) = self.points[0];
                let (ex, ey) = *self.points.last().unwrap();
                c.rectangle(x.min(ex), y.min(ey), (ex - x).abs(), (ey - y).abs());
                if self.tool == Tool::Cover {
                    c.set_source_rgb(0., 0., 0.);
                    c.fill()?
                } else {
                    c.set_source_rgba(1., 1., 1., 0.9);
                    c.set_line_width(1.5 / s);
                    c.set_dash(&[5. / s, 4. / s], 0.);
                    c.stroke()?
                }
            } else {
                image::shape(c, self.tool, &self.points, self.color, self.width)?
            }
        }
        Ok(())
    }
}
fn main() -> glib::ExitCode {
    // SAFETY: set once before GTK, GLib or any threads are initialized.
    unsafe {
        std::env::set_var("GSK_RENDERER", "cairo");
    }
    let args: Vec<_> = std::env::args().collect();
    if args.len() == 2 && args[1] == "--help" {
        println!(
            "hypr-screenshot-rs: Print → crop/F → E edits, C copy, Enter save, O OCR.\nNo autostart or background worker. --self-test IMAGE OUTPUT_DIR uses synthetic input only."
        );
        return glib::ExitCode::SUCCESS;
    }
    let fixture = if args.len() == 4 && args[1] == "--self-test" {
        Some((PathBuf::from(&args[2]), PathBuf::from(&args[3])))
    } else if args.len() == 1 {
        None
    } else {
        eprintln!("Unknown arguments; use --help");
        return glib::ExitCode::FAILURE;
    };
    if let Some((_, dir)) = &fixture {
        if dir.exists() {
            eprintln!("Self-test output directory must not already exist");
            return glib::ExitCode::FAILURE;
        }
        if let Err(e) = fs::create_dir(dir) {
            eprintln!("{e}");
            return glib::ExitCode::FAILURE;
        }
    }
    let app = gtk::Application::builder()
        .application_id("org.cachyos.hyprsnip.rust")
        .flags(gio::ApplicationFlags::FLAGS_NONE)
        .build();
    let state: Shared = Rc::new(RefCell::new(None));
    let s = state.clone();
    let failed = Rc::new(std::cell::Cell::new(false));
    let f = failed.clone();
    app.connect_activate(move |app| {
        if s.borrow().is_some() {
            if let Some(session) = s.borrow().as_ref() {
                session.window.present()
            }
            return;
        }
        match Session::new(app, Rc::downgrade(&s), fixture.clone()) {
            Ok(session) => {
                let win = session.window.clone();
                let test = session.fixture.is_some();
                *s.borrow_mut() = Some(session);
                win.present();
                if test {
                    fixture_start(&s);
                }
            }
            Err(e) => {
                eprintln!("Screenshot: {e}");
                process::notify("Screenshot unavailable", &e.to_string());
                f.set(true);
                app.quit();
            }
        }
    });
    let s = state.clone();
    let f = failed.clone();
    app.connect_shutdown(move |_| {
        if let Some(session) = s.borrow_mut().take() {
            if let Some(fixture) = &session.fixture {
                if !fixture.output.join("passed").exists() {
                    f.set(true)
                }
            }
        }
    });
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let w = Rc::downgrade(&state);
        glib_unix::unix_signal_add_local(signal, move || {
            access(&w, |s| s.quit());
            glib::ControlFlow::Continue
        });
    }
    let code = app.run_with_args::<&str>(&[]);
    if failed.get() {
        glib::ExitCode::FAILURE
    } else {
        code
    }
}
// Native integration fixture. Never captures the real desktop or writes the real
// clipboard. Its only outputs are synthetic PNG/text files in a fresh directory.
fn fixture_start(state: &Shared) {
    let w = Rc::downgrade(state);
    glib::timeout_add_local(Duration::from_millis(400), move || {
        let mut keep = false;
        access(&w, |s| {
            let result = fixture_step(s);
            match result {
                Ok(more) => keep = more,
                Err(e) => {
                    eprintln!("GUI fixture failed: {e}");
                    s.quit();
                }
            }
        });
        if keep {
            glib::ControlFlow::Continue
        } else {
            glib::ControlFlow::Break
        }
    });
}
fn fixture_step(s: &mut Session) -> Result<bool> {
    let step = s.fixture.as_ref().unwrap().step;
    match step {
        0 => {
            // Exercise a bottom-right fractional-scale drag before full capture.
            let (vw, vh) = (s.area.width() as f64, s.area.height() as f64);
            s.drag = Some(((vw * 0.75, vh * 0.75), (vw, vh)));
            s.end_crop(vw * 0.25, vh * 0.25);
            if s.crop.x != s.full.width() * 3 / 4 || s.crop.y != s.full.height() * 3 / 4 {
                return Err("Fractional crop coordinates failed".into());
            }
            s.phase = Phase::Crop;
            s.key(gdk::Key::f, gdk::ModifierType::empty());
        }
        1 => {
            s.key(gdk::Key::e, gdk::ModifierType::empty());
        }
        2 => {
            let e = s.editor.as_mut().ok_or("Editor did not open")?;
            if e.card.height() > s.area.height() || e.card.width() > s.area.width() {
                return Err("Editor exceeds output bounds".into());
            }
            for (tool, start, end) in [
                (Tool::Pen, (200., 850.), (700., 900.)),
                (Tool::Arrow, (850., 200.), (700., 300.)),
                (Tool::Rectangle, (100., 180.), (850., 350.)),
                (Tool::Blur, (110., 350.), (850., 420.)),
                (Tool::Cover, (100., 270.), (850., 330.)),
            ] {
                e.tool = tool;
                let (scale, ox, oy) = e.geometry();
                e.begin(ox + start.0 * scale, oy + start.1 * scale);
                e.end((end.0 - start.0) * scale, (end.1 - start.1) * scale);
            }
            s.key(gdk::Key::z, gdk::ModifierType::CONTROL_MASK);
            s.tool(Tool::Cover);
            let e = s.editor.as_mut().unwrap();
            e.image
                .apply(Tool::Cover, &[(100., 270.), (850., 330.)], (0., 0., 0.), 4.)?;
        }
        3 => {
            let e = s.editor.as_ref().unwrap();
            let paint = gtk::WidgetPaintable::new(Some(&e.card));
            let snap = gtk::Snapshot::new();
            paint.snapshot(&snap, e.card.width() as f64, e.card.height() as f64);
            if let Some(node) = snap.to_node() {
                let tex = s
                    .window
                    .renderer()
                    .ok_or("No renderer")?
                    .render_texture(&node, None);
                tex.save_to_png(s.fixture.as_ref().unwrap().output.join("editor.png"))?;
            }
            s.key(gdk::Key::Return, gdk::ModifierType::empty());
            if s.phase != Phase::Decide {
                return Err("Apply failed".into());
            }
            let before = fs::read(&s.png)?;
            s.key(gdk::Key::e, gdk::ModifierType::empty());
            s.editor.as_mut().unwrap().image.apply(
                Tool::Cover,
                &[(0., 0.), (100., 100.)],
                (0., 0., 0.),
                4.,
            )?;
            s.key(gdk::Key::Escape, gdk::ModifierType::empty());
            if fs::read(&s.png)? != before {
                return Err("Discard changed PNG".into());
            }
            s.key(gdk::Key::c, gdk::ModifierType::empty());
            s.key(gdk::Key::Return, gdk::ModifierType::empty());
            s.key(gdk::Key::o, gdk::ModifierType::empty());
        }
        4 => {
            if s.phase == Phase::Ocr {
                return Ok(true);
            }
            let out = &s.fixture.as_ref().unwrap().output;
            if !out.join("ocr.txt").exists() {
                return Err("OCR failed".into());
            }
            if fs::read(out.join("copied.png"))? != fs::read(out.join("saved.png"))? {
                return Err("Copy/save differ".into());
            }
            fs::write(
                out.join("passed"),
                "capture/fullscreen/editor/tools/undo/apply/discard/copy/save/OCR passed\n",
            )?;
            println!("Native Rust GUI fixture passed");
            s.quit();
            return Ok(false);
        }
        _ => return Ok(false),
    }
    s.fixture.as_mut().unwrap().step += 1;
    Ok(true)
}
