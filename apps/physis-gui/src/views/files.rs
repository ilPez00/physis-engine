use crate::app::GuiApp;
use crate::app::Tab;
use eframe::egui;

/// File Manager tab: browse directories, open files in editor, create/delete files.
pub fn file_manager(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("File Manager");
    ui.separator();

    // Current directory path input + create file.
    ui.horizontal(|ui| {
        ui.label("path:");
        ui.text_edit_singleline(&mut app.fm_path);
        if ui.button("go").clicked() {
            app.fm_path = app.fm_path.trim().to_string();
        }
        if ui.button("..").clicked() {
            if let Some(parent) = std::path::Path::new(&app.fm_path).parent() {
                app.fm_path = parent.to_string_lossy().to_string();
            }
        }
        // Scan-first: browsing here selects the folder, World tab reviews it.
        // Scan only — the operator still clicks publish.
        if ui
            .button("scan folder")
            .on_hover_text("read this folder and review it before anything is published")
            .clicked()
        {
            let folder = std::path::PathBuf::from(app.fm_path.trim());
            if folder.is_dir() {
                app.preview_intake(vec![folder]);
                app.tab = Tab::World;
            } else {
                app.status = format!("{} is not a folder", folder.display());
            }
        }
        ui.separator();
        ui.label("new:");
        ui.text_edit_singleline(&mut app.fm_new_name);
        if ui.button("create").clicked() {
            let name = app.fm_new_name.trim();
            if !name.is_empty() {
                let p = std::path::Path::new(&app.fm_path).join(name);
                match std::fs::File::create(&p) {
                    Ok(_) => app.fm_new_name.clear(),
                    Err(e) => app.set_status(format!("create failed: {e}")),
                }
            }
        }
    });

    ui.separator();

    // Directory listing
    match std::fs::read_dir(&app.fm_path) {
        Ok(entries) => {
            let mut entries: Vec<_> = entries.filter_map(|e| e.ok()).collect();
            entries.sort_by(|a, b| {
                let a_is_dir = a.file_type().map(|f| f.is_dir()).unwrap_or(false);
                let b_is_dir = b.file_type().map(|f| f.is_dir()).unwrap_or(false);
                b_is_dir
                    .cmp(&a_is_dir)
                    .then(a.file_name().as_os_str().cmp(b.file_name().as_os_str()))
            });

            egui::ScrollArea::vertical().show(ui, |ui| {
                // Header row.
                ui.horizontal(|ui| {
                    ui.label("name");
                    ui.label("type");
                    ui.label("size");
                    ui.label("actions");
                });
                ui.separator();

                for entry in &entries {
                    let path = entry.path();
                    let is_dir = path.is_dir();
                    let file_name = entry.file_name().to_string_lossy().to_string();
                    let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                    let open_label = if is_dir { "open" } else { "edit" };
                    let renaming = app.fm_rename_from.as_deref() == Some(&file_name);

                    ui.horizontal(|ui| {
                        ui.label(&file_name);
                        ui.label(if is_dir { "dir" } else { "file" });
                        ui.label(size.to_string());

                        if ui.button(open_label).clicked() {
                            if is_dir {
                                app.fm_path = path.to_string_lossy().to_string();
                            } else {
                                let id = format!("file:{}", path.to_string_lossy());
                                app.ed_open(&id);
                                app.tab = Tab::Editor;
                            }
                        }

                        // Two-step delete: arm first (no dialogue trap), then
                        // an explicit confirm removes the entry. Anything
                        // else re-arms nothing.
                        let armed = app.fm_delete_arm.as_deref() == Some(file_name.as_str());
                        if !armed {
                            if ui.button("delete").clicked() {
                                app.fm_delete_arm = Some(file_name.clone());
                            }
                        } else {
                            if ui
                                .add(egui::Button::new("confirm delete").fill(crate::theme::DANGER))
                                .on_hover_text("click again to actually delete")
                                .clicked()
                            {
                                app.fm_delete_arm = None;
                                let res = dangerous_delete(&path);
                                if let Err(e) = res {
                                    app.ed_open_status = format!("delete failed: {e}");
                                }
                            }
                            if ui.button("cancel").clicked() {
                                app.fm_delete_arm = None;
                            }
                        }

                        if ui.button("rename").clicked() {
                            app.fm_rename_from = Some(file_name.clone());
                            app.fm_rename_to = file_name.clone();
                        }
                    });

                    // Inline rename row.
                    if renaming {
                        ui.horizontal(|ui| {
                            ui.label("rename:");
                            ui.text_edit_singleline(&mut app.fm_rename_to);
                            if ui.button("ok").clicked() {
                                let to = std::path::Path::new(&app.fm_path).join(&app.fm_rename_to);
                                match std::fs::rename(&path, &to) {
                                    Ok(_) => {
                                        app.fm_rename_from = None;
                                        app.fm_rename_to.clear();
                                    }
                                    Err(e) => app.set_status(format!("rename failed: {e}")),
                                }
                            }
                            if ui.button("cancel").clicked() {
                                app.fm_rename_from = None;
                                app.fm_rename_to.clear();
                            }
                        });
                    }
                }
            });
        }
        Err(e) => {
            ui.label(format!("cannot read directory: {e}"));
        }
    }
}

/// Terminal tab: run shell commands and view their output.
/// A small command runner (`sh -c <cmd>`) since a full PTY emulator is out
/// of scope; it keeps the GUI responsive and never forks from the render
/// loop beyond what `std::process::Command` already does.
pub fn terminal(ui: &mut egui::Ui, app: &mut GuiApp) {
    ui.heading("Terminal");
    ui.separator();

    let mut start_shell = false;
    if app.term_master.is_none()
        && app.term_fork_error.is_none()
        && ui.button("start shell").clicked()
    {
        start_shell = true;
    }
    if let Some(e) = &app.term_fork_error {
        ui.colored_label(crate::theme::DANGER, format!("shell start failed: {e}"));
    }

    ui.separator();

    let mut send = false;
    ui.horizontal(|ui| {
        ui.label("sh$ ");
        let resp = ui.add(
            egui::TextEdit::singleline(&mut app.term_input)
                .hint_text("shell command")
                .desired_width(300.0),
        );
        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            send = true;
        }
        if ui.button("Send").clicked() {
            send = true;
        }
    });

    if send && !app.term_input.trim().is_empty() {
        app.term_last = app.term_input.trim().to_string();
        if let Some(master) = app.term_master.as_mut() {
            let bytes = format!("{}\n", app.term_input);
            match master.write_line(&bytes) {
                Ok(_) => app.term_input.clear(),
                Err(e) => app.set_status(format!("send failed: {e}")),
            }
        }
    }

    if start_shell && app.term_master.is_none() && app.term_fork_error.is_none() {
        // The PTY is POSIX; where it does not exist, `pty::spawn` refuses with
        // the reason and the tab shows it.
        match crate::pty::spawn("sh") {
            Ok(master) => app.term_master = Some(master),
            Err(e) => app.term_fork_error = Some(e.to_string()),
        }
    }

    ui.separator();

    egui::ScrollArea::vertical().show(ui, |ui| {
        for line in &app.term_scrollback {
            ui.label(line);
        }
        if app.term_master.is_none() && app.term_fork_error.is_none() {
            ui.label("Click \"start shell\" to open a PTY shell, then type commands above.");
        }
    });
}

/// The only destructive filesystem call in the GUI (file-manager delete
/// behind the two-step confirm). Missing paths are an `Err`, never a panic.
pub(crate) fn dangerous_delete(path: &std::path::Path) -> std::io::Result<()> {
    if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}
