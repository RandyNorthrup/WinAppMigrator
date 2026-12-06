//! Undoing an install, from its journal.
//!
//! The same code does three jobs: a rollback when an install fails or is cancelled, the same
//! rollback on the next run when an install never finished, and an uninstall. It goes through
//! what the journal says in reverse, and for each change it looks at how things are now,
//! because a journal entry is written before its change, so that change may never have
//! happened, or may have been undone by a run that was itself cut off. That makes running it
//! again always safe.
//!
//! **This runs elevated, on locations other programs may be able to write to.** What it acts
//! on comes only from the journal, and before each delete or restore it holds the folders on
//! the way there and checks that none of them has become a link.
//!
//! A rollback in the same run takes back everything the install wrote, whatever is in it: it
//! only just wrote it, and it may be what failed. An uninstall, or undoing an install that never
//! finished, can come long after, so it deletes a file only if it is still what the install
//! wrote. Either way, a registry value or environment variable that no longer holds what the
//! install wrote belongs to someone else now, and is left alone.
//!
//! Whoever can write to a folder can act between a check and what follows it, and can make what
//! follows it wait. So a delete or a restore is done with the way there pinned, in
//! [`pin_path_below_root`], which keeps it from becoming a link for as long as that takes. If
//! pinning finds a folder changing under it, nothing more is done under that root in this run,
//! because trying again and again is what a race needs.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tracing::{info, warn};
use winappmigrator_i18n::t;
use winreg::enums::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_READ, KEY_SET_VALUE, KEY_WRITE,
};
use winreg::{RegKey, RegValue};

use crate::errors::{Result, WinAppMigratorError};
use crate::file_discovery::{PinnedPath, hold_path_below_root, pin_path_below_root};
use crate::hashing::sha256_file;
use crate::journal::{
    Backup, Change, ItemKind, Journal, JournalLock, ReadJournal, STAGING_PREFIX, ServiceConfig,
    StoredValue, checked_install_folder, find_backup, forget_permissions_of, has_no_journal,
    install_folders, is_in_use, lock_journal, lock_state, put_permissions_back, read_journal,
    real_path,
};
use crate::models::{EnvironmentScope, FirewallRuleEntry, RegistryHive, UndoReport};
use crate::path_utils::{
    POWERSHELL_IMPORT_UTILITY, current_user_sid, escape_powershell_single, expand_env_vars,
    hidden_command, path_is_within, powershell_command, system_root, text_mentions_path,
};
use crate::privilege::{confirm_protected_folder, hold_folder, hold_real_folder, is_pin_file_name};
use crate::progress::{InstallMonitor, InstallPhase, InstallStep};
use crate::registry_target::{
    environment_location, registry_hive_name, remove_path_entries, service_image_path,
    stored_firewall_rules,
};
use crate::restore::{
    SC_EXE, StartAnswer, encode_utf16_nul, make_replaceable, register_task_script, run_checked,
    run_powershell_script, run_sc_start, sc_start_type, write_partial_copy, write_task_definition,
};
use crate::restore_policy::{ServiceAccount, existing_task_refusal, image_path_matches};
use crate::restore_policy::{
    firewall_fingerprint, firewall_identity, netsh_delete_rule_arguments,
    stored_firewall_rule_matches,
};
use crate::task_scan::live_task_xml;

const STOP_SERVICE_TIMEOUT: Duration = Duration::from_secs(30);
const STOP_SERVICE_POLL: Duration = Duration::from_millis(250);
const STOPPED_STATE: &str = "STOPPED";
const RUNNING_STATE_NUMBER: &str = "4";
const RUNNING_STATE: &str = "RUNNING";
const STOPPED_STATE_NUMBER: &str = "1";
/// What `sc.exe delete` says of one that has already been asked for and is waiting for a restart.
const SC_ALREADY_MARKED_FOR_DELETE: &str = "1072";
const SC_EMPTY_DEPENDENCIES: &str = "/";
const ERROR_DIR_NOT_EMPTY: i32 = 145;
const PIN_LINGER_TRIES: u32 = 10;
const PIN_LINGER_POLL: Duration = Duration::from_millis(50);
const TASK_FOLDER_NOT_EMPTY_EXIT: i32 = 3;
const SERVICE_KERNEL_DRIVER: u32 = 0x1;
const SERVICE_FILE_SYSTEM_DRIVER: u32 = 0x2;
const SERVICE_RECOGNIZER_DRIVER: u32 = 0x8;
/// How long, at about a second a try, the removal of an uninstaller's folder keeps trying
/// after the uninstaller has exited, for whatever is still looking at the file.
const SELF_REMOVAL_TRIES: u32 = 60;

/// How to treat what an install left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoMode {
    /// The install has just failed, so all of what it wrote goes.
    Rollback,
    /// An earlier install never finished. All of it goes, but this may be long after, so what
    /// has changed since is not its to remove.
    Recovery,
    /// The install finished, and what has changed since, or belongs to the user, stays.
    Uninstall { remove_user_data: bool },
}

/// What to do about a file, given how things stand. Kept pure so every case can be tested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileAction {
    Nothing,
    Delete,
    PutBackBackup,
    /// It has changed since, so it is not this install's to remove. What it replaced, if it is
    /// still kept, goes beside it.
    KeepChanged,
    /// User data or a license, which stay unless someone asks. What it replaced, if it is still
    /// kept and it has changed since, goes beside it.
    KeepByRequest,
}

struct FileFacts {
    /// There was a file at this path before the install, so it has a backup or had one.
    replaced: bool,
    /// The backup is still there. Once used it is gone, and that file is back in place.
    has_backup: bool,
    exists: bool,
    /// Whether what is there is what the install wrote, if that was asked.
    unchanged: Option<bool>,
}

fn file_action(mode: UndoMode, item: ItemKind, facts: &FileFacts) -> FileAction {
    let kept_by_request = matches!(
        mode,
        UndoMode::Uninstall {
            remove_user_data: false
        }
    ) && matches!(item, ItemKind::UserData | ItemKind::License);
    if kept_by_request {
        // What it replaced was someone's own, and nobody asked for that to go. It comes back unless
        // what is there has been changed since, and then both stay.
        return match (facts.exists, facts.has_backup) {
            (false, false) => FileAction::Nothing,
            (false, true) => FileAction::PutBackBackup,
            (true, true) if facts.unchanged == Some(true) => FileAction::PutBackBackup,
            (true, _) => FileAction::KeepByRequest,
        };
    }
    if facts.replaced && !facts.has_backup {
        return FileAction::Nothing;
    }
    let replace_or_delete = if facts.has_backup {
        FileAction::PutBackBackup
    } else {
        FileAction::Delete
    };
    if !facts.exists {
        return if facts.has_backup {
            FileAction::PutBackBackup
        } else {
            FileAction::Nothing
        };
    }
    match mode {
        UndoMode::Rollback => replace_or_delete,
        _ if facts.unchanged == Some(true) => replace_or_delete,
        // Someone asked for the app's settings, data and license to go. Using the app changes them,
        // so a change since is what they asked to remove, not a reason to keep it (issue #4).
        _ if removed_by_request(mode, item) => replace_or_delete,
        _ => FileAction::KeepChanged,
    }
}

/// True when this is an uninstall that was asked to take user data and licenses too, and this is one.
fn removed_by_request(mode: UndoMode, item: ItemKind) -> bool {
    matches!(
        mode,
        UndoMode::Uninstall {
            remove_user_data: true
        }
    ) && matches!(item, ItemKind::UserData | ItemKind::License)
}

/// What to do about a registry value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValueAction {
    /// It is as it was before, whether the write never happened or was already undone.
    Nothing,
    PutBack,
    /// It holds something the install did not write, which is someone else's to change.
    Keep,
}

/// `removed_by_request` says it is user data or a license that someone asked to remove, which goes
/// back to what it was even if it has changed since.
fn value_action(
    current: Option<&StoredValue>,
    written: &StoredValue,
    prior: Option<&StoredValue>,
    removed_by_request: bool,
) -> ValueAction {
    if current == Some(written) {
        ValueAction::PutBack
    } else if current == prior {
        ValueAction::Nothing
    } else if removed_by_request {
        ValueAction::PutBack
    } else {
        ValueAction::Keep
    }
}

/// What to do about a scheduled task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskAction {
    Nothing,
    Delete,
    PutBack,
    Keep,
}

/// `runs_only_the_app` says the task has nothing to run outside the install location.
fn task_action(
    live: Option<&str>,
    written: Option<&str>,
    prior: Option<&str>,
    runs_only_the_app: bool,
) -> TaskAction {
    let Some(live) = live else {
        return TaskAction::Nothing;
    };
    let same = |left: &str, right: &str| left.trim() == right.trim();
    let is_written = written.is_some_and(|written| same(written, live));
    if !is_written && prior.is_some_and(|prior| same(prior, live)) {
        return TaskAction::Nothing;
    }
    if written.is_some() && !is_written {
        return TaskAction::Keep;
    }
    // What the install registered is unknown if it was cut off right after doing so, or never
    // got that far, in which case this one is someone else's unless it runs what was installed.
    if written.is_none() && !runs_only_the_app {
        return TaskAction::Keep;
    }
    if prior.is_some() {
        TaskAction::PutBack
    } else {
        TaskAction::Delete
    }
}

/// Whether it is safe to go on to a path, having held what is on the way there.
enum Guard {
    /// Holding these until done.
    Held(Vec<fs::File>),
    /// The folder it was all under has gone, so what was in it has too.
    RootGone,
    /// The whole drive has gone, and may come back.
    DriveGone,
    /// The record of the folder it was all under could not be read.
    RootUnknown,
}

struct Undoer<'a> {
    folder: &'a Path,
    target_root: &'a Path,
    mode: UndoMode,
    user_sid: Option<&'a str>,
    roots: HashMap<String, String>,
    kept_folders: Vec<PathBuf>,
    damaged: bool,
    roots_left_unseen: HashSet<String>,
    /// Under these, a folder changed while it was being made safe to act in.
    roots_being_changed: HashSet<String>,
    /// What stays, as text, because it has changed since: a service's command, a task, a value.
    /// A file any of it names stays too, or it would be left calling for a file that is gone,
    /// from a folder others may be able to write to.
    kept_mentions: Vec<String>,
    report: UndoReport,
}

fn root_key(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

/// Undo what a journal records. Whatever goes wrong with one change is reported, and the
/// rest still happens, because there is no better state to stop in.
pub(crate) fn undo_journal(
    journal: &ReadJournal,
    mode: UndoMode,
    monitor: &InstallMonitor,
    phase: InstallPhase,
) -> UndoReport {
    let changes = journal.settled_changes();
    let mut undoer = undoer_for(journal, &changes, mode);
    if journal.damaged {
        // Said, and not held against it. It cannot get better by trying again, and it must
        // not stop every later install.
        undoer.kept(t!(
            "core-rollback-record-damaged",
            app_name = journal.header.app_name.as_str()
        ));
    }
    // The app's entry in Settings goes last and only if all else went, so that an uninstall
    // that could not finish can be run again from where it was started.
    let (entry_changes, other_changes): (Vec<&Change>, Vec<&Change>) = changes
        .iter()
        .partition(|change| change.is_uninstall_entry());
    let total = changes.len();
    let mut done = 0;
    for change in other_changes.into_iter().rev() {
        monitor.report(InstallStep::new(phase, done, total));
        undoer.undo(change);
        done += 1;
    }
    // An install that never finished is finished by the next install, not from Settings, and what
    // it wrote there must not be left for it to take for its own.
    let run_again_from_settings = matches!(mode, UndoMode::Uninstall { .. });
    if undoer.report.failed.is_empty()
        && !(undoer.report.waits_for_a_drive() && run_again_from_settings)
    {
        for change in entry_changes.into_iter().rev() {
            monitor.report(InstallStep::new(phase, done, total));
            undoer.undo(change);
            done += 1;
        }
    } else if !entry_changes.is_empty() {
        undoer
            .report
            .kept
            .push(t!("core-rollback-settings-entry-stays"));
    }
    monitor.report(InstallStep::new(phase, total, total));
    undoer.report
}

/// What to add to a record after undoing all of it that could be reached, if some could not. It
/// stays on record for that, and the rest must not be undone again when it is back.
fn what_is_left_of(report: &UndoReport, mode: UndoMode) -> Option<Change> {
    (report.failed.is_empty() && report.waits_for_a_drive()).then(|| Change::OnlyLeftOn {
        roots: report.drives_waited_for.clone(),
        keeps_entry: matches!(mode, UndoMode::Uninstall { .. }),
    })
}

fn undoer_for<'a>(journal: &'a ReadJournal, changes: &[Change], mode: UndoMode) -> Undoer<'a> {
    Undoer {
        folder: &journal.folder,
        target_root: &journal.header.target_root,
        mode,
        user_sid: journal.header.user_sid.as_deref(),
        roots: changes
            .iter()
            .filter_map(|change| match change {
                Change::Root { path, real } => Some((root_key(path), real.clone())),
                _ => None,
            })
            .collect(),
        kept_folders: Vec::new(),
        damaged: journal.damaged,
        roots_left_unseen: HashSet::new(),
        roots_being_changed: HashSet::new(),
        kept_mentions: Vec::new(),
        report: UndoReport::default(),
    }
}

impl Undoer<'_> {
    fn undone(&mut self, text: String) {
        info!(what = %text, "undone");
        self.report.undone.push(text);
    }

    fn kept(&mut self, text: String) {
        info!(what = %text, "left in place");
        self.report.kept.push(text);
    }

    fn failed(&mut self, text: String) {
        warn!(what = %text, "could not be undone");
        self.report.failed.push(text);
    }

    /// True when user data and license items stay.
    fn keeps(&self, item: ItemKind) -> bool {
        matches!(
            self.mode,
            UndoMode::Uninstall {
                remove_user_data: false
            }
        ) && matches!(item, ItemKind::UserData | ItemKind::License)
    }

    fn undo(&mut self, change: &Change) {
        match change {
            Change::Root { .. } | Change::FileWritten { .. } | Change::FileUndone { .. } => {}
            Change::TaskWritten { .. }
            | Change::PrerequisiteSkipped { .. }
            | Change::OnlyLeftOn { .. } => {}
            Change::FolderCreated { path, root, item } => self.undo_folder(path, root, *item),
            Change::File {
                path,
                root,
                item,
                backup,
                sha256,
                partial,
            } => self.undo_file(
                path,
                root,
                *item,
                *backup,
                sha256.as_deref(),
                partial.as_deref(),
            ),
            Change::RegistryKeyCreated { hive, key, item } => {
                self.undo_new_key(hive, key, *item);
            }
            Change::RegistryValue {
                hive,
                key,
                name,
                prior,
                written,
                item,
            } => {
                let setting = Setting::value(hive, key, name);
                // What it replaced was someone's own, and goes back as any other value does.
                if self.keeps(*item) && prior.is_none() {
                    self.kept(t!(
                        "core-rollback-value-kept-by-request",
                        name = setting.name.as_str()
                    ));
                    return;
                }
                let asked = removed_by_request(self.mode, *item);
                self.undo_value(hive, key, name, prior.as_ref(), written, &setting, asked);
            }
            Change::EnvironmentValue {
                scope,
                name,
                prior,
                written,
            } => {
                let (hive, key) = environment_location(scope);
                let setting = Setting::variable(scope, name);
                self.undo_value(&hive, key, name, prior.as_ref(), written, &setting, false);
            }
            Change::PathEntries {
                scope,
                name,
                added,
                prior,
                written,
            } => self.undo_path(scope, name, added, prior.as_ref(), written),
            Change::Service {
                name,
                driver,
                binary,
                arguments,
                prior,
            } => self.undo_service(name, *driver, binary, arguments.as_deref(), prior.as_ref()),
            Change::ServiceStopped { name } => self.undo_service_stop(name),
            Change::TaskFolderCreated { path } => self.undo_task_folder(path),
            Change::Task {
                task_path,
                task_name,
                prior_xml,
                written_xml,
            } => self.undo_task(
                task_path,
                task_name,
                prior_xml.as_deref(),
                written_xml.as_deref(),
            ),
            Change::FirewallRule {
                name,
                direction,
                program,
                protocol,
                local_ports,
                remote_ports,
                fingerprint,
            } => self.undo_firewall_rule(
                name,
                direction,
                program,
                (protocol.as_deref(), local_ports, remote_ports),
                fingerprint,
            ),
            Change::Prerequisite { name } => self
                .report
                .left_behind
                .push(t!("core-rollback-prerequisite-stays", name = name.as_str())),
        }
    }

    /// Hold the way to `path` and check nothing on it is a link. The folder it is under must
    /// still be where it was, which catches a link anywhere above that folder. Holding it
    /// keeps it and the folders above it from being renamed, and [`hold_path_below_root`] does
    /// the same for what is below. A folder that is not there means what was in it has gone,
    /// unless it is a whole drive that is not there, in which case it may come back.
    fn guard(&self, root: &Path, path: &Path) -> std::result::Result<Guard, String> {
        if self.roots_being_changed.contains(&root_key(root)) {
            return Err(t!(
                "core-rollback-reason-being-changed",
                folder = root.display().to_string()
            ));
        }
        let hold = match hold_folder(root) {
            Ok(hold) => hold,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(if drive_is_connected(root) {
                    Guard::RootGone
                } else {
                    Guard::DriveGone
                });
            }
            Err(error) => return Err(not_opened(root, &error)),
        };
        if self.damaged && !self.roots.contains_key(&root_key(root)) {
            return Ok(Guard::RootUnknown);
        }
        self.confirm_root_is_where_it_was(root)?;
        let mut holds = hold_path_below_root(root, path).map_err(|refusal| refusal.to_string())?;
        holds.push(hold);
        Ok(Guard::Held(holds))
    }

    fn confirm_root_is_where_it_was(&self, root: &Path) -> std::result::Result<(), String> {
        let expected = self.roots.get(&root_key(root)).ok_or_else(|| {
            t!(
                "core-rollback-reason-no-record",
                folder = root.display().to_string()
            )
        })?;
        let actual = real_path(root).map_err(|error| not_opened(root, &error))?;
        if actual.eq_ignore_ascii_case(expected) {
            return Ok(());
        }
        Err(t!(
            "core-rollback-reason-moved",
            folder = root.display().to_string(),
            actual = actual
        ))
    }

    /// Pin the way to `path` for what is about to be done there. With everything on the way
    /// held, the folder it is all under cannot move either, so that is asked last. [`Self::guard`]
    /// found no link here a moment ago, so one found now means someone is changing this as it
    /// runs, and it is not given another try.
    fn pin(&mut self, root: &Path, path: &Path) -> std::result::Result<PinnedPath, String> {
        let pinned = pin_path_below_root(root, path).map_err(|refusal| {
            if matches!(refusal, WinAppMigratorError::InvalidInput(_)) {
                self.roots_being_changed.insert(root_key(root));
            }
            refusal.to_string()
        })?;
        self.confirm_root_is_where_it_was(root)?;
        Ok(pinned)
    }

    /// Note what stays, as it would be read when it runs.
    fn note_kept_text(&mut self, text: &str) {
        self.kept_mentions
            .push(expand_env_vars(text).replace("&amp;", "&"));
    }

    /// Whether what stays still names this file.
    fn is_still_named(&self, path: &Path) -> bool {
        !matches!(self.mode, UndoMode::Rollback)
            && self
                .kept_mentions
                .iter()
                .any(|text| text_mentions_path(text, path, true))
    }

    /// Whether what is under `root` has to be left without looking at it. Said once for each
    /// folder, because it can be every file of an install.
    fn left_unseen(&mut self, guard: &Guard, root: &Path) -> bool {
        let text = match guard {
            Guard::DriveGone => {
                if !self
                    .report
                    .drives_waited_for
                    .iter()
                    .any(|left| left == root)
                {
                    self.report.drives_waited_for.push(root.to_path_buf());
                }
                t!(
                    "core-rollback-drive-not-connected",
                    folder = root.display().to_string()
                )
            }
            Guard::RootUnknown => t!(
                "core-rollback-record-part-unread",
                folder = root.display().to_string()
            ),
            Guard::RootGone | Guard::Held(_) => return false,
        };
        if self.roots_left_unseen.insert(root_key(root)) {
            self.kept(text);
        }
        true
    }

    fn undo_folder(&mut self, path: &Path, root: &Path, item: ItemKind) {
        let left = |reason: String| {
            t!(
                "core-rollback-folder-left",
                path = path.display().to_string(),
                reason = reason
            )
        };
        let guard = match self.guard(root, path) {
            Ok(guard) => guard,
            Err(reason) => {
                self.failed(left(reason));
                return;
            }
        };
        if self.left_unseen(&guard, root) || matches!(guard, Guard::RootGone) {
            return;
        }
        if matches!(fs::symlink_metadata(path), Err(error) if error.kind() == io::ErrorKind::NotFound)
        {
            return;
        }
        let pinned = match self.pin(root, path) {
            Ok(pinned) => pinned,
            Err(reason) => {
                self.failed(left(reason));
                return;
            }
        };
        let removed = remove_folder_if_nothing_real_is_in_it(path);
        drop(pinned);
        match removed {
            Ok(()) => self.undone(t!(
                "core-rollback-folder-removed",
                path = path.display().to_string()
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if error.raw_os_error() == Some(ERROR_DIR_NOT_EMPTY) => {
                // A folder this was the parent of has already said so.
                let already_said = self
                    .kept_folders
                    .iter()
                    .any(|kept| path_is_within(kept, path));
                self.kept_folders.push(path.to_path_buf());
                if !already_said && !self.keeps(item) {
                    self.kept(t!(
                        "core-rollback-folder-holds-others",
                        path = path.display().to_string()
                    ));
                }
            }
            Err(error) => self.failed(t!(
                "core-rollback-folder-not-removed",
                path = path.display().to_string(),
                error = error.to_string()
            )),
        }
    }

    fn undo_file(
        &mut self,
        path: &Path,
        root: &Path,
        item: ItemKind,
        backup: Option<u64>,
        sha256: Option<&str>,
        partial: Option<&Path>,
    ) {
        let found_backup = backup.and_then(|number| find_backup(self.folder, number));
        let left = |reason: String| {
            t!(
                "core-rollback-file-left",
                path = path.display().to_string(),
                reason = reason
            )
        };
        let guard = match self.guard(root, path) {
            Ok(guard) => guard,
            Err(reason) => {
                self.failed(left(reason));
                return;
            }
        };
        if self.left_unseen(&guard, root) {
            return;
        }
        let holds = match guard {
            Guard::Held(holds) => holds,
            _ => {
                if found_backup.is_some() {
                    self.kept(t!(
                        "core-rollback-file-folder-gone",
                        path = path.display().to_string()
                    ));
                }
                return;
            }
        };
        if let Some(partial) = partial.filter(|partial| fs::symlink_metadata(partial).is_ok()) {
            let removed = self.pin(root, partial).and_then(|_pinned| {
                remove_regular_file(partial).map_err(|error| error.to_string())
            });
            if let Err(error) = removed {
                self.failed(t!(
                    "core-rollback-partial-not-removed",
                    path = partial.display().to_string(),
                    error = error
                ));
            }
        }
        let exists = fs::symlink_metadata(path).is_ok();
        // What stays by request is only asked about if there is something for it to give way to.
        let wants_hash = exists
            && !matches!(self.mode, UndoMode::Rollback)
            && (!self.keeps(item) || found_backup.is_some());
        let unchanged = if wants_hash {
            match sha256.map(|expected| {
                sha256_file(path).map(|actual| actual.eq_ignore_ascii_case(expected))
            }) {
                Some(Ok(same)) => Some(same),
                // Only a shortcut has no hash until it is made. Without one in an install that
                // never finished, it stopped in the moment after, so this is the install's. In
                // one that did, there is nothing to say it is unchanged.
                None => Some(matches!(self.mode, UndoMode::Recovery)),
                // In use, which says nothing about whether it has changed.
                Some(Err(error)) => {
                    self.failed(t!(
                        "core-rollback-file-not-checked",
                        path = path.display().to_string(),
                        error = error.to_string()
                    ));
                    return;
                }
            }
        } else {
            None
        };
        let action = file_action(
            self.mode,
            item,
            &FileFacts {
                replaced: backup.is_some(),
                has_backup: found_backup.is_some(),
                exists,
                unchanged,
            },
        );
        if matches!(action, FileAction::Delete | FileAction::PutBackBackup)
            && self.is_still_named(path)
        {
            self.keep_with_what_it_replaced(
                root,
                path,
                found_backup.as_ref(),
                KeptBecause::StillUsed,
            );
            return;
        }
        match action {
            FileAction::Nothing => {}
            FileAction::Delete => {
                let pinned = match self.pin(root, path) {
                    Ok(pinned) => pinned,
                    Err(reason) => {
                        self.failed(left(reason));
                        return;
                    }
                };
                let deleted = make_replaceable(path).and_then(|()| {
                    fs::remove_file(path).map_err(|error| WinAppMigratorError::io(path, error))
                });
                drop(pinned);
                match deleted {
                    Ok(()) => self.undone(t!(
                        "core-rollback-file-removed",
                        path = path.display().to_string()
                    )),
                    Err(error) => self.failed(t!(
                        "core-rollback-file-not-removed",
                        path = path.display().to_string(),
                        error = error.to_string()
                    )),
                }
            }
            FileAction::PutBackBackup => {
                let pinned = match self.pin(root, path) {
                    Ok(pinned) => pinned,
                    Err(reason) => {
                        self.failed(left(reason));
                        return;
                    }
                };
                let put_back = found_backup
                    .as_ref()
                    .ok_or_else(|| {
                        WinAppMigratorError::InvalidInput(t!("core-rollback-backup-gone"))
                    })
                    .and_then(|found| put_back_backup(found, path));
                drop(pinned);
                match put_back {
                    Ok(()) => self.undone(t!(
                        "core-rollback-file-put-back",
                        path = path.display().to_string()
                    )),
                    Err(error) => self.failed(t!(
                        "core-rollback-file-not-put-back",
                        path = path.display().to_string(),
                        error = error.to_string()
                    )),
                }
            }
            FileAction::KeepChanged => {
                let why = KeptBecause::Changed;
                self.keep_with_what_it_replaced(root, path, found_backup.as_ref(), why);
            }
            FileAction::KeepByRequest => {
                let why = KeptBecause::NotAsked;
                self.keep_with_what_it_replaced(root, path, found_backup.as_ref(), why);
            }
        }
        drop(holds);
    }

    /// Leave a file where it is, and what it replaced beside it. What it replaced was someone's own,
    /// and once this install's record goes there is no other copy of it.
    fn keep_with_what_it_replaced(
        &mut self,
        root: &Path,
        path: &Path,
        replaced: Option<&Backup>,
        why: KeptBecause,
    ) {
        let shown = path.display().to_string();
        let Some(replaced) = replaced else {
            self.kept(t!(
                "core-rollback-file-stays",
                path = shown,
                why = why.as_arg()
            ));
            return;
        };
        let Some(beside) = free_name_beside(path) else {
            self.failed(t!(
                "core-rollback-file-stays-no-name-beside",
                path = shown,
                why = why.as_arg()
            ));
            return;
        };
        let placed = self
            .pin(root, path)
            .map_err(WinAppMigratorError::InvalidInput)
            .and_then(|pinned| {
                let placed = put_back_backup(replaced, &beside);
                drop(pinned);
                placed
            });
        match placed {
            Ok(()) => self.kept(t!(
                "core-rollback-file-stays-beside",
                path = shown,
                why = why.as_arg(),
                name = file_name_of(&beside)
            )),
            // This install's record stays while this is in it, so nothing is lost by stopping.
            Err(error) => self.failed(t!(
                "core-rollback-file-stays-not-beside",
                path = shown,
                why = why.as_arg(),
                error = error.to_string()
            )),
        }
    }

    /// Open a hive for a change made during the install. An install writes to the hive of
    /// whoever was signed in, which is not this one if someone else is undoing it, or if it was
    /// run as another administrator. Theirs is only there while they are signed in, and if they
    /// are not, what is in it stays, and this says so once `None` comes back. A record with no
    /// account on it is from whoever is running this.
    fn hive_root(&self, hive: &RegistryHive) -> io::Result<Option<RegKey>> {
        match (hive, self.user_sid) {
            (RegistryHive::LocalMachine, _) => Ok(Some(RegKey::predef(HKEY_LOCAL_MACHINE))),
            (RegistryHive::CurrentUser, None) => Ok(Some(RegKey::predef(HKEY_CURRENT_USER))),
            (RegistryHive::CurrentUser, Some(sid)) => {
                match RegKey::predef(HKEY_USERS).open_subkey_with_flags(sid, KEY_READ | KEY_WRITE) {
                    Ok(root) => Ok(Some(root)),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        Ok((current_user_sid() == Some(sid))
                            .then(|| RegKey::predef(HKEY_CURRENT_USER)))
                    }
                    Err(error) => Err(error),
                }
            }
        }
    }

    fn kept_for_another_account(&mut self, setting: &Setting) {
        self.kept(t!(
            "core-rollback-setting-other-account",
            kind = setting.kind,
            name = setting.name.as_str()
        ));
    }

    fn undo_new_key(&mut self, hive: &RegistryHive, key: &str, item: ItemKind) {
        let setting = Setting::key(hive, key);
        let label = setting.name.as_str();
        if self.keeps(item) {
            return;
        }
        let root = match self.hive_root(hive) {
            Ok(Some(root)) => root,
            Ok(None) => {
                self.kept_for_another_account(&setting);
                return;
            }
            Err(error) => {
                self.failed(setting.not_reached(&error));
                return;
            }
        };
        let info = match root.open_subkey(key).and_then(|opened| opened.query_info()) {
            Ok(info) => info,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(error) => {
                self.failed(setting.not_read(&error));
                return;
            }
        };
        if info.values > 0 || info.sub_keys > 0 {
            if item == ItemKind::Program {
                self.kept(t!("core-rollback-key-holds-others", name = label));
            }
            return;
        }
        match root.delete_subkey(key) {
            Ok(()) => self.undone(t!("core-rollback-key-removed", name = label)),
            Err(error) => self.failed(t!(
                "core-rollback-key-not-removed",
                name = label,
                error = error.to_string()
            )),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn undo_value(
        &mut self,
        hive: &RegistryHive,
        key: &str,
        name: &str,
        prior: Option<&StoredValue>,
        written: &StoredValue,
        setting: &Setting,
        removed_by_request: bool,
    ) {
        let root = match self.hive_root(hive) {
            Ok(Some(root)) => root,
            Ok(None) => {
                self.kept_for_another_account(setting);
                return;
            }
            Err(error) => {
                self.failed(setting.not_reached(&error));
                return;
            }
        };
        let handle = match root.open_subkey_with_flags(key, KEY_READ | KEY_SET_VALUE) {
            Ok(handle) => Some(handle),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                self.failed(setting.not_reached(&error));
                return;
            }
        };
        let current = match handle.as_ref().map(|handle| handle.get_raw_value(name)) {
            Some(Ok(value)) => Some(StoredValue::from_reg(&value)),
            None => None,
            Some(Err(error)) if error.kind() == io::ErrorKind::NotFound => None,
            // Not knowing is not the same as it not being there.
            Some(Err(error)) => {
                self.failed(setting.not_read(&error));
                return;
            }
        };
        match value_action(current.as_ref(), written, prior, removed_by_request) {
            ValueAction::Nothing => {}
            ValueAction::Keep => {
                if let Some(Ok(value)) = current.as_ref().map(StoredValue::to_reg) {
                    self.note_kept_text(&value.to_string());
                }
                self.kept(t!(
                    "core-rollback-setting-changed",
                    kind = setting.kind,
                    name = setting.name.as_str()
                ));
            }
            ValueAction::PutBack => {
                let Some(handle) = handle else {
                    return;
                };
                let result = match prior {
                    Some(prior) => match prior.to_reg() {
                        Ok(value) => handle.set_raw_value(name, &value),
                        Err(reason) => Err(io::Error::other(reason)),
                    },
                    None => handle.delete_value(name),
                };
                match result {
                    Ok(()) => self.undone(t!(
                        "core-rollback-setting-put-back",
                        kind = setting.kind,
                        name = setting.name.as_str()
                    )),
                    Err(error) => self.failed(t!(
                        "core-rollback-setting-not-put-back",
                        kind = setting.kind,
                        name = setting.name.as_str(),
                        error = error.to_string()
                    )),
                }
            }
        }
    }

    fn undo_path(
        &mut self,
        scope: &EnvironmentScope,
        name: &str,
        added: &[String],
        prior: Option<&StoredValue>,
        written: &StoredValue,
    ) {
        let setting = Setting::list(scope, name);
        let (hive, key) = environment_location(scope);
        let root = match self.hive_root(&hive) {
            Ok(Some(root)) => root,
            Ok(None) => {
                self.kept_for_another_account(&setting);
                return;
            }
            Err(error) => {
                self.failed(setting.not_reached(&error));
                return;
            }
        };
        let handle = match root.open_subkey_with_flags(key, KEY_READ | KEY_SET_VALUE) {
            Ok(handle) => handle,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(error) => {
                self.failed(setting.not_reached(&error));
                return;
            }
        };
        let current = match handle.get_raw_value(name) {
            Ok(value) => StoredValue::from_reg(&value),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(error) => {
                self.failed(setting.not_read(&error));
                return;
            }
        };
        // Exactly as written, so it can go back exactly as it was.
        if current == *written {
            self.undo_value(&hive, key, name, prior, written, &setting, false);
            return;
        }
        let current_value = match current.to_reg() {
            Ok(value) => value,
            Err(reason) => {
                self.failed(setting.not_read(&reason));
                return;
            }
        };
        let text = current_value.to_string();
        let remaining = remove_path_entries(&text, added);
        if remaining == text {
            return;
        }
        // It would not have been there at all without this install, or what was added since.
        let result = if remaining.is_empty() && prior.is_none() {
            handle.delete_value(name)
        } else {
            handle.set_raw_value(
                name,
                &RegValue {
                    bytes: Cow::Owned(encode_utf16_nul(&remaining)),
                    vtype: current_value.vtype,
                },
            )
        };
        match result {
            Ok(()) => self.undone(t!(
                "core-rollback-list-entries-removed",
                kind = setting.kind,
                name = setting.name.as_str()
            )),
            Err(error) => self.failed(t!(
                "core-rollback-list-entries-not-removed",
                kind = setting.kind,
                name = setting.name.as_str(),
                error = error.to_string()
            )),
        }
    }

    /// An install stopped a service to replace what it runs, and did not finish. By now what it runs
    /// is as it was, as this was the first thing it did, and it was running then. After an install
    /// that finished there is nothing of this to undo.
    fn undo_service_stop(&mut self, name: &str) {
        if matches!(self.mode, UndoMode::Uninstall { .. }) {
            return;
        }
        if let StartAnswer::Failed(reason) = run_sc_start(name) {
            self.kept(t!(
                "core-rollback-service-not-restarted",
                name = name,
                reason = reason.to_string()
            ));
        }
    }

    fn undo_service(
        &mut self,
        name: &str,
        driver: bool,
        binary: &Path,
        arguments: Option<&str>,
        prior: Option<&ServiceConfig>,
    ) {
        let kind = if driver { "driver" } else { "service" };
        let current = match service_image_path(name) {
            Ok(Some(current)) => current,
            Ok(None) => return,
            Err(error) => {
                self.failed(t!(
                    "core-rollback-service-not-read",
                    kind = kind,
                    name = name,
                    error = error.to_string()
                ));
                return;
            }
        };
        if !image_path_matches(&current, binary, arguments, system_root()) {
            if prior.is_none_or(|prior| prior.image_path != current) {
                self.note_kept_text(&current);
                self.kept(t!(
                    "core-rollback-service-changed",
                    kind = kind,
                    name = name
                ));
            }
            return;
        }
        // One that will not stop is still dealt with, in the way Windows allows: it is removed
        // when the PC restarts, or goes back to how it was when it next starts. There may be
        // nothing that makes it stop, so this must not be what keeps an uninstall from finishing.
        let was_running = match stop_service(name) {
            Ok(was_running) => was_running,
            Err(reason) => {
                self.kept(t!(
                    "core-rollback-service-not-stopped",
                    kind = kind,
                    name = name,
                    reason = reason
                ));
                false
            }
        };
        let failed_before = self.report.failed.len();
        match prior {
            Some(prior) => {
                self.restore_service(name, kind, driver, prior);
                if was_running {
                    self.kept(t!(
                        "core-rollback-service-stopped-for-this",
                        kind = kind,
                        name = name
                    ));
                }
            }
            None => self.delete_service(name, kind),
        }
        // Still set to run that, until this is tried again.
        if self.report.failed.len() > failed_before {
            self.note_kept_text(&current);
        }
    }

    fn delete_service(&mut self, name: &str, kind: &str) {
        let mut command = hidden_command(SC_EXE);
        command.args(["delete", name]);
        if let Err(warning) = run_checked(&mut command, "service_delete_failed", name)
            && !warning.message.contains(SC_ALREADY_MARKED_FOR_DELETE)
        {
            self.failed(t!(
                "core-rollback-service-not-removed",
                kind = kind,
                name = name,
                reason = warning.text().trim().to_owned()
            ));
            return;
        }
        if matches!(service_image_path(name), Ok(Some(_))) {
            self.kept(t!(
                "core-rollback-service-marked-for-removal",
                kind = kind,
                name = name
            ));
        } else {
            self.undone(t!(
                "core-rollback-service-removed",
                kind = kind,
                name = name
            ));
        }
    }

    fn restore_service(&mut self, name: &str, kind: &str, driver: bool, prior: &ServiceConfig) {
        let account = ServiceAccount::from_recorded(prior.object_name.as_deref(), name);
        let mut commands = vec![sc_restore_arguments(name, driver, prior, &account)];
        if !driver {
            commands.push(vec![
                "config".into(),
                name.into(),
                "depend=".into(),
                if prior.dependencies.is_empty() {
                    SC_EMPTY_DEPENDENCIES.into()
                } else {
                    prior.dependencies.join("/").into()
                },
            ]);
            commands.push(vec![
                "description".into(),
                name.into(),
                prior.description.as_deref().unwrap_or_default().into(),
            ]);
        }
        for arguments in commands {
            let mut command = hidden_command(SC_EXE);
            command.args(arguments);
            if let Err(warning) = run_checked(&mut command, "service_restore_failed", name) {
                self.failed(t!(
                    "core-rollback-service-not-restored",
                    kind = kind,
                    name = name,
                    reason = warning.text().trim().to_owned()
                ));
                return;
            }
        }
        self.undone(t!(
            "core-rollback-service-restored",
            kind = kind,
            name = name
        ));
        if let ServiceAccount::Custom(account) = account {
            self.kept(t!(
                "core-rollback-service-account-again",
                name = name,
                account = account
            ));
        }
    }

    /// Take out a rule this install added. One that says something else by now is someone's, unless
    /// the install failed just now, and a rule of the same name for anything else is not touched,
    /// nor one for another protocol or port.
    fn undo_firewall_rule(
        &mut self,
        name: &str,
        direction: &str,
        program: &Path,
        (protocol, local_ports, remote_ports): (Option<&str>, &[String], &[String]),
        fingerprint: &str,
    ) {
        let stored = match stored_firewall_rules() {
            Ok(stored) => stored,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => {
                self.failed(t!(
                    "core-rollback-firewall-not-read",
                    name = name,
                    error = error.to_string()
                ));
                return;
            }
        };
        let identity = firewall_identity(protocol, local_ports, remote_ports);
        let found: Vec<FirewallRuleEntry> = stored
            .iter()
            .filter(|rule| stored_firewall_rule_matches(rule, name, direction, program))
            .filter_map(|rule| crate::integration_scan::parse_firewall_rule(rule))
            .filter(|rule| {
                firewall_identity(
                    rule.protocol.as_deref(),
                    &rule.local_ports,
                    &rule.remote_ports,
                ) == identity
            })
            .collect();
        if found.is_empty() {
            let another_like_it = stored
                .iter()
                .any(|rule| stored_firewall_rule_matches(rule, name, direction, program));
            if another_like_it {
                self.note_kept_text(&program.display().to_string());
                self.kept(t!("core-rollback-firewall-says-otherwise", name = name));
            }
            return;
        }
        let as_it_was = found
            .iter()
            .any(|rule| firewall_fingerprint(rule) == fingerprint);
        if !as_it_was && !matches!(self.mode, UndoMode::Rollback) {
            self.note_kept_text(&program.display().to_string());
            self.kept(t!("core-rollback-firewall-changed", name = name));
            return;
        }
        let deleted = hidden_command("netsh.exe")
            .args(netsh_delete_rule_arguments(
                name,
                direction,
                program,
                protocol,
                local_ports,
                remote_ports,
            ))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let not_removed = |error: String| {
            t!(
                "core-rollback-firewall-not-removed",
                name = name,
                error = error
            )
        };
        match deleted {
            Ok(status) if status.success() => {
                self.undone(t!("core-rollback-firewall-removed", name = name));
            }
            Ok(status) => self.failed(not_removed(status.to_string())),
            Err(error) => self.failed(not_removed(error.to_string())),
        }
    }

    fn undo_task_folder(&mut self, path: &str) {
        let script = delete_empty_task_folder_script(path);
        let output = powershell_command(&script).output();
        let not_removed = |error: String| {
            t!(
                "core-rollback-task-folder-not-removed",
                path = path,
                error = error
            )
        };
        match output {
            Ok(output) if output.status.success() => {}
            Ok(output) if output.status.code() == Some(TASK_FOLDER_NOT_EMPTY_EXIT) => {
                self.kept(t!("core-rollback-task-folder-holds-others", path = path));
            }
            Ok(output) => self.failed(not_removed(
                String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            )),
            Err(error) => self.failed(not_removed(error.to_string())),
        }
    }

    fn undo_task(
        &mut self,
        task_path: &str,
        task_name: &str,
        prior: Option<&str>,
        written: Option<&str>,
    ) {
        let label = format!("{task_path}{task_name}");
        let label = label.as_str();
        let live = match live_task_xml(task_path, task_name) {
            Ok(live) => live,
            Err(error) => {
                self.failed(t!(
                    "core-rollback-task-not-read",
                    name = label,
                    error = error.to_string()
                ));
                return;
            }
        };
        let runs_only_the_app = live
            .as_deref()
            .is_some_and(|xml| existing_task_refusal(xml, self.target_root).is_none());
        match task_action(live.as_deref(), written, prior, runs_only_the_app) {
            TaskAction::Nothing => {}
            TaskAction::Keep => {
                if let Some(xml) = live.as_deref() {
                    // A path in a task's definition is followed by the tag that ends it.
                    self.note_kept_text(&xml.replace('<', "\""));
                }
                self.kept(t!("core-rollback-task-changed", name = label));
            }
            TaskAction::Delete => {
                match run_powershell_script(&unregister_task_script(task_path, task_name)) {
                    Ok(()) => self.undone(t!("core-rollback-task-removed", name = label)),
                    Err(warning) => self.failed(t!(
                        "core-rollback-task-not-removed",
                        name = label,
                        reason = warning.text().trim().to_owned()
                    )),
                }
            }
            TaskAction::PutBack => {
                let Some(xml) = prior else {
                    return;
                };
                let result = write_task_definition(self.folder, xml)
                    .map_err(|error| error.to_string())
                    .and_then(|xml_path| {
                        let registered = run_powershell_script(&register_task_script(
                            &xml_path, task_path, task_name, true,
                        ));
                        let _ = fs::remove_file(&xml_path);
                        registered.map_err(|warning| warning.text())
                    });
                match result {
                    Ok(()) => self.undone(t!("core-rollback-task-put-back", name = label)),
                    Err(reason) => self.failed(t!(
                        "core-rollback-task-not-put-back",
                        name = label,
                        reason = reason.trim().to_owned()
                    )),
                }
            }
        }
    }
}

/// Whether the drive a path is on is there at all.
fn drive_is_connected(path: &Path) -> bool {
    path.components()
        .next()
        .is_some_and(|drive| Path::new(&format!("{}\\", drive.as_os_str().display())).exists())
}

fn not_opened(folder: &Path, error: &dyn std::fmt::Display) -> String {
    t!(
        "core-rollback-reason-not-opened",
        folder = folder.display().to_string(),
        error = error.to_string()
    )
}

/// A key or value in the registry that is being put back, as a sentence about it names it. Each kind
/// is its own wording, so a language can say each its own way.
struct Setting {
    /// What the messages choose their words by: `key`, `value`, `user-variable`, `machine-variable`,
    /// `user-list`, or `machine-list`.
    kind: &'static str,
    /// A key's or value's place in the registry, or a variable's name.
    name: String,
}

impl Setting {
    fn key(hive: &RegistryHive, key: &str) -> Self {
        Self {
            kind: "key",
            name: format!("{}\\{key}", registry_hive_name(hive)),
        }
    }

    fn value(hive: &RegistryHive, key: &str, name: &str) -> Self {
        let name = if name.is_empty() {
            t!("core-registry-default-value-name")
        } else {
            name.to_owned()
        };
        Self {
            kind: "value",
            name: format!("{}\\{key}\\{name}", registry_hive_name(hive)),
        }
    }

    fn variable(scope: &EnvironmentScope, name: &str) -> Self {
        Self {
            kind: match scope {
                EnvironmentScope::User => "user-variable",
                EnvironmentScope::Machine => "machine-variable",
            },
            name: name.to_owned(),
        }
    }

    /// A variable that is a list of folders, such as `Path`, which an install adds to.
    fn list(scope: &EnvironmentScope, name: &str) -> Self {
        Self {
            kind: match scope {
                EnvironmentScope::User => "user-list",
                EnvironmentScope::Machine => "machine-list",
            },
            name: name.to_owned(),
        }
    }

    fn not_reached(&self, error: &dyn std::fmt::Display) -> String {
        t!(
            "core-rollback-setting-not-reached",
            kind = self.kind,
            name = self.name.as_str(),
            error = error.to_string()
        )
    }

    fn not_read(&self, error: &dyn std::fmt::Display) -> String {
        t!(
            "core-rollback-setting-not-read",
            kind = self.kind,
            name = self.name.as_str(),
            error = error.to_string()
        )
    }
}

/// Why a file stays, as the messages that say so choose their words by.
#[derive(Debug, Clone, Copy)]
enum KeptBecause {
    /// Something that stays still names it.
    StillUsed,
    Changed,
    /// User data or a license, and nobody asked for it to go.
    NotAsked,
}

impl KeptBecause {
    fn as_arg(self) -> &'static str {
        match self {
            Self::StillUsed => "still-used",
            Self::Changed => "changed",
            Self::NotAsked => "not-asked",
        }
    }
}

/// What a file an install replaced is called when the file that replaced it stays.
const REPLACED_FILE_SUFFIX: &str = "before-install";
/// A folder with this many of them has more to say than a number could.
const MOST_REPLACED_FILE_NAMES: u32 = 1000;

/// A name beside `path` that nothing has yet, which says what the file is. `None` if a folder has
/// so many that it does not have one, and then the record keeps the file.
fn free_name_beside(path: &Path) -> Option<PathBuf> {
    let name = file_name_of(path);
    let first = path.with_file_name(format!("{name}.{REPLACED_FILE_SUFFIX}"));
    std::iter::once(first)
        .chain(
            (2..=MOST_REPLACED_FILE_NAMES).map(|number| {
                path.with_file_name(format!("{name}.{REPLACED_FILE_SUFFIX}-{number}"))
            }),
        )
        .find(|candidate| {
            // A name that cannot be looked at may well be taken.
            fs::symlink_metadata(candidate)
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        })
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

/// Put a backup back at `path`, whatever is there now. Going through a rename means a link
/// at `path` is replaced and never followed. A moved backup is the original file. A copied
/// one has to be copied beside its destination so it gets that folder's permissions, not
/// those of the admin-only folder it was in.
/// The caller has pinned the way there.
pub(crate) fn put_back_backup(backup: &Backup, path: &Path) -> Result<()> {
    let parent = path.parent().ok_or_else(|| {
        WinAppMigratorError::InvalidInput(t!(
            "core-rollback-no-parent-folder",
            path = path.display().to_string()
        ))
    })?;
    make_replaceable(path)?;
    match backup {
        Backup::Moved(from) => {
            fs::rename(from, path).map_err(|error| WinAppMigratorError::io(path, error))
        }
        Backup::Copied(from) => {
            // Under one name for each backup, so a run that was cut off leaves nothing behind
            // once this runs again.
            let partial = parent.join(format!(
                ".wam-putback-{}.partial",
                from.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ));
            remove_regular_file(&partial)?;
            let copied = write_partial_copy(from, &partial, false)
                .and_then(|()| {
                    put_permissions_back(from, &partial)
                        .map_err(|error| WinAppMigratorError::io(path, error))
                })
                .and_then(|()| {
                    fs::rename(&partial, path).map_err(|error| WinAppMigratorError::io(path, error))
                });
            if copied.is_err() {
                let _ = fs::remove_file(&partial);
                return copied;
            }
            // Last, as a backup that could not be removed is used again, and needs these.
            make_replaceable(from)?;
            fs::remove_file(from).map_err(|error| WinAppMigratorError::io(from, error))?;
            forget_permissions_of(from);
            Ok(())
        }
    }
}

/// Remove a folder that has nothing in it but what pinning it may have left, which can linger
/// for a moment if something else had it open, or for good after a power cut.
fn remove_folder_if_nothing_real_is_in_it(path: &Path) -> io::Result<()> {
    for _ in 0..PIN_LINGER_TRIES {
        match fs::remove_dir(path) {
            Err(error) if error.raw_os_error() == Some(ERROR_DIR_NOT_EMPTY) => {
                let Ok(hold) = hold_real_folder(path) else {
                    return Err(error);
                };
                let pins: Vec<PathBuf> = fs::read_dir(path)?
                    .flatten()
                    .map(|entry| entry.path())
                    .collect();
                let only_pins = pins.iter().all(|file| {
                    file.file_name()
                        .is_some_and(|name| is_pin_file_name(&name.to_string_lossy()))
                });
                if !only_pins {
                    return Err(error);
                }
                for pin in pins {
                    let _ = fs::remove_file(pin);
                }
                drop(hold);
                std::thread::sleep(PIN_LINGER_POLL);
            }
            done => return done,
        }
    }
    fs::remove_dir(path)
}

/// Remove a partial file an install was writing, if it is there and is a file. A link is
/// removed, not followed.
fn remove_regular_file(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => {
            make_replaceable(path)?;
            fs::remove_file(path).map_err(|error| WinAppMigratorError::io(path, error))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(WinAppMigratorError::io(path, error)),
    }
}

/// Whether `sc.exe query` says a service has stopped.
pub(crate) fn query_shows_stopped(output: &str) -> bool {
    query_shows_state(output, STOPPED_STATE_NUMBER, STOPPED_STATE)
}

/// Whether `sc.exe query` says a service is running.
pub(crate) fn query_shows_running(output: &str) -> bool {
    query_shows_state(output, RUNNING_STATE_NUMBER, RUNNING_STATE)
}

/// Whether `sc.exe query` says a service is in a state. The state's name and number are not
/// translated, though what labels them is, and what comes before them can be its name.
fn query_shows_state(output: &str, number: &str, state: &str) -> bool {
    let after_the_name = output
        .lines()
        .skip_while(|line| line.trim().is_empty())
        .skip(1);
    after_the_name.into_iter().any(|line| {
        let mut words = line
            .split_once(':')
            .map_or("", |(_, value)| value)
            .split_whitespace();
        words.next() == Some(number) && words.next() == Some(state)
    })
}

/// Stop a service if it is running, and say whether it was.
pub(crate) fn service_is_running(name: &str) -> bool {
    hidden_command(SC_EXE)
        .args(["query", name])
        .output()
        .is_ok_and(|output| {
            output.status.success()
                && !query_shows_stopped(&String::from_utf8_lossy(&output.stdout))
        })
}

pub(crate) fn stop_service(name: &str) -> std::result::Result<bool, String> {
    let is_stopped = || {
        hidden_command(SC_EXE)
            .args(["query", name])
            .output()
            .map(|output| {
                !output.status.success()
                    || query_shows_stopped(&String::from_utf8_lossy(&output.stdout))
            })
            .map_err(|error| error.to_string())
    };
    if is_stopped()? {
        return Ok(false);
    }
    let _ = hidden_command(SC_EXE).args(["stop", name]).output();
    let started = Instant::now();
    while started.elapsed() < STOP_SERVICE_TIMEOUT {
        if is_stopped()? {
            return Ok(true);
        }
        std::thread::sleep(STOP_SERVICE_POLL);
    }
    Err(t!("core-rollback-reason-did-not-stop"))
}

/// The `sc.exe config` arguments that set a service back as it was. A custom account's
/// password is not kept anywhere, so that account cannot be asked for without one.
fn sc_restore_arguments(
    name: &str,
    driver: bool,
    prior: &ServiceConfig,
    account: &ServiceAccount,
) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = vec![
        "config".into(),
        name.into(),
        "binPath=".into(),
        prior.image_path.as_str().into(),
    ];
    if let Some(start) = prior
        .start
        .and_then(|start| start_argument(start, prior.delayed))
    {
        arguments.extend(["start=".into(), start.into()]);
    }
    if let Some(display_name) = prior.display_name.as_deref() {
        arguments.extend(["DisplayName=".into(), display_name.into()]);
    }
    if driver {
        if let Some(kind) = prior.service_type.and_then(driver_type_argument) {
            arguments.extend(["type=".into(), kind.into()]);
        }
    } else if !matches!(
        account,
        ServiceAccount::Custom(_) | ServiceAccount::Unspecified
    ) && let Some(object_name) = account.sc_object_name()
    {
        arguments.extend(["obj=".into(), object_name.into()]);
        if account.sc_takes_empty_password() {
            arguments.extend(["password=".into(), "".into()]);
        }
    }
    arguments
}

fn start_argument(start: u32, delayed: bool) -> Option<&'static str> {
    let label = match (start, delayed) {
        (0, _) => "boot",
        (1, _) => "system",
        (2, true) => crate::service_scan::DELAYED_AUTOMATIC_START_LABEL,
        (2, false) => "automatic",
        (3, _) => "manual",
        (4, _) => "disabled",
        _ => return None,
    };
    sc_start_type(label)
}

fn driver_type_argument(service_type: u32) -> Option<&'static str> {
    if service_type & SERVICE_KERNEL_DRIVER != 0 {
        Some("kernel")
    } else if service_type & SERVICE_FILE_SYSTEM_DRIVER != 0 {
        Some("filesys")
    } else if service_type & SERVICE_RECOGNIZER_DRIVER != 0 {
        Some("rec")
    } else {
        None
    }
}

fn unregister_task_script(task_path: &str, task_name: &str) -> String {
    format!(
        "{}Unregister-ScheduledTask -TaskName '{}' -TaskPath '{}' -Confirm:$false",
        crate::path_utils::POWERSHELL_IMPORT_TASKS,
        escape_powershell_single(task_name),
        escape_powershell_single(task_path),
    )
}

/// Remove a task folder if nothing is left in it. Windows makes one as needed and never takes
/// it away. Already gone is fine.
fn delete_empty_task_folder_script(path: &str) -> String {
    let path = escape_powershell_single(path);
    format!(
        "{POWERSHELL_IMPORT_UTILITY}$s = New-Object -ComObject Schedule.Service; $s.Connect(); \
         try {{ $f = $s.GetFolder('{path}') }} catch {{ exit 0 }}; \
         if ($f.GetTasks(1).Count -gt 0 -or $f.GetFolders(0).Count -gt 0) {{ exit {TASK_FOLDER_NOT_EMPTY_EXIT} }}; \
         $s.GetFolder('\\').DeleteFolder('{path}', 0)"
    )
}

/// Put everything back after an install that failed or was cancelled, and if all of it went
/// back, remove the journal. If not, it stays, so that the next run tries again.
pub(crate) fn roll_back(mut journal: Journal, monitor: &InstallMonitor) -> UndoReport {
    let read = match journal.read_back() {
        Ok(read) => read,
        Err(error) => {
            return UndoReport {
                failed: vec![t!(
                    "core-rollback-record-unreadable",
                    error = error.to_string()
                )],
                ..UndoReport::default()
            };
        }
    };
    let report = undo_journal(
        &read,
        UndoMode::Rollback,
        monitor,
        InstallPhase::RollingBack,
    );
    if let Some(left) = what_is_left_of(&report, UndoMode::Rollback)
        && let Err(error) = journal.note(left)
    {
        warn!(%error, "could not record what is left of a rollback");
    }
    journal.close();
    if report.failed.is_empty() && !report.waits_for_a_drive() {
        remove_install_folder(&read.folder);
    }
    report
}

fn remove_install_folder(folder: &Path) {
    if let Err(error) = fs::remove_dir_all(folder) {
        warn!(folder = %folder.display(), %error, "could not remove an install's record");
    }
}

/// What came of undoing an install that never finished.
pub struct RecoveredInstall {
    pub app_name: String,
    pub report: UndoReport,
}

/// What came of looking for installs that never finished.
pub(crate) struct Recovery {
    pub recovered: Vec<RecoveredInstall>,
    /// Records that were left alone, because their folders could be changed by others.
    pub not_trusted: Vec<PathBuf>,
}

/// The apps with an install that never finished, which the next install will undo. This only
/// reads, and what it reads is only ever repeated, so it is not checked as what is undone is.
/// A journal in use belongs to an installer that is still running.
pub fn interrupted_installs(state_root: &Path) -> Vec<String> {
    let Ok(folders) = install_folders(state_root) else {
        return Vec::new();
    };
    folders
        .iter()
        .filter_map(|folder| read_journal(folder).ok())
        .filter(|journal| !journal.committed && !journal_is_in_use(&journal.folder))
        .map(|journal| journal.header.app_name)
        .collect()
}

fn journal_is_in_use(folder: &Path) -> bool {
    lock_journal(folder)
        .err()
        .is_some_and(|error| is_in_use(&error))
}

/// Undo every install that never finished, newest first, since one may have been installed
/// over another. If any cannot be fully undone it stays on record and this fails, because
/// the next install over the top could not be told from it. The state folders have already
/// been checked, and each record is checked before anything it says is done.
pub(crate) fn recover_interrupted_installs(
    state_root: &Path,
    monitor: &InstallMonitor,
) -> Result<Recovery> {
    let mut interrupted: Vec<(JournalLock, ReadJournal)> = Vec::new();
    let mut not_trusted = Vec::new();
    for folder in install_folders(state_root)? {
        if has_no_journal(&folder) {
            // What is left when an uninstaller could not remove its own file. Fails
            // harmlessly if one is still running.
            let _ = fs::remove_dir_all(&folder);
            continue;
        }
        let lock = match lock_journal(&folder) {
            Ok(lock) => lock,
            Err(error) if is_in_use(&error) => continue,
            Err(error) => return Err(WinAppMigratorError::io(&folder, error)),
        };
        match read_journal(&folder) {
            Ok(journal) if journal.committed => {}
            Ok(journal) => {
                // What this says would be done elevated. A folder of the right name only counts
                // if it was made the way an install's is.
                if let Err(error) = confirm_protected_folder(&folder) {
                    warn!(folder = %folder.display(), %error, "skipping a record that cannot be trusted");
                    not_trusted.push(folder);
                    continue;
                }
                interrupted.push((lock, journal));
            }
            Err(error) => {
                warn!(folder = %folder.display(), %error, "skipping a record that cannot be read");
            }
        }
    }
    interrupted.sort_by(|left, right| {
        right
            .1
            .header
            .started_at_utc
            .cmp(&left.1.header.started_at_utc)
    });
    let mut recovered = Vec::new();
    let mut stuck = Vec::new();
    for (mut lock, journal) in interrupted {
        info!(id = %journal.header.id, app = %journal.header.app_name, "undoing an install that never finished");
        let report = undo_journal(
            &journal,
            UndoMode::Recovery,
            monitor,
            InstallPhase::RecoveringEarlierInstall,
        );
        remove_staging_left_behind(&journal);
        if !report.failed.is_empty() {
            stuck.push(t!(
                "core-rollback-earlier-install-stuck",
                app_name = journal.header.app_name.as_str(),
                failures = report.failed.join(" "),
                folder = journal.folder.display().to_string()
            ));
        } else if let Some(left) = what_is_left_of(&report, UndoMode::Recovery) {
            // Waiting for a drive stops nothing else, and what is there is looked at when it is
            // back. Only that stays on record.
            if let Err(error) = lock.note(left) {
                warn!(folder = %journal.folder.display(), %error, "could not record what is left of an install");
            }
        } else {
            drop(lock);
            remove_install_folder(&journal.folder);
        }
        recovered.push(RecoveredInstall {
            app_name: journal.header.app_name.clone(),
            report,
        });
    }
    if !stuck.is_empty() {
        return Err(WinAppMigratorError::InvalidInput(t!(
            "core-rollback-earlier-installs-not-undone",
            details = stuck.join(" ")
        )));
    }
    Ok(Recovery {
        recovered,
        not_trusted,
    })
}

/// A killed installer also leaves the folder it unpacked into, wherever that was.
fn remove_staging_left_behind(journal: &ReadJournal) {
    let Some(staging) = journal.header.staging.as_deref() else {
        return;
    };
    let is_staging = staging
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(STAGING_PREFIX));
    if is_staging && hold_real_folder(staging).is_ok() {
        // Dropped straight away: it was only asked whether this is a real folder. Removing
        // a folder never follows a link inside it.
        let _ = fs::remove_dir_all(staging);
    }
}

/// An install on record, opened to be uninstalled: checked, and locked so that nothing else
/// can write to or undo it meanwhile.
pub struct OpenInstall {
    journal: ReadJournal,
    lock: JournalLock,
    state_root: PathBuf,
}

/// Open an install by id, only from the state root. A failure means nothing should be done.
pub fn open_install(state_root: &Path, id: &str) -> Result<OpenInstall> {
    let folder = checked_install_folder(state_root, id)?;
    let lock = lock_journal(&folder).map_err(|error| {
        if is_in_use(&error) {
            WinAppMigratorError::InvalidInput(t!("core-rollback-install-busy"))
        } else {
            WinAppMigratorError::io(&folder, error)
        }
    })?;
    let journal = read_journal(&folder)?;
    Ok(OpenInstall {
        journal,
        lock,
        state_root: state_root.to_path_buf(),
    })
}

/// What came of an uninstall.
#[derive(Debug, Clone, Default)]
pub struct UninstallOutcome {
    pub report: UndoReport,
    /// Everything went, and the install's own record is being removed.
    pub finished: bool,
    /// The program running this is in this folder, and it is all that is left there. A
    /// running program cannot delete its own file, so this goes when it exits: see
    /// [`schedule_removal_of_running_uninstaller`].
    pub remove_after_exit: Option<PathBuf>,
}

impl OpenInstall {
    pub fn summary(&self) -> crate::journal::InstallSummary {
        self.journal.summary()
    }

    /// Undo this install. If all of it went, the record goes too.
    pub fn uninstall(self, remove_user_data: bool, monitor: &InstallMonitor) -> UninstallOutcome {
        let Self {
            journal,
            mut lock,
            state_root,
        } = self;
        let _busy = match lock_state(&state_root) {
            Ok(busy) => busy,
            Err(error) => {
                return UninstallOutcome {
                    report: UndoReport {
                        failed: vec![t!(
                            "core-rollback-nothing-undone",
                            error = error.to_string()
                        )],
                        ..UndoReport::default()
                    },
                    ..UninstallOutcome::default()
                };
            }
        };
        let mode = if journal.committed {
            UndoMode::Uninstall { remove_user_data }
        } else {
            UndoMode::Recovery
        };
        info!(id = %journal.header.id, app = %journal.header.app_name, "uninstalling");
        let report = undo_journal(&journal, mode, monitor, InstallPhase::Uninstalling);
        remove_staging_left_behind(&journal);
        let finished = report.failed.is_empty() && !report.waits_for_a_drive();
        if let Some(left) = what_is_left_of(&report, mode)
            && let Err(error) = lock.note(left)
        {
            warn!(%error, "could not record what is left of an uninstall");
        }
        drop(lock);
        let remove_after_exit = if finished {
            remove_record_of_install(&journal.folder)
        } else {
            None
        };
        UninstallOutcome {
            report,
            finished,
            remove_after_exit,
        }
    }
}

/// Remove an install's folder. If the program doing this is running from it, it cannot delete
/// its own file while it runs, so that and the folder are left, and the folder is returned.
fn remove_record_of_install(folder: &Path) -> Option<PathBuf> {
    let running = std::env::current_exe()
        .ok()
        .filter(|exe| path_is_within(exe, folder));
    let Some(running) = running else {
        remove_install_folder(folder);
        return None;
    };
    let entries = fs::read_dir(folder).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if crate::restore_policy::paths_equal(&path, &running) {
            continue;
        }
        let is_real_dir = fs::symlink_metadata(&path)
            .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink());
        let removed = if is_real_dir {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        if let Err(error) = removed {
            warn!(file = %path.display(), %error, "could not remove part of an install's record");
        }
    }
    Some(folder.to_path_buf())
}

/// The command line that removes an uninstaller's folder once it has exited. It stays on the
/// command line, so it runs nothing from any folder but Windows' own, and `/D` keeps `cmd.exe`
/// from also running the `AutoRun` command in `HKEY_CURRENT_USER`, which is the signed-in
/// user's to set and would otherwise run elevated. The waiting is done by `ping`, by its full
/// path, since this runs before any `PATH` could be trusted. The brackets matter: without them
/// `cmd.exe` takes all that follows an `if` to be part of it. `None` if the path holds what
/// would change the meaning of that line, which only an unusual `ProgramData` could.
fn self_removal_command_line(folder: &Path, windows_dir: &Path) -> Option<String> {
    let folder = folder.to_string_lossy();
    let ping = windows_dir.join("System32").join("ping.exe");
    let ping = ping.to_string_lossy();
    if [folder.as_ref(), ping.as_ref()]
        .iter()
        .any(|text| text.contains(['%', '!', '"', '^', '&', '|', '<', '>', '\n', '\r', '\0']))
    {
        return None;
    }
    Some(format!(
        "/D /V:OFF /E:ON /S /C \"for /L %i in (1,1,{SELF_REMOVAL_TRIES}) do @(rd /s /q \"{folder}\" 2>nul & \
         if exist \"{folder}\" (\"{ping}\" -n 2 127.0.0.1 >nul) else (exit /b 0))\""
    ))
}

/// Have `cmd.exe` from the Windows folder remove `folder` once this process has exited. This
/// is the one thing that outlives an uninstaller, and it runs from its own folder, on a path
/// only administrators can write to. If it cannot, the next install sweeps the folder away.
pub fn schedule_removal_of_running_uninstaller(folder: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;

    let Some(command_line) = self_removal_command_line(folder, system_root()) else {
        return Err(io::Error::other(format!(
            "{} cannot be put on a command line safely",
            folder.display()
        )));
    };
    let mut command: Command = hidden_command("cmd");
    command
        .raw_arg(command_line)
        .current_dir(system_root().join("System32"))
        // Nothing inherited, or whoever is reading this program's output would wait for it.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.spawn().map(drop)
}

/// A summary of a report for the log and for automation.
pub fn report_lines(report: &UndoReport) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(t!(
        "core-rollback-count-undone",
        count = report.undone.len()
    ));
    lines.push(t!(
        "core-rollback-count-failed",
        count = report.failed.len()
    ));
    lines.extend(report.failed.iter().map(|line| format!("  {line}")));
    lines.push(t!("core-rollback-count-kept", count = report.kept.len()));
    lines.extend(report.kept.iter().map(|line| format!("  {line}")));
    lines.push(t!(
        "core-rollback-count-left-behind",
        count = report.left_behind.len()
    ));
    lines.extend(report.left_behind.iter().map(|line| format!("  {line}")));
    lines
}

#[cfg(test)]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;

    use super::*;

    const KEEP: UndoMode = UndoMode::Uninstall {
        remove_user_data: false,
    };
    const REMOVE: UndoMode = UndoMode::Uninstall {
        remove_user_data: true,
    };

    fn facts(replaced: bool, has_backup: bool, exists: bool, unchanged: Option<bool>) -> FileFacts {
        FileFacts {
            replaced,
            has_backup,
            exists,
            unchanged,
        }
    }

    /// What was stopped is started again if the install did not finish, including when it was cut off
    /// and this is the next run. Windows is asked about a service that is not there, so nothing starts.
    #[test]
    fn a_service_an_install_stopped_is_started_again_unless_it_finished() {
        let name = "WamNoSuchServiceAtAll";
        let change = Change::ServiceStopped {
            name: name.to_owned(),
        };
        let journal = journal_with(vec![change], false);
        for mode in [UndoMode::Rollback, UndoMode::Recovery] {
            let report = undo_journal(
                &journal,
                mode,
                &InstallMonitor::default(),
                InstallPhase::RollingBack,
            );
            assert!(
                report.kept.iter().any(|kept| kept.contains(name)),
                "{mode:?} did not try: {report:?}"
            );
        }
        for mode in [KEEP, REMOVE] {
            let report = undo_journal(
                &journal,
                mode,
                &InstallMonitor::default(),
                InstallPhase::RollingBack,
            );
            assert!(report.kept.is_empty(), "{mode:?} tried: {report:?}");
        }
    }

    #[test]
    fn a_rollback_takes_back_everything_it_wrote_whatever_is_in_it() {
        let program = ItemKind::Program;
        let cases = [
            // New, and there.
            (facts(false, false, true, None), FileAction::Delete),
            // New, and it never got that far, or a rollback was cut off after this one.
            (facts(false, false, false, None), FileAction::Nothing),
            // Replaced, and the backup is there, whether or not the new file made it.
            (facts(true, true, true, None), FileAction::PutBackBackup),
            (facts(true, true, false, None), FileAction::PutBackBackup),
            // Replaced, with no backup: never got as far, or was already put back.
            (facts(true, false, true, None), FileAction::Nothing),
            (facts(true, false, false, None), FileAction::Nothing),
        ];
        for (facts, expected) in cases {
            assert_eq!(file_action(UndoMode::Rollback, program, &facts), expected);
        }
        // Whatever it holds, because the install has only just written it.
        assert_eq!(
            file_action(
                UndoMode::Rollback,
                program,
                &facts(false, false, true, Some(false))
            ),
            FileAction::Delete
        );
        // User data goes as well, since that install never finished.
        assert_eq!(
            file_action(
                UndoMode::Rollback,
                ItemKind::UserData,
                &facts(false, false, true, None)
            ),
            FileAction::Delete
        );
    }

    #[test]
    fn an_uninstall_only_takes_what_is_still_what_it_wrote() {
        let program = ItemKind::Program;
        let cases = [
            (facts(false, false, true, Some(true)), FileAction::Delete),
            (
                facts(false, false, true, Some(false)),
                FileAction::KeepChanged,
            ),
            // The hash is not known, so it cannot be said to be unchanged.
            (facts(false, false, true, None), FileAction::KeepChanged),
            (facts(false, false, false, None), FileAction::Nothing),
            (
                facts(true, true, true, Some(true)),
                FileAction::PutBackBackup,
            ),
            (
                facts(true, true, true, Some(false)),
                FileAction::KeepChanged,
            ),
            // Removed by the user, and what it replaced still comes back.
            (facts(true, true, false, None), FileAction::PutBackBackup),
            // Run a second time, after it was put back, with a different hash from what was
            // installed. It must not call that a change.
            (facts(true, false, true, Some(false)), FileAction::Nothing),
        ];
        for (facts, expected) in cases {
            assert_eq!(file_action(KEEP, program, &facts), expected);
        }
    }

    #[test]
    fn undoing_an_install_that_never_finished_leaves_what_has_changed_since() {
        let program = ItemKind::Program;
        for (facts, expected) in [
            (facts(false, false, true, Some(true)), FileAction::Delete),
            // Months later, the user may have put this there themselves.
            (
                facts(false, false, true, Some(false)),
                FileAction::KeepChanged,
            ),
            (
                facts(true, true, true, Some(true)),
                FileAction::PutBackBackup,
            ),
            (
                facts(true, true, true, Some(false)),
                FileAction::KeepChanged,
            ),
            // It stopped between keeping the old one and placing the new one.
            (facts(true, true, false, None), FileAction::PutBackBackup),
        ] {
            assert_eq!(file_action(UndoMode::Recovery, program, &facts), expected);
        }
        // User data was part of what never finished, so nobody has asked for it to stay.
        assert_eq!(
            file_action(
                UndoMode::Recovery,
                ItemKind::UserData,
                &facts(false, false, true, Some(true))
            ),
            FileAction::Delete
        );
    }

    #[test]
    fn user_data_and_licenses_stay_unless_asked_for() {
        for item in [ItemKind::UserData, ItemKind::License] {
            assert_eq!(
                file_action(KEEP, item, &facts(false, false, true, Some(true))),
                FileAction::KeepByRequest
            );
            // What it replaced comes back if it is as it was installed, and what the install put
            // there goes, since it was only ever a copy of the package's.
            assert_eq!(
                file_action(KEEP, item, &facts(true, true, true, Some(true))),
                FileAction::PutBackBackup
            );
            // Changed since, it stays, and undo_file puts what it replaced beside it.
            assert_eq!(
                file_action(KEEP, item, &facts(true, true, true, Some(false))),
                FileAction::KeepByRequest
            );
            // Gone, and what it replaced still comes back.
            assert_eq!(
                file_action(KEEP, item, &facts(true, true, false, None)),
                FileAction::PutBackBackup
            );
            assert_eq!(
                file_action(KEEP, item, &facts(false, false, false, None)),
                FileAction::Nothing
            );
            assert_eq!(
                file_action(REMOVE, item, &facts(false, false, true, Some(true))),
                FileAction::Delete
            );
            // Asked to go, it goes even though using the app changed it (issue #4), and what it
            // replaced comes back.
            assert_eq!(
                file_action(REMOVE, item, &facts(false, false, true, Some(false))),
                FileAction::Delete
            );
            assert_eq!(
                file_action(REMOVE, item, &facts(true, true, true, Some(false))),
                FileAction::PutBackBackup
            );
        }
    }

    fn stored(text: &str) -> StoredValue {
        StoredValue {
            kind: 1,
            data_hex: text.to_owned(),
        }
    }

    /// Issue #4: asked to remove user data, a value the app changed since goes back to what it was.
    #[test]
    fn user_data_asked_to_go_goes_back_even_if_changed() {
        let (before, written, other) = (stored("aa"), stored("bb"), stored("cc"));
        assert_eq!(
            value_action(Some(&other), &written, Some(&before), true),
            ValueAction::PutBack
        );
        assert_eq!(
            value_action(Some(&other), &written, None, true),
            ValueAction::PutBack
        );
        assert_eq!(
            value_action(Some(&before), &written, Some(&before), true),
            ValueAction::Nothing
        );
        assert!(removed_by_request(REMOVE, ItemKind::UserData));
        assert!(removed_by_request(REMOVE, ItemKind::License));
        assert!(!removed_by_request(KEEP, ItemKind::UserData));
        assert!(!removed_by_request(REMOVE, ItemKind::Program));
    }

    #[test]
    fn a_value_goes_back_only_if_it_still_holds_what_was_written() {
        let (before, written, other) = (stored("aa"), stored("bb"), stored("cc"));
        for (current, prior, expected) in [
            (Some(&written), Some(&before), ValueAction::PutBack),
            (Some(&written), None, ValueAction::PutBack),
            // Never written, or already put back.
            (Some(&before), Some(&before), ValueAction::Nothing),
            (None, None, ValueAction::Nothing),
            // Someone else changed it, or removed it.
            (Some(&other), Some(&before), ValueAction::Keep),
            (Some(&other), None, ValueAction::Keep),
            (None, Some(&before), ValueAction::Keep),
        ] {
            assert_eq!(value_action(current, &written, prior, false), expected);
        }
    }

    #[test]
    fn a_task_goes_only_if_it_is_still_what_was_registered() {
        for (live, written, prior, expected) in [
            (None, Some("new"), None, TaskAction::Nothing),
            (Some("new"), Some("new"), None, TaskAction::Delete),
            (Some("new\r\n"), Some("new"), None, TaskAction::Delete),
            (Some("new"), Some("new"), Some("old"), TaskAction::PutBack),
            // Registered but cut off before it could be read back.
            (Some("new"), None, None, TaskAction::Delete),
            (Some("new"), None, Some("old"), TaskAction::PutBack),
            // Never got as far, or already put back.
            (Some("old"), None, Some("old"), TaskAction::Nothing),
            (Some("old"), Some("new"), Some("old"), TaskAction::Nothing),
            // Someone changed it since.
            (Some("other"), Some("new"), None, TaskAction::Keep),
            (Some("other"), Some("new"), Some("old"), TaskAction::Keep),
        ] {
            assert_eq!(
                task_action(live, written, prior, true),
                expected,
                "{live:?} {written:?} {prior:?}"
            );
        }
        // Cut off before it was registered, and this one runs something else, so it is not
        // what that install was making.
        assert_eq!(
            task_action(Some("another program's"), None, None, false),
            TaskAction::Keep
        );
        assert_eq!(
            task_action(Some("another program's"), None, Some("old"), false),
            TaskAction::Keep
        );
    }

    #[test]
    fn a_stopped_service_is_recognized_from_what_sc_says() {
        assert!(query_shows_stopped(
            "SERVICE_NAME: X\r\n        STATE              : 1  STOPPED\r\n"
        ));
        assert!(!query_shows_stopped(
            "SERVICE_NAME: X\r\n        STATE              : 4  RUNNING\r\n"
        ));
        // Its name can say anything.
        assert!(!query_shows_stopped(
            "\r\nSERVICE_NAME: 1 STOPPED\r\n        STATE              : 4  RUNNING\r\n"
        ));
        // And what labels the state is translated.
        assert!(query_shows_stopped(
            "SERVICE_NAME: X\r\n        STATUS             : 1  STOPPED\r\n"
        ));
    }

    fn journal_with(changes: Vec<Change>, damaged: bool) -> ReadJournal {
        ReadJournal {
            header: crate::journal::JournalHeader {
                schema: 1,
                id: "wam-a".to_owned(),
                app_name: "Acme".to_owned(),
                target_root: PathBuf::from(r"C:\A"),
                user_sid: None,
                started_at_utc: String::new(),
                staging: None,
            },
            changes,
            committed: false,
            damaged,
            folder: PathBuf::from(r"C:\Not\There"),
        }
    }

    #[test]
    fn a_drive_that_is_not_there_is_waited_for_and_not_called_a_failure() {
        let Some(drive) = ('D'..='Z')
            .map(|letter| format!(r"{letter}:\"))
            .find(|drive| !Path::new(drive).exists())
        else {
            return;
        };
        let root = Path::new(&drive).join("Apps");
        let journal = journal_with(
            vec![
                Change::Root {
                    path: root.clone(),
                    real: root.display().to_string(),
                },
                Change::File {
                    path: root.join("a.dat"),
                    root: root.clone(),
                    item: ItemKind::Program,
                    backup: None,
                    sha256: None,
                    partial: None,
                },
            ],
            false,
        );
        let report = undo_journal(
            &journal,
            UndoMode::Recovery,
            &InstallMonitor::default(),
            InstallPhase::RollingBack,
        );
        assert!(report.waits_for_a_drive());
        assert_eq!(report.drives_waited_for, [root]);
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(report.kept.join(" ").contains("not connected"));
    }

    /// A journal in a folder of its own with `backup 1` kept, and a file installed over it.
    fn installed_over_a_file(work: &Path) -> Result<(ReadJournal, PathBuf, PathBuf, String)> {
        let root = work.join("data");
        let record = work.join("record");
        let io_error = |path: &Path, error| WinAppMigratorError::io(path, error);
        fs::create_dir_all(&root).map_err(|error| io_error(&root, error))?;
        let backups = crate::journal::backup_path(&record, 1, "moved");
        if let Some(parent) = backups.parent() {
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        }
        fs::write(&backups, b"what was there before").map_err(|error| io_error(&backups, error))?;
        let file = root.join("settings.ini");
        fs::write(&file, b"what the package holds").map_err(|error| io_error(&file, error))?;
        let hash = sha256_file(&file)?;
        let mut journal = journal_with(
            vec![Change::Root {
                path: root.clone(),
                real: real_path(&root).map_err(|error| io_error(&root, error))?,
            }],
            false,
        );
        journal.folder = record;
        Ok((journal, root, file, hash))
    }

    fn read_text(path: &Path) -> Result<String> {
        fs::read_to_string(path).map_err(|error| WinAppMigratorError::io(path, error))
    }

    /// As the review found it: a default uninstall kept the new file and deleted the record, and
    /// with it the only copy of what a person had there.
    #[test]
    fn an_uninstall_that_keeps_data_gives_back_what_it_replaced() -> Result<()> {
        let work =
            tempfile::tempdir().map_err(|error| WinAppMigratorError::io(Path::new("."), error))?;
        let (journal, root, file, hash) = installed_over_a_file(work.path())?;
        let changes = journal.settled_changes();
        let mut undoer = undoer_for(&journal, &changes, KEEP);
        undoer.undo_file(&file, &root, ItemKind::UserData, Some(1), Some(&hash), None);
        assert!(
            undoer.report.failed.is_empty(),
            "{:?}",
            undoer.report.failed
        );
        assert_eq!(read_text(&file)?, "what was there before");
        assert!(!root.join("settings.ini.before-install").exists());
        Ok(())
    }

    #[test]
    fn a_file_changed_since_stays_and_what_it_replaced_goes_beside_it() -> Result<()> {
        for (item, mode) in [
            (ItemKind::UserData, KEEP),
            (ItemKind::Program, KEEP),
            (ItemKind::Program, REMOVE),
        ] {
            let work = tempfile::tempdir()
                .map_err(|error| WinAppMigratorError::io(Path::new("."), error))?;
            let (journal, root, file, hash) = installed_over_a_file(work.path())?;
            fs::write(&file, b"changed since")
                .map_err(|error| WinAppMigratorError::io(&file, error))?;
            let changes = journal.settled_changes();
            let mut undoer = undoer_for(&journal, &changes, mode);
            undoer.undo_file(&file, &root, item, Some(1), Some(&hash), None);
            assert!(
                undoer.report.failed.is_empty(),
                "{:?}",
                undoer.report.failed
            );
            assert_eq!(read_text(&file)?, "changed since");
            assert_eq!(
                read_text(&root.join("settings.ini.before-install"))?,
                "what was there before"
            );
            assert!(
                undoer
                    .report
                    .kept
                    .join(" ")
                    .contains("settings.ini.before-install"),
                "{:?}",
                undoer.report.kept
            );
        }
        Ok(())
    }

    /// Issue #4: calibre's settings, changed by using it, stayed after an uninstall asked to remove user data.
    /// Asked for, user data and licenses go even when changed, and what they replaced comes back.
    #[test]
    fn user_data_asked_to_go_goes_though_changed_and_what_it_replaced_comes_back() -> Result<()> {
        for item in [ItemKind::UserData, ItemKind::License] {
            let work = tempfile::tempdir()
                .map_err(|error| WinAppMigratorError::io(Path::new("."), error))?;
            let (journal, root, file, hash) = installed_over_a_file(work.path())?;
            fs::write(&file, b"changed since")
                .map_err(|error| WinAppMigratorError::io(&file, error))?;
            let changes = journal.settled_changes();
            let mut undoer = undoer_for(&journal, &changes, REMOVE);
            undoer.undo_file(&file, &root, item, Some(1), Some(&hash), None);
            assert!(
                undoer.report.failed.is_empty(),
                "{:?}",
                undoer.report.failed
            );
            assert_eq!(read_text(&file)?, "what was there before");
            assert!(!root.join("settings.ini.before-install").exists());
            assert!(undoer.report.kept.is_empty(), "{:?}", undoer.report.kept);
        }
        Ok(())
    }

    #[test]
    fn what_goes_beside_a_file_never_takes_the_place_of_something_there() -> Result<()> {
        let work =
            tempfile::tempdir().map_err(|error| WinAppMigratorError::io(Path::new("."), error))?;
        let (journal, root, file, hash) = installed_over_a_file(work.path())?;
        fs::write(&file, b"changed since")
            .map_err(|error| WinAppMigratorError::io(&file, error))?;
        let taken = root.join("settings.ini.before-install");
        fs::write(&taken, b"already here")
            .map_err(|error| WinAppMigratorError::io(&taken, error))?;
        let changes = journal.settled_changes();
        let mut undoer = undoer_for(&journal, &changes, KEEP);
        undoer.undo_file(&file, &root, ItemKind::UserData, Some(1), Some(&hash), None);
        assert!(
            undoer.report.failed.is_empty(),
            "{:?}",
            undoer.report.failed
        );
        assert_eq!(read_text(&taken)?, "already here");
        assert_eq!(
            read_text(&root.join("settings.ini.before-install-2"))?,
            "what was there before"
        );
        Ok(())
    }

    /// As the review found it: with every name taken, the last was used anyway, and what had that
    /// name was lost. The record keeps the file instead.
    #[test]
    fn with_no_name_free_the_record_keeps_what_it_replaced() -> Result<()> {
        let work =
            tempfile::tempdir().map_err(|error| WinAppMigratorError::io(Path::new("."), error))?;
        let (journal, root, file, hash) = installed_over_a_file(work.path())?;
        fs::write(&file, b"changed since")
            .map_err(|error| WinAppMigratorError::io(&file, error))?;
        let mut taken = vec![root.join("settings.ini.before-install")];
        taken.extend(
            (2..=MOST_REPLACED_FILE_NAMES)
                .map(|number| root.join(format!("settings.ini.before-install-{number}"))),
        );
        for name in &taken {
            fs::write(name, b"already here")
                .map_err(|error| WinAppMigratorError::io(name, error))?;
        }
        let changes = journal.settled_changes();
        let mut undoer = undoer_for(&journal, &changes, KEEP);
        undoer.undo_file(&file, &root, ItemKind::UserData, Some(1), Some(&hash), None);
        assert_eq!(undoer.report.failed.len(), 1, "{:?}", undoer.report);
        assert!(find_backup(&journal.folder, 1).is_some());
        for name in &taken {
            assert_eq!(read_text(name)?, "already here");
        }
        Ok(())
    }

    #[test]
    fn a_file_something_still_uses_stays_and_what_it_replaced_is_not_lost() -> Result<()> {
        let work =
            tempfile::tempdir().map_err(|error| WinAppMigratorError::io(Path::new("."), error))?;
        let (journal, root, file, hash) = installed_over_a_file(work.path())?;
        let changes = journal.settled_changes();
        let mut undoer = undoer_for(&journal, &changes, KEEP);
        undoer
            .kept_mentions
            .push(format!("\"{}\" --changed", file.display()));
        undoer.undo_file(&file, &root, ItemKind::Program, Some(1), Some(&hash), None);
        assert_eq!(read_text(&file)?, "what the package holds");
        assert_eq!(
            read_text(&root.join("settings.ini.before-install"))?,
            "what was there before"
        );
        Ok(())
    }

    /// Or it would be left set to run a file that has gone, from a folder someone may be able
    /// to put another one in.
    #[test]
    fn a_file_that_what_stays_still_uses_stays_too() -> Result<()> {
        let work =
            tempfile::tempdir().map_err(|error| WinAppMigratorError::io(Path::new("."), error))?;
        let root = work.path().to_path_buf();
        let used = root.join("service.exe");
        let unused = root.join("other.dat");
        for file in [&used, &unused] {
            fs::write(file, b"x").map_err(|error| WinAppMigratorError::io(file, error))?;
        }
        let hash = sha256_file(&used)?;
        let journal = journal_with(
            vec![Change::Root {
                path: root.clone(),
                real: real_path(&root).map_err(|error| WinAppMigratorError::io(&root, error))?,
            }],
            false,
        );
        let changes = journal.settled_changes();
        for (mode, stays) in [
            (KEEP, true),
            (UndoMode::Recovery, true),
            (UndoMode::Rollback, false),
        ] {
            let mut undoer = undoer_for(&journal, &changes, mode);
            undoer
                .kept_mentions
                .push(format!("\"{}\" --changed", used.display()));
            undoer.undo_file(&used, &root, ItemKind::Program, None, Some(&hash), None);
            undoer.undo_file(&unused, &root, ItemKind::Program, None, Some(&hash), None);
            assert_eq!(used.exists(), stays, "{mode:?}");
            assert!(!unused.exists(), "{mode:?}");
            assert_eq!(undoer.report.kept.len(), usize::from(stays), "{mode:?}");
            for file in [&used, &unused] {
                fs::write(file, b"x").map_err(|error| WinAppMigratorError::io(file, error))?;
            }
        }
        Ok(())
    }

    #[test]
    fn what_stays_is_read_as_it_would_be_when_it_runs() {
        let journal = journal_with(Vec::new(), false);
        let mut undoer = undoer_for(&journal, &[], KEEP);
        undoer.note_kept_text(r#""%SystemRoot%\Acme\a&amp;b.exe" --changed"#);
        assert!(undoer.is_still_named(&system_root().join(r"Acme\a&b.exe")));
        assert!(!undoer.is_still_named(&system_root().join(r"Acme\other.exe")));
    }

    /// Once it has been seen to change, there is no second try in this run.
    #[test]
    fn a_folder_changing_as_this_runs_stops_it_there() -> Result<()> {
        let work =
            tempfile::tempdir().map_err(|error| WinAppMigratorError::io(Path::new("."), error))?;
        let root = work.path().to_path_buf();
        let file = root.join("a.dat");
        fs::write(&file, b"x").map_err(|error| WinAppMigratorError::io(&file, error))?;
        let hash = sha256_file(&file)?;
        let journal = journal_with(
            vec![Change::Root {
                path: root.clone(),
                real: real_path(&root).map_err(|error| WinAppMigratorError::io(&root, error))?,
            }],
            false,
        );
        let changes = journal.settled_changes();
        let mut undoer = undoer_for(&journal, &changes, KEEP);
        undoer.roots_being_changed.insert(root_key(&root));
        undoer.undo_file(&file, &root, ItemKind::Program, None, Some(&hash), None);
        assert!(file.exists());
        assert!(undoer.report.failed.join(" ").contains("was changing"));
        Ok(())
    }

    /// It cannot get better by trying again, and it must not stop every later install.
    #[test]
    fn a_folder_whose_record_was_damaged_is_left_and_said_not_failed() -> io::Result<()> {
        let work = tempfile::tempdir()?;
        let file = work.path().join("a.dat");
        fs::write(&file, b"x")?;
        let journal = journal_with(
            vec![Change::File {
                path: file.clone(),
                root: work.path().to_path_buf(),
                item: ItemKind::Program,
                backup: None,
                sha256: None,
                partial: None,
            }],
            true,
        );
        let report = undo_journal(
            &journal,
            UndoMode::Recovery,
            &InstallMonitor::default(),
            InstallPhase::RollingBack,
        );
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(file.exists());
        assert!(report.kept.join(" ").contains("could not be read"));
        Ok(())
    }

    #[test]
    fn a_service_goes_back_with_its_delayed_start_and_account() {
        let prior = ServiceConfig {
            image_path: r#""C:\App\svc.exe" --run"#.to_owned(),
            start: Some(2),
            delayed: true,
            object_name: Some(r"NT AUTHORITY\LocalService".to_owned()),
            display_name: Some("Acme".to_owned()),
            description: None,
            dependencies: Vec::new(),
            service_type: Some(0x10),
        };
        let account = ServiceAccount::from_recorded(prior.object_name.as_deref(), "Acme");
        let arguments: Vec<String> = sc_restore_arguments("Acme", false, &prior, &account)
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            arguments,
            [
                "config",
                "Acme",
                "binPath=",
                r#""C:\App\svc.exe" --run"#,
                "start=",
                "delayed-auto",
                "DisplayName=",
                "Acme",
                "obj=",
                r"NT AUTHORITY\LocalService",
                "password=",
                "",
            ]
        );
    }

    #[test]
    fn a_custom_account_is_not_asked_for_without_a_password() {
        let prior = ServiceConfig {
            image_path: r"C:\App\svc.exe".to_owned(),
            object_name: Some(r"CORP\someone".to_owned()),
            ..ServiceConfig::default()
        };
        let account = ServiceAccount::from_recorded(prior.object_name.as_deref(), "Acme");
        let arguments = sc_restore_arguments("Acme", false, &prior, &account);
        assert!(!arguments.iter().any(|argument| argument == "obj="));
    }

    #[test]
    fn a_driver_goes_back_with_its_type_and_no_account() {
        let prior = ServiceConfig {
            image_path: r"\??\C:\App\flt.sys".to_owned(),
            start: Some(3),
            service_type: Some(SERVICE_FILE_SYSTEM_DRIVER),
            ..ServiceConfig::default()
        };
        let arguments: Vec<String> =
            sc_restore_arguments("AcmeFlt", true, &prior, &ServiceAccount::Unspecified)
                .iter()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect();
        assert_eq!(
            arguments,
            [
                "config",
                "AcmeFlt",
                "binPath=",
                r"\??\C:\App\flt.sys",
                "start=",
                "demand",
                "type=",
                "filesys",
            ]
        );
    }

    #[test]
    fn the_removal_command_runs_nothing_from_a_user_writable_place()
    -> std::result::Result<(), String> {
        let line = self_removal_command_line(
            Path::new(r"C:\ProgramData\WinAppMigrator\installs\wam-abc"),
            Path::new(r"C:\Windows"),
        )
        .ok_or("it should be allowed")?;
        assert!(line.starts_with("/D /V:OFF /E:ON /S /C "), "{line}");
        assert!(line.contains(r#"rd /s /q "C:\ProgramData\WinAppMigrator\installs\wam-abc""#));
        assert!(line.contains(r#""C:\Windows\System32\ping.exe""#));
        for bad in [
            r"C:\Program%TEMP%Data\wam-abc",
            r"C:\Program!TEMP!Data\wam-abc",
            "C:\\ProgramData\\wam\"&calc&\"",
            "C:\\ProgramData\\wam&calc",
            "C:\\ProgramData\\wam|calc",
            "C:\\ProgramData\\wam^",
        ] {
            assert!(
                self_removal_command_line(Path::new(bad), Path::new(r"C:\Windows")).is_none(),
                "{bad}"
            );
        }
        Ok(())
    }

    /// Run for real on a temp folder, which is all it ever touches.
    #[test]
    fn a_folder_really_goes_once_the_command_has_run() -> io::Result<()> {
        let parent = tempfile::tempdir()?;
        let folder = parent.path().join("wam-abc");
        fs::create_dir_all(folder.join("backups"))?;
        fs::write(folder.join("uninstall.exe"), b"x")?;
        fs::write(folder.join(r"backups\00000001.moved"), b"x")?;
        // As the running uninstaller is, so the first tries have to fail and it has to wait.
        let in_use = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(folder.join("uninstall.exe"))?;

        schedule_removal_of_running_uninstaller(&folder)?;

        std::thread::sleep(Duration::from_secs(3));
        assert!(folder.exists(), "it cannot have gone while that was held");
        drop(in_use);
        let started = Instant::now();
        while folder.exists() && started.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!folder.exists());
        Ok(())
    }

    #[test]
    fn a_drive_that_is_not_there_is_told_from_a_folder_that_is_not() {
        assert!(drive_is_connected(system_root()));
        assert!(drive_is_connected(&system_root().join("no such folder")));
        let missing = ('D'..='Z')
            .map(|letter| format!(r"{letter}:\"))
            .find(|drive| !Path::new(drive).exists());
        if let Some(drive) = missing {
            assert!(!drive_is_connected(&Path::new(&drive).join("Apps")));
        }
    }

    #[test]
    fn scripts_escape_a_task_name_and_a_task_folder() {
        let script = unregister_task_script(r"\Acme's\", "Sync's");
        assert!(script.contains("-TaskName 'Sync''s'"));
        assert!(script.contains(r"-TaskPath '\Acme''s\'"));
        assert!(script.contains("-Confirm:$false"));
        let script = delete_empty_task_folder_script(r"\Acme's");
        assert!(script.contains(r"GetFolder('\Acme''s')"));
        assert!(script.contains(r"DeleteFolder('\Acme''s', 0)"));
    }
}
