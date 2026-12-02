use super::{button, focused, status, Dialog, Editor, Level, NameAction, Template};
use egui::{ComboBox, Context, Id, Modal, TextEdit, Ui};

impl Editor {
    pub(super) fn dialog_ui(&mut self, ctx: &Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let mut decision = None;
        let response = Modal::new(Id::unique("bee-dialog")).show(ctx, |ui| {
            ui.set_width(360.0);
            match &mut dialog {
                Dialog::NewProject {
                    name,
                    directory,
                    use_empty,
                    template,
                } => {
                    ui.heading("New Project");
                    name_field(ui, name);
                    if button(ui, "Choose Folder...").clicked() {
                        if let Some(chosen) = (self.picker)(directory.as_deref()) {
                            *directory = Some(chosen);
                        }
                    }
                    if let Some(path) = directory {
                        ui.label(path.display().to_string());
                    }
                    ui.checkbox(use_empty, "Use the selected empty directory");
                    templates(ui, template);
                    decision =
                        confirm(ui, "Create", directory.is_some() && !name.trim().is_empty());
                }
                Dialog::Name {
                    name,
                    action,
                    template,
                } => {
                    let (title, command) = match action {
                        NameAction::New => ("New Scene", "Create"),
                        NameAction::Copy => ("Copy Saved Scene", "Copy"),
                        NameAction::Rename => ("Rename Scene", "Rename"),
                    };
                    ui.heading(title);
                    name_field(ui, name);
                    if matches!(action, NameAction::New) {
                        templates(ui, template);
                    }
                    decision = confirm(ui, command, !name.trim().is_empty());
                }
                Dialog::Delete { replacement } => {
                    ui.heading("Delete Scene");
                    ui.label("Choose a replacement scene before moving this scene to Trash.");
                    let session = self.session.as_ref().unwrap();
                    let entries = &session.project.manifest().scenes;
                    let current = session.content.saved.id();
                    let selected =
                        replacement.and_then(|id| entries.iter().find(|entry| entry.id == id));
                    ComboBox::from_id_salt("replacement")
                        .selected_text(selected.map_or("Choose scene", |entry| &entry.name))
                        .show_ui(ui, |ui| {
                            for entry in entries.iter().filter(|entry| entry.id != current) {
                                ui.selectable_value(replacement, Some(entry.id), &entry.name);
                            }
                        });
                    decision = confirm(ui, "Delete", replacement.is_some());
                }
                Dialog::Recover { project, id, error } => {
                    ui.heading("Scene Could Not Open");
                    ui.label(status(Level::Error, error));
                    let scene_project = project
                        .as_ref()
                        .unwrap_or_else(|| &self.session.as_ref().unwrap().project);
                    let alternate = scene_project
                        .manifest()
                        .scenes
                        .iter()
                        .filter(|entry| entry.id != *id)
                        .find_map(|entry| {
                            button(ui, format!("Open {}", entry.name))
                                .clicked()
                                .then_some(entry.id)
                        });
                    if let Some(alternate) = alternate {
                        let result = self.open_scene(project.take(), alternate);
                        self.report(result);
                        decision = Some(false);
                    } else {
                        decision = confirm(ui, "Restore Backup...", true);
                    }
                }
                Dialog::ConfirmRestore { .. } => {
                    ui.heading("Restore Scene Backup");
                    ui.label("Replace the current scene file with its last valid backup?");
                    decision = confirm(ui, "Restore", true);
                }
                Dialog::Unsaved(_) => {
                    ui.heading("Unsaved Changes");
                    ui.label("Save the current scene before leaving?");
                    ui.horizontal(|ui| {
                        for (label, save) in [
                            ("Save", Some(true)),
                            ("Discard", Some(false)),
                            ("Cancel", None),
                        ] {
                            if button(ui, label).clicked() {
                                decision = Some(save.is_some());
                                if save == Some(true) {
                                    let result = self.save();
                                    if result.is_err() {
                                        self.report(result);
                                        decision = None;
                                    }
                                }
                            }
                        }
                    });
                }
            }
            if let Some((Level::Error, message)) = &self.notice {
                ui.label(status(Level::Error, message));
            }
        });
        if response.should_close() || decision == Some(false) {
            return;
        }
        if decision.is_none() {
            self.dialog = Some(dialog);
            return;
        }
        let result = match &mut dialog {
            Dialog::NewProject {
                name,
                directory,
                use_empty,
                template,
            } => self.create_project(
                name.trim().into(),
                directory.clone().unwrap(),
                *use_empty,
                *template,
            ),
            Dialog::Name {
                name,
                action,
                template,
            } => self.name_scene(*action, name.trim().into(), *template),
            Dialog::Delete { replacement } => self.delete_scene(replacement.unwrap()),
            Dialog::Recover { project, id, .. } => {
                self.dialog = Some(Dialog::ConfirmRestore {
                    project: project.take(),
                    id: *id,
                });
                Ok(())
            }
            Dialog::ConfirmRestore { project, id } => self.restore_scene(project.take(), *id),
            Dialog::Unsaved(_) => {
                let Dialog::Unsaved(action) = dialog else {
                    unreachable!()
                };
                let result = action(self);
                self.report(result);
                return;
            }
        };
        if result.is_err()
            && matches!(
                dialog,
                Dialog::NewProject { .. } | Dialog::Name { .. } | Dialog::Delete { .. }
            )
        {
            self.dialog = Some(dialog);
        }
        self.report(result);
    }
}

fn name_field(ui: &mut Ui, name: &mut String) {
    ui.label("Name");
    ui.add(TextEdit::singleline(name).desired_width(f32::INFINITY));
}

fn templates(ui: &mut Ui, template: &mut Template) {
    ui.horizontal(|ui| {
        ui.label("Template");
        for (label, choice) in [("Blank", Template::Blank), ("Example", Template::Example)] {
            if super::selectable(ui, *template == choice, label).clicked() {
                *template = choice;
            }
        }
    });
}

fn confirm(ui: &mut Ui, label: &str, enabled: bool) -> Option<bool> {
    ui.horizontal(|ui| {
        let response = ui.add_enabled(enabled, egui::Button::new(label));
        if focused(ui, response).clicked() {
            Some(true)
        } else if button(ui, "Cancel").clicked() {
            Some(false)
        } else {
            None
        }
    })
    .inner
}
