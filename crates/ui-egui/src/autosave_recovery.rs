//! After a run that did not close normally, a dialog offers the autosave copies it left that may hold work their saved
//! projects lack: recover one, show it in its folder, or discard it. What is left unanswered is offered again

use std::path::Path;

use egui::{Role, Ui, WidgetInfo};
use serde_json::json;
use texturecraft_engine::autosave_cmds::{AutosaveCopy, copies};
use texturecraft_engine::session_marker::SessionMarker;

use crate::autosave_name::project_stem;
use crate::i18n::{tr, trf};
use crate::widgets::primary_button;
use crate::{TextureCraftApp, user_dir};

/// The dialog's first width
const DIALOG_WIDTH: f32 = 420.0;
/// The most height the list takes before it scrolls
const LIST_HEIGHT: f32 = 280.0;

/// The interrupted runs this app has taken on, and the copies of theirs still unanswered
pub(crate) struct AutosaveRecovery {
    markers: Vec<SessionMarker>,
    copies: Vec<AutosaveCopy>,
    /// Closed by Not now: the copies stay unanswered
    closed: bool,
    /// The path of the copy waiting for the answer to its delete question
    deleting: Option<String>,
    /// Move the keyboard to the dialog's first answer on its next frame
    take_focus: bool,
}

/// What a button of the dialog asks for, by the copy's place in the list
enum Request {
    Recover(usize),
    Show(usize),
    AskToDiscard(usize),
    Discard(usize),
    Keep,
}

impl TextureCraftApp {
    /// Mark this run in the autosave folder and offer what interrupted runs left there. The desktop app calls this
    /// once at startup; scripted runs do not, so no dialog covers their window
    pub fn watch_sessions(&mut self) {
        if self.session_marker.is_some() {
            return;
        }

        let folder = user_dir("autosave");
        match SessionMarker::start(&folder) {
            Ok(marker) => self.session_marker = Some(marker),
            Err(error) => log::warn!("an unexpected exit of this run will go unnoticed: {error}"),
        }

        self.autosave_recovery = AutosaveRecovery::of(&folder, SessionMarker::claim_interrupted(&folder));
    }

    /// A normal quit: retire this run's marker and those of the interrupted runs whose copies were all answered
    pub fn finish_session(&mut self) {
        let mut done: Vec<SessionMarker> = self.session_marker.take().into_iter().collect();
        if let Some(recovery) = self.autosave_recovery.take() {
            let AutosaveRecovery { markers, copies, .. } = recovery;
            done.extend(markers.into_iter().filter(|marker| !copies.iter().any(|copy| written_by(copy, marker))));
        }

        for marker in done {
            retire(marker);
        }
    }

    /// The autosave copy at `path` was opened as an unsaved project, so it no longer needs offering
    pub(crate) fn answer_recovery(&mut self, path: &Path) {
        if let Some(recovery) = &mut self.autosave_recovery {
            recovery.copies.retain(|copy| Path::new(&copy.path) != path);
        }
    }
}

fn written_by(copy: &AutosaveCopy, marker: &SessionMarker) -> bool {
    copy.session.as_deref() == Some(marker.id())
}

fn retire(marker: SessionMarker) {
    if let Err(error) = marker.retire() {
        log::warn!("could not remove a session marker: {error}");
    }
}

impl AutosaveRecovery {
    /// The copies of `folder` that the runs of `markers` left newer than their projects; None when there are none to
    /// offer. A marker with nothing to offer is retired
    fn of(folder: &Path, markers: Vec<SessionMarker>) -> Option<Self> {
        if markers.is_empty() {
            return None;
        }

        // Unlisted markers are only let go, so a later start can try again
        let listed = copies(folder).map_err(|error| log::warn!("could not list the autosave copies: {error}")).ok()?;
        let offered: Vec<AutosaveCopy> = listed.into_iter().filter(|copy| copy.newer && markers.iter().any(|marker| written_by(copy, marker))).collect();
        let (kept, empty): (Vec<_>, Vec<_>) = markers.into_iter().partition(|marker| offered.iter().any(|copy| written_by(copy, marker)));
        for marker in empty {
            retire(marker);
        }

        (!offered.is_empty()).then_some(Self { markers: kept, copies: offered, closed: false, deleting: None, take_focus: true })
    }
}

/// Whether the copy at `index` is still the one listed: this run's autosave may have replaced it since
fn still_listed(copy: &AutosaveCopy) -> bool {
    let Some(folder) = Path::new(&copy.path).parent() else { return false };
    copies(folder).is_ok_and(|listed| listed.iter().any(|now| now.path == copy.path && now.session == copy.session))
}

pub(crate) fn show(app: &mut TextureCraftApp, ctx: &egui::Context) {
    let Some(recovery) = &mut app.autosave_recovery else { return };
    if recovery.closed || recovery.copies.is_empty() {
        return;
    }

    let take_focus = std::mem::take(&mut recovery.take_focus);
    let escape = ctx.input(|input| input.raw.events.iter().any(|event| matches!(event, egui::Event::Key { key: egui::Key::Escape, pressed: true, .. })));
    let escape = escape && app.ui.windows.unsaved.is_none() && !egui::Popup::is_any_open(ctx);
    let asking = recovery.deleting.is_some();
    let mut open = true;
    let mut not_now = false;
    let mut request = None;
    crate::windows::dialog(ctx, "autosave_recovery", tr("Recover Unsaved Work"), &mut open).default_width(DIALOG_WIDTH).show(ctx, |ui| {
        ui.label(tr("TextureCraft did not close normally. These autosave copies may hold work your saved projects lack."));
        ui.separator();
        egui::ScrollArea::vertical().max_height(LIST_HEIGHT).auto_shrink([false, true]).show(ui, |ui| {
            for (index, copy) in recovery.copies.iter().enumerate() {
                let deleting = recovery.deleting.as_deref() == Some(copy.path.as_str());
                row(ui, index, copy, deleting, take_focus && (index == 0 || deleting), &mut request);
                ui.separator();
            }
        });
        not_now = ui.button(tr("Not now")).clicked();
    });

    // Escape answers the delete question first, then closes the dialog
    if escape {
        if asking {
            request = Some(Request::Keep);
        } else {
            not_now = true;
        }
    }

    if let Some(request) = request {
        answer(app, request);
    } else if (not_now || !open)
        && let Some(recovery) = &mut app.autosave_recovery
    {
        recovery.closed = true;
    }
}

/// One copy and its buttons; `focus` moves the keyboard to its safest answer
fn row(ui: &mut Ui, index: usize, copy: &AutosaveCopy, deleting: bool, focus: bool, request: &mut Option<Request>) {
    let name = project_stem(&copy.name);
    ui.strong(name);
    ui.label(trf("Autosaved {time}", &[("time", &local_time(&copy.modified))]));
    match &copy.saved_project {
        Some(project) => ui.label(trf("Project: {path}", &[("path", project)])),
        None => ui.label(tr("Never saved")),
    };

    ui.horizontal_wrapped(|ui| {
        if deleting {
            ui.label(tr("Delete this copy? This cannot be undone."));
            if named_button(ui, egui::Button::new(tr("Delete copy")), tr("Delete copy"), name).clicked() {
                *request = Some(Request::Discard(index));
            }
            let keep = named_button(ui, egui::Button::new(tr("Cancel")), tr("Cancel"), name);
            if focus {
                keep.request_focus();
            }
            if keep.clicked() {
                *request = Some(Request::Keep);
            }
            return;
        }

        let recover = ui.add(primary_button(ui, tr("Recover")));
        name_button(&recover, tr("Recover"), name);
        if focus {
            recover.request_focus();
        }
        if recover.clicked() {
            *request = Some(Request::Recover(index));
        }
        if named_button(ui, egui::Button::new(tr("Show in folder")), tr("Show in folder"), name).clicked() {
            *request = Some(Request::Show(index));
        }
        if named_button(ui, egui::Button::new(tr("Discard")), tr("Discard"), name).clicked() {
            *request = Some(Request::AskToDiscard(index));
        }
    });
}

fn named_button(ui: &mut Ui, button: egui::Button<'_>, label: &str, copy: &str) -> egui::Response {
    let response = ui.add(button);
    name_button(&response, label, copy);
    response
}

/// Every row has the same buttons, so a screen reader hears which copy each acts on
fn name_button(response: &egui::Response, label: &str, copy: &str) {
    let name = format!("{label}: {copy}");
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
}

fn answer(app: &mut TextureCraftApp, request: Request) {
    let Some(recovery) = &mut app.autosave_recovery else { return };
    let index = match request {
        Request::Keep => {
            recovery.deleting = None;
            recovery.take_focus = true;
            return;
        }
        Request::Recover(index) | Request::Show(index) | Request::AskToDiscard(index) | Request::Discard(index) => index,
    };
    let Some(copy) = recovery.copies.get(index).cloned() else { return };

    if !still_listed(&copy) {
        app.answer_recovery(Path::new(&copy.path));
        app.toast(trf("{name} has changed since this list was made", &[("name", &project_stem(&copy.name))]), true);
        app.announce_latest_toast();
        return;
    }

    match request {
        Request::Recover(_) => crate::windows::open_path(app, &copy.path),
        Request::Show(_) => {
            let folder = Path::new(&copy.path).parent().map(Path::to_path_buf).unwrap_or_default();
            if let Err(error) = app.file_dialogs.show_folder(&folder) {
                app.toast(trf("Could not show {folder}: {error}", &[("folder", &folder.display()), ("error", &error)]), true);
                app.announce_latest_toast();
            }
        }
        Request::AskToDiscard(_) => {
            recovery.deleting = Some(copy.path);
            recovery.take_focus = true;
        }
        Request::Discard(_) => {
            if app.run("project.autosave.discard", json!({ "path": copy.path })).is_some() {
                app.answer_recovery(Path::new(&copy.path));
                if let Some(recovery) = &mut app.autosave_recovery {
                    recovery.deleting = None;
                    recovery.take_focus = true;
                }
            }
        }
        Request::Keep => {}
    }
}

/// The RFC 3339 time `modified` in local time, as written when it is not one
fn local_time(modified: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(modified)
        .map_or_else(|_| modified.to_owned(), |time| time.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
}
