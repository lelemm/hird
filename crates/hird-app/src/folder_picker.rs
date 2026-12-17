//! The folder picker dialog (P606) on this window: one picker, opened over what asked for a
//! folder — Create project, or Settings → Projects (Add project, Change folder) — and drawn by
//! the dialog host here (egui) or by the view controller (Android). Its model is
//! [`hird_core::folder_picker`]. Cancel goes back to the dialog that opened it, unchanged;
//! only Use this folder writes that dialog's Folder field.

use hird_core::folder_picker::{self as core, FolderPicker, Submit};
use hird_protocol::TargetId;

use crate::app::HirdApp;

/// What opened the picker: where its folder goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PickerFor {
    /// The Create project dialog (`app.ui.create_project`), in any renderer.
    CreateProject,
    /// Settings → Projects' editor plate in this window (egui).
    SettingsEdit,
    /// Settings → Projects' flow in the view controller (Android).
    SettingsFlow,
    /// The projects folder an agent's permission prompt asks for (`app.ui.picker_for_prompt`,
    /// cross-machine-projects).
    PermissionFolder,
    /// Settings → Targets › Projects folder (`app.ui.projects_folder_edit`).
    ProjectsFolderSetting,
}

/// The open picker.
#[derive(Clone, Debug)]
pub(crate) struct PickerDialog {
    pub picker: FolderPicker,
    pub purpose: PickerFor,
}

/// Opens the picker on `target` at `start` (a folder field's text) for `purpose`.
pub(crate) fn open(app: &mut HirdApp, target: &TargetId, start: &str, purpose: PickerFor) {
    app.ui.folder_picker = Some(PickerDialog { picker: FolderPicker::open(target.clone(), start), purpose });
    sync(app);
}

/// Asks the target for the home folder once (it resolves `~` and names `~`'s project).
pub(crate) fn ensure_home(app: &mut HirdApp, target: &TargetId) {
    if !app.client.state.fs_listings.contains_key(&(target.clone(), String::new())) {
        app.client.fs_list(target, "");
    }
}

/// Whether what opened the picker is still open (else the picker closes with it).
pub(crate) fn owner_open(app: &HirdApp, purpose: PickerFor) -> bool {
    match purpose {
        PickerFor::CreateProject => app.ui.create_project.is_some(),
        PickerFor::SettingsEdit => crate::settings::projects::editing_folder(app),
        PickerFor::SettingsFlow => crate::view_controller::settings_projects_editing_folder(app),
        PickerFor::PermissionFolder => app.ui.picker_for_prompt.is_some(),
        PickerFor::ProjectsFolderSetting => app.ui.projects_folder_edit.is_some(),
    }
}

/// Advances the picker after a listing came back or the user acted, asking the target for
/// what it needs; closes it if its owner has gone.
pub(crate) fn sync(app: &mut HirdApp) {
    let Some(purpose) = app.ui.folder_picker.as_ref().map(|d| d.purpose) else { return };
    if !owner_open(app, purpose) {
        app.ui.folder_picker = None;
        return;
    }
    // Each step asks for at most one folder; a missing folder's parents are a few steps.
    for _ in 0..16 {
        let Some(d) = app.ui.folder_picker.as_mut() else { return };
        let Some(key) = d.picker.sync(&app.client.state) else { return };
        let target = d.picker.target.clone();
        app.client.fs_list_fresh(&target, &key);
    }
}

/// The user pressed the primary (Enter): goes to a typed folder, or uses the one shown.
pub(crate) fn submit(app: &mut HirdApp) {
    let Some(d) = app.ui.folder_picker.as_mut() else { return };
    match d.picker.submit(&app.client.state) {
        Submit::Use(path) => {
            let purpose = d.purpose;
            app.ui.folder_picker = None;
            use_folder(app, purpose, &path);
        }
        Submit::Went => sync(app),
    }
}

/// Puts the chosen folder in what opened the picker.
fn use_folder(app: &mut HirdApp, purpose: PickerFor, path: &str) {
    match purpose {
        PickerFor::CreateProject => {
            let Some(cp) = app.ui.create_project.as_mut() else { return };
            cp.use_folder(path, core::home(&app.client.state, &cp.target));
        }
        PickerFor::SettingsEdit => crate::settings::projects::use_folder(app, path),
        PickerFor::SettingsFlow => crate::view_controller::settings_projects_use_folder(app, path),
        PickerFor::PermissionFolder => {
            if let Some(key) = app.ui.picker_for_prompt.take() {
                app.ui.clone_choices.entry(key).or_default().projects_folder = path.to_owned();
            }
        }
        PickerFor::ProjectsFolderSetting => {
            if let Some((_, folder)) = app.ui.projects_folder_edit.as_mut() {
                path.clone_into(folder);
            }
        }
    }
}

/// The picker on the dialog host, when `purpose` opened it (the shell draws it over Create
/// project, Settings over its plate).
pub(crate) fn show(ctx: &egui::Context, app: &mut HirdApp, purpose: PickerFor) {
    use crate::ux_dialog::Event;
    if app.ui.folder_picker.as_ref().is_none_or(|d| d.purpose != purpose) {
        return;
    }
    sync(app);
    let Some(d) = app.ui.folder_picker.as_ref() else { return };
    let machine = app.client.state.target_name(&d.picker.target).to_string();
    let view = core::dialog(&machine, &d.picker.view(&app.client.state));
    let p = app.p;
    for e in crate::ux_dialog::show(ctx, &p, &view) {
        let state = &app.client.state;
        let Some(d) = app.ui.folder_picker.as_mut() else { return };
        match e {
            Event::Edit(name, text) if name == core::FILTER => d.picker.filter_edit(&text),
            Event::Edit(_, text) => d.picker.edit(&text),
            Event::Press(name, _) if name == "home" => d.picker.home(),
            Event::Choose(_, item) => {
                d.picker.choose(state, &item);
            }
            Event::Action(a) if a == "go" || a == "open" || a == "use" => submit(app),
            Event::Action(_) => app.ui.folder_picker = None,
            _ => {}
        }
    }
    sync(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn use_fills_create_project_and_cancel_leaves_it_unchanged() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let target = TargetId::new("devbox");
        app.ui.create_project = Some(crate::sidebar::create_project_for(&app, &target, "/home/dev/scratch/new-thing"));
        open(&mut app, &target, "/home/dev/scratch/new-thing", PickerFor::CreateProject);
        for _ in 0..4 {
            app.pump_demo();
            sync(&mut app);
        }
        let shown = app.ui.folder_picker.as_ref().unwrap().picker.view(&app.client.state);
        assert_eq!(shown.folder.as_deref(), Some("/home/dev/scratch"), "a missing folder opens at its parent");
        assert_eq!(app.ui.create_project.as_ref().unwrap().folder, "/home/dev/scratch/new-thing", "browsing leaves the field alone");
        // Cancel: unchanged.
        app.ui.folder_picker = None;
        assert_eq!(app.ui.create_project.as_ref().unwrap().folder, "/home/dev/scratch/new-thing");
        // Again, then Use.
        open(&mut app, &target, "~/hird", PickerFor::CreateProject);
        for _ in 0..4 {
            app.pump_demo();
            sync(&mut app);
        }
        submit(&mut app);
        assert!(app.ui.folder_picker.is_none());
        let cp = app.ui.create_project.as_ref().unwrap();
        assert_eq!(cp.folder, "/home/dev/hird");
        assert_eq!(cp.name, "hird", "the name followed the folder");
    }

    #[test]
    fn the_picker_closes_with_its_owner() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let target = TargetId::new("devbox");
        app.ui.create_project = Some(crate::sidebar::create_project_for(&app, &target, "~"));
        open(&mut app, &target, "~", PickerFor::CreateProject);
        assert!(app.ui.folder_picker.is_some());
        app.ui.create_project = None;
        sync(&mut app);
        assert!(app.ui.folder_picker.is_none());
    }
}
