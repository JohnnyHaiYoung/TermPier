use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use eframe::egui;

#[derive(Default)]
struct ImeProbe {
    input: String,
    events: Vec<String>,
    composing: bool,
    commit_enter_suppressed: u32,
    global_enter: u32,
    focus_requested: bool,
}

impl ImeProbe {
    fn record(&mut self, event: String) {
        self.events.push(event);
    }

    fn process_events(&mut self, ctx: &egui::Context) {
        let events = ctx.input(|input| input.events.clone());
        let commit_this_frame = events
            .iter()
            .any(|event| matches!(event, egui::Event::Ime(egui::ImeEvent::Commit(_))));
        for event in &events {
            match event {
                egui::Event::Ime(egui::ImeEvent::Enabled) => {
                    self.record("ImeEnabled".to_owned());
                }
                egui::Event::Ime(egui::ImeEvent::Preedit(text)) => {
                    self.composing = !text.is_empty();
                    self.record(format!("ImePreedit({text})"));
                }
                egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                    self.composing = false;
                    self.record(format!("ImeCommit({text})"));
                }
                egui::Event::Ime(egui::ImeEvent::Disabled) => {
                    self.composing = false;
                    self.record("ImeDisabled".to_owned());
                }
                egui::Event::Text(text) => self.record(format!("Text({text})")),
                egui::Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    ..
                } if commit_this_frame => {
                    self.commit_enter_suppressed += 1;
                    self.record("SuppressedCommitEnter".to_owned());
                }
                egui::Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    ..
                } if self.composing => {
                    self.record("BlockedComposingEnter".to_owned());
                }
                egui::Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    ..
                } => {
                    self.global_enter += 1;
                    self.record("GlobalEnter".to_owned());
                }
                egui::Event::Key { key, pressed, .. } => {
                    self.record(format!("Key({key:?},{pressed})"));
                }
                _ => {}
            }
        }
        if commit_this_frame {
            ctx.input_mut(|input| {
                input.events.retain(|event| {
                    !matches!(
                        event,
                        egui::Event::Key {
                            key: egui::Key::Enter,
                            pressed: true,
                            ..
                        }
                    )
                });
            });
        }
    }

    fn persist(&self) {
        let path = std::env::var_os("TERMPIER_M0_IME_LOG")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(".tmp/m0_ime_events.log"));
        let mut lines = vec![
            "ProbeReady".to_owned(),
            format!("Composing={}", self.composing),
            format!("CommitEnterSuppressed={}", self.commit_enter_suppressed),
            format!("GlobalEnter={}", self.global_enter),
            format!("Input={}", self.input),
        ];
        lines.extend(self.events.iter().cloned());
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, lines.join("\n") + "\n").unwrap();
    }
}

impl eframe::App for ImeProbe {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.process_events(ctx);
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("TermPier M0 Real IME Probe");
            ui.label("Only native OS input is accepted here; no egui events are injected.");
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.input)
                    .desired_width(f32::INFINITY)
                    .hint_text("Focus here and type with the system IME"),
            );
            if !self.focus_requested {
                response.request_focus();
                self.focus_requested = true;
            }
            ui.separator();
            ui.label(format!("composing = {}", self.composing));
            ui.label(format!(
                "commit Enter suppressed = {}",
                self.commit_enter_suppressed
            ));
            ui.label(format!("independent global Enter = {}", self.global_enter));
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                for event in &self.events {
                    ui.monospace(event);
                }
            });
        });
        self.persist();
        ctx.request_repaint_after(Duration::from_millis(50));
    }
}

fn main() -> eframe::Result<()> {
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("TermPier M0 Real IME Probe")
            .with_inner_size([800.0, 600.0]),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "TermPier M0 Real IME Probe",
        native_options,
        Box::new(|_creation_context| Ok(Box::new(ImeProbe::default()))),
    )
}
