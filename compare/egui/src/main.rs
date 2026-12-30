#![windows_subsystem = "windows"]
use eframe::egui;

#[derive(Default)]
struct Todo {
    draft: String,
    items: Vec<(String, bool)>,
}

impl eframe::App for Todo {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("To do");
            ui.horizontal(|ui| {
                let field = ui.add(egui::TextEdit::singleline(&mut self.draft).hint_text("What next?"));
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.button("Add").clicked() || enter) && !self.draft.is_empty() {
                    self.items.push((std::mem::take(&mut self.draft), false));
                    field.request_focus();
                }
            });
            egui::ScrollArea::vertical().max_height(ui.available_height() - 24.0).auto_shrink(false).show(ui, |ui| {
                for (text, done) in &mut self.items {
                    ui.checkbox(done, text.as_str());
                }
            });
            ui.label(format!("{} left", self.items.iter().filter(|i| !i.1).count()));
        });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions { viewport: egui::ViewportBuilder::default().with_inner_size([420.0, 520.0]), ..Default::default() };
    eframe::run_native("To do", options, Box::new(|_| Ok(Box::<Todo>::default())))
}
