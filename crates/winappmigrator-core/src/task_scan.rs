use std::collections::HashSet;
use std::path::{Path, PathBuf};

use winappmigrator_i18n::{t, t_english};

use crate::models::{ScheduledTaskEntry, Warning, WarningSeverity};
use crate::path_rewrite::escape_xml_text;
use crate::path_utils::{
    DEEPEST_WALK, POWERSHELL_IMPORT_TASKS, POWERSHELL_UTF8_OUTPUT, escape_powershell_single,
    is_person_sid, path_is_strictly_inside, powershell_command, walk_asking,
};
use crate::privilege::only_administrators_can_change;
use crate::restore_policy::{WHOEVER_INSTALLS_IT, is_system_account, node_text};
use crate::system_context::{SystemContext, is_windows_own_account_name};

/// Where the Task Scheduler keeps each task, as a file named for it, under the Windows folder.
const TASKS_SUBDIR: &str = r"System32\Tasks";
/// Far above any real definition. Anything larger is not a task, and on a drive from elsewhere it
/// could be made big enough to run this out of memory, which is why there is a limit on how many
/// one app can have kept too.
const MAX_TASK_FILE_BYTES: u64 = 1024 * 1024;
const MAX_TASKS_OF_AN_APP: usize = 256;
const UTF16_LE_BOM: [u8; 2] = [0xFF, 0xFE];
const UTF16_BE_BOM: [u8; 2] = [0xFE, 0xFF];
const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];
/// Where a definition names a variable-less Windows folder, as a driver's path can.
const SYSTEM_ROOT_MARKER: &str = r"\SystemRoot\";
const SYSTEM_ROOT_VARIABLE: &str = r"%SystemRoot%\";
/// A person's SID as a security descriptor names one.
const CDATA_START: &str = "<![CDATA[";
/// What Windows calls the one principal a task has.
const PRINCIPAL_ID: &str = "Author";
const PERSON_IN_A_DESCRIPTOR: &str = "S-1-5-21-";
const ONLINE_PERSON_IN_A_DESCRIPTOR: &str = "S-1-12-1-";
/// What says an account is one of Windows' own, whatever comes after it.
const WINDOWS_OWN_AUTHORITIES: [&str; 5] = [
    "NT AUTHORITY",
    "BUILTIN",
    "NT SERVICE",
    "Window Manager",
    "Font Driver Host",
];
/// How a task runs whoever is signed in. With a password it would run without them, and a package has
/// no one's password.
const SIGNED_IN_LOGON_TYPE: &str = "InteractiveToken";
const LOGON_TYPES_WITH_A_PASSWORD: [&str; 2] = ["Password", "InteractiveTokenOrPassword"];
const SID_PREFIX: &str = "S-1-";
const THIS_PC_AUTHORITY: &str = ".";

/// The XML of a scheduled task on this PC, or `None` if there is no such task.
pub(crate) fn live_task_xml(task_path: &str, task_name: &str) -> std::io::Result<Option<String>> {
    // Filter with exact `-ieq` comparison so PowerShell wildcard characters (`[`, `]`, `*`, `?`)
    // in a task name or folder can never bypass existing-task detection.
    let script = format!(
        "{POWERSHELL_UTF8_OUTPUT}{POWERSHELL_IMPORT_TASKS}\
         $name = '{name}'; $path = '{path}'; \
         $task = Get-ScheduledTask -ErrorAction SilentlyContinue | \
           Where-Object {{ $_.TaskName -ieq $name -and $_.TaskPath -ieq $path }} | \
           Select-Object -First 1; \
         if ($null -eq $task) {{ exit 2 }}; \
         Export-ScheduledTask -InputObject $task",
        name = escape_powershell_single(task_name),
        path = escape_powershell_single(task_path),
    );
    let output = powershell_command(script.as_str()).output()?;
    if output.status.code() == Some(2) {
        return Ok(None);
    }
    if output.status.success() {
        Ok(Some(String::from_utf8_lossy(&output.stdout).to_string()))
    } else {
        Err(std::io::Error::other(
            String::from_utf8_lossy(&output.stderr).to_string(),
        ))
    }
}

/// The app's paths as its own PC calls them, which is what a task's definition holds.
#[derive(Debug, Clone)]
pub struct TaskScanContext {
    pub executable_path: PathBuf,
    pub install_location: Option<PathBuf>,
    /// Other folders that are the app's, because a person added them.
    pub also_the_apps: Vec<PathBuf>,
}

/// One task's file, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskFile {
    pub task_name: String,
    pub task_path: String,
    /// The program actions, in order.
    pub actions: Vec<TaskAction>,
    pub trigger_summary: Option<String>,
    pub run_level: Option<String>,
    pub account: Option<String>,
    pub definition_xml: String,
    /// The file this was read from.
    pub file: PathBuf,
}

/// One program a task runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskAction {
    pub command: String,
    pub arguments: Option<String>,
    pub working_directory: Option<String>,
}

/// The scheduled tasks that run the app. Read from each task's own file, whichever PC it is, with
/// no copy of Windows asked about it: the Task Scheduler that could be asked only knows this PC.
pub fn scan_scheduled_tasks(
    context: &TaskScanContext,
    system: &SystemContext,
) -> (Vec<ScheduledTaskEntry>, Vec<Warning>) {
    let tasks_root = system.windows_dir().join(TASKS_SUBDIR);
    if !system.may_read(&tasks_root) {
        return (
            Vec::new(),
            vec![Warning::localized(
                "scheduled_tasks_unreadable",
                "core-warning-scan-tasks-folder-through-link",
                WarningSeverity::Warning,
                Vec::new(),
                Some(tasks_root.display().to_string()),
            )],
        );
    }
    let expand = |text: &str| system.expand_source_variables(text);
    let windows_dir = system.logical_path(&system.windows_dir());
    let mut tasks = Vec::new();
    let mut left_out = Vec::new();
    let may_read = |path: &Path| system.may_read(path);
    let mut warnings = for_each_task_file(&tasks_root, &may_read, &mut |file| {
        let Some(task) = task_entry(context, &file, &expand, &windows_dir) else {
            return;
        };
        // Machine-wide, but run as one person, and told what to do by them.
        let someone_elses = task
            .account
            .as_deref()
            .is_some_and(|account| system.is_another_persons_account(account));
        // This reads files, and the folder lets any account make one, which the Task Scheduler
        // would never run. One that says it runs as Windows has to be what only an administrator
        // could have written, or it would be packaged to be registered that way on the next PC.
        let runs_as_the_account = task
            .account
            .as_deref()
            .is_some_and(|account| system.is_the_account(account));
        let anyone_could_have_written_it = !system.is_offline()
            && !someone_elses
            && !runs_as_the_account
            && !only_administrators_can_change(&file.file);
        if someone_elses || anyone_could_have_written_it || tasks.len() >= MAX_TASKS_OF_AN_APP {
            left_out.push(format!("{}{}", task.task_path, task.task_name));
        } else {
            tasks.push(task);
        }
    });
    warnings.extend(left_out.into_iter().map(|task| {
        Warning::localized(
            "scheduled_task_left_out",
            "core-warning-scan-task-left-out",
            WarningSeverity::Warning,
            vec![("task", task.as_str().into())],
            Some(task),
        )
    }));
    tasks.sort_by(|left, right| {
        (left.task_path.as_str(), left.task_name.as_str())
            .cmp(&(right.task_path.as_str(), right.task_name.as_str()))
    });
    for task in &mut tasks {
        let generalised = task
            .definition_xml
            .as_deref()
            .and_then(task_for_whoever_installs_it);
        if let Some((xml, runs_as_a_person)) = generalised {
            task.definition_xml = Some(xml);
            if runs_as_a_person {
                task.account = Some(WHOEVER_INSTALLS_IT.to_owned());
            }
        }
    }
    (one_entry_per_task(tasks), warnings)
}

/// Every task under a `Tasks` folder. One that cannot be read gives a warning, and takes no other
/// with it. Links are not followed, so a folder of tasks stays in itself, whatever is in it.
pub fn read_task_files(tasks_root: &Path) -> (Vec<TaskFile>, Vec<Warning>) {
    let mut files = Vec::new();
    let warnings = for_each_task_file(tasks_root, &|_| true, &mut |file| files.push(file));
    files.sort_by(|left, right| {
        (left.task_path.as_str(), left.task_name.as_str())
            .cmp(&(right.task_path.as_str(), right.task_name.as_str()))
    });
    (files, warnings)
}

/// Hand over each task as it is read, with nothing kept that is not wanted, however many there are.
fn for_each_task_file(
    tasks_root: &Path,
    may_read: &dyn Fn(&Path) -> bool,
    visit: &mut dyn FnMut(TaskFile),
) -> Vec<Warning> {
    let mut warnings = Vec::new();
    for entry in walk_asking(tasks_root, DEEPEST_WALK, |path, _| may_read(path)) {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                warnings.push(Warning::localized(
                    "scheduled_task_folder_unreadable",
                    "core-warning-scan-tasks-folder-unreadable",
                    WarningSeverity::Warning,
                    vec![("error", error.to_string().into())],
                    Some(tasks_root.display().to_string()),
                ));
                continue;
            }
        };
        if !entry.file_type.is_file() {
            continue;
        }
        match read_task_file(tasks_root, &entry.path) {
            Ok(file) => visit(file),
            Err(reason) => warnings.push(Warning::localized(
                "scheduled_task_unreadable",
                "core-warning-scan-task-unreadable",
                WarningSeverity::Warning,
                vec![
                    ("path", entry.path.display().to_string().into()),
                    ("reason", reason.into()),
                ],
                Some(entry.path.display().to_string()),
            )),
        }
    }
    warnings
}

fn read_task_file(tasks_root: &Path, path: &Path) -> Result<TaskFile, String> {
    let size = crate::source_fs::metadata(path)
        .map_err(|error| error.to_string())?
        .len();
    if size > MAX_TASK_FILE_BYTES {
        return Err(t!("core-task-too-large", size = size));
    }
    let bytes = crate::source_fs::read_at_most(path, MAX_TASK_FILE_BYTES)
        .map_err(|error| error.to_string())?;
    let definition_xml = decode_task_xml(&bytes)?;
    let parsed = parse_task_xml(&definition_xml)?;
    let (task_name, task_path) = task_name_and_path(tasks_root, path);
    Ok(TaskFile {
        task_name,
        task_path,
        actions: parsed.actions,
        trigger_summary: parsed.trigger_summary,
        run_level: parsed.run_level,
        account: parsed.account,
        definition_xml,
        file: path.to_path_buf(),
    })
}

/// The first program action that runs the app makes it the app's task. A task can run several, and
/// it has only the one definition, so it is one task.
fn task_entry(
    context: &TaskScanContext,
    file: &TaskFile,
    expand: &dyn Fn(&str) -> String,
    windows_dir: &Path,
) -> Option<ScheduledTaskEntry> {
    let (action, command_path) = file.actions.iter().find_map(|action| {
        let command_path = task_path_of(&action.command, expand, windows_dir);
        path_matches(context, &command_path).then_some((action, command_path))
    })?;
    let requires_admin = task_requires_admin(file.run_level.as_deref(), file.account.as_deref());
    Some(ScheduledTaskEntry {
        task_name: file.task_name.clone(),
        task_path: file.task_path.clone(),
        action_command: command_path,
        arguments: action.arguments.clone(),
        working_directory: action
            .working_directory
            .as_deref()
            .map(|folder| task_path_of(folder, expand, windows_dir)),
        trigger_summary: file.trigger_summary.clone(),
        run_level: file.run_level.clone(),
        account: file.account.clone(),
        requires_admin,
        // In English, as a package records it, for whoever reads the package.
        restore_instructions: t_english!("core-task-restore-instructions"),
        definition_xml: Some(file.definition_xml.clone()),
    })
}

/// Listed twice only if a case-sensitive folder or a stray copy made it so. The Task Scheduler
/// goes by name without case, and the second would find the first already there.
fn one_entry_per_task(mut tasks: Vec<ScheduledTaskEntry>) -> Vec<ScheduledTaskEntry> {
    let mut seen = HashSet::new();
    tasks.retain(|task| {
        seen.insert(format!("{}{}", task.task_path, task.task_name).to_ascii_lowercase())
    });
    tasks
}

/// Whether a task's definition names a person, rather than one of the accounts every Windows has.
fn names_a_person(account: &str) -> bool {
    let account = account.trim();
    if account.is_empty() || account == WHOEVER_INSTALLS_IT {
        return false;
    }
    if account
        .get(..SID_PREFIX.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(SID_PREFIX))
    {
        return is_person_sid(&account.to_ascii_uppercase());
    }
    if is_system_account(account) {
        return false;
    }
    let (authority, name) = account.rsplit_once('\\').unwrap_or(("", account));
    if WINDOWS_OWN_AUTHORITIES
        .iter()
        .any(|known| known.eq_ignore_ascii_case(authority))
    {
        return false;
    }
    // `CORP\\Users` is called what `Users` is called, and is somewhere else's.
    !(authority.is_empty() || authority == THIS_PC_AUTHORITY) || !is_windows_own_account_name(name)
}

/// Changes to a document, each by where it is, which leave the rest as it was read.
#[derive(Default)]
struct DocumentEdits {
    edits: Vec<(std::ops::Range<usize>, String)>,
}

impl DocumentEdits {
    /// All of what an element holds, however a comment has split it. One written with nothing in it
    /// has nothing in it to replace.
    fn set_text(&mut self, element: roxmltree::Node<'_, '_>, text: &str) {
        if let (Some(first), Some(last)) = (element.first_child(), element.last_child()) {
            self.edits
                .push((first.range().start..last.range().end, escape_xml_text(text)));
        }
    }

    fn set_attribute(&mut self, attribute: roxmltree::Attribute<'_, '_>, value: &str) {
        self.edits
            .push((attribute.range_value(), escape_xml_text(value)));
    }

    fn replace_with(&mut self, element: roxmltree::Node<'_, '_>, written: &str) {
        self.edits.push((element.range(), written.to_owned()));
    }

    fn remove(&mut self, element: roxmltree::Node<'_, '_>) {
        self.edits.push((element.range(), String::new()));
    }

    fn apply_to(mut self, xml: &str) -> String {
        self.edits.sort_by_key(|(range, _)| range.start);
        let mut output = String::with_capacity(xml.len());
        let mut written = 0;
        for (range, text) in self.edits {
            // Inside something already gone.
            if range.start < written {
                continue;
            }
            output.push_str(&xml[written..range.start]);
            output.push_str(&text);
            written = range.end;
        }
        output.push_str(&xml[written..]);
        output
    }
}

/// A task's definition as any PC could take it. Who wrote it, who a trigger waits for, and who it runs
/// as were someone on the PC it came from: there they are that person, and on another they are
/// nobody. So it runs as whoever installs it, as does one run for a group of theirs,
/// and a password nobody has comes to running when they are signed in. Anything that
/// will not parse stays as it is, and a restore refuses it. Says whether it came to running as anyone.
pub(crate) fn task_for_whoever_installs_it(xml: &str) -> Option<(String, bool)> {
    // Windows does not write this in a task, whose text would not be what it seems to whatever edits
    // it, and a restore refuses one.
    if xml.contains(CDATA_START) {
        return None;
    }
    let document = roxmltree::Document::parse(xml).ok()?;
    let mut edits = DocumentEdits::default();
    let mut runs_as_a_person = false;
    // What is only ever read by a person can say anything of whoever wrote it.
    for comment in document.descendants().filter(roxmltree::Node::is_comment) {
        edits.remove(comment);
    }
    for element in document.descendants().filter(roxmltree::Node::is_element) {
        let is_under = |name: &str| {
            element
                .parent_element()
                .is_some_and(|parent| parent.tag_name().name() == name)
        };
        match element.tag_name().name() {
            "Author" | "Description" | "Documentation" | "Source" | "URI"
                if is_under("RegistrationInfo") =>
            {
                edits.remove(element);
            }
            // Mail and messages say who to and what, and a restore refuses a task that does either.
            "SendEmail" | "ShowMessage" | "Data" => edits.remove(element),
            "SecurityDescriptor" if is_under("RegistrationInfo") => {
                // Who may see and change it, by SID. Its default is what is left.
                let descriptor = node_text(element).to_ascii_uppercase();
                if descriptor.contains(PERSON_IN_A_DESCRIPTOR)
                    || descriptor.contains(ONLINE_PERSON_IN_A_DESCRIPTOR)
                {
                    edits.remove(element);
                }
            }
            // What a principal is called is only for the actions to say which they run as. Both become
            // what Windows itself calls one.
            "Principal" => {
                if let Some(id) = element.attribute_node("id")
                    && id.value() != PRINCIPAL_ID
                {
                    edits.set_attribute(id, PRINCIPAL_ID);
                }
            }
            "Actions" => {
                if let Some(context) = element.attribute_node("Context")
                    && context.value() != PRINCIPAL_ID
                {
                    edits.set_attribute(context, PRINCIPAL_ID);
                }
            }
            "DisplayName" if is_under("Principal") => edits.remove(element),
            "UserId" if names_a_person(&node_text(element)) => {
                edits.set_text(element, WHOEVER_INSTALLS_IT);
                if is_under("Principal") {
                    runs_as_a_person = true;
                    let logon_type = element
                        .parent_element()
                        .into_iter()
                        .flat_map(|principal| principal.children())
                        .find(|child| child.tag_name().name() == "LogonType");
                    if let Some(logon_type) = logon_type
                        && LOGON_TYPES_WITH_A_PASSWORD
                            .iter()
                            .any(|kind| node_text(logon_type).eq_ignore_ascii_case(kind))
                    {
                        edits.set_text(logon_type, SIGNED_IN_LOGON_TYPE);
                    }
                }
            }
            // Their group is nobody here, and every user here is more than it was. So it comes to the
            // one person it can be said to be, as an account would.
            "GroupId" if names_a_person(&node_text(element)) => {
                let logon_type = element
                    .parent_element()
                    .into_iter()
                    .flat_map(|principal| principal.children())
                    .find(|child| child.tag_name().name() == "LogonType");
                // Written as the document writes its own, or it would be in no namespace of Task
                // Scheduler's.
                let start = element.range().start + 1;
                let written_as = xml[start..]
                    .split(['>', ' ', '\t', '\r', '\n', '/'])
                    .next()
                    .unwrap_or_default();
                let prefix = written_as
                    .rsplit_once(':')
                    .map_or(String::new(), |(prefix, _)| format!("{prefix}:"));
                let mut written = format!("<{prefix}UserId>{WHOEVER_INSTALLS_IT}</{prefix}UserId>");
                if let Some(logon_type) = logon_type {
                    edits.set_text(logon_type, SIGNED_IN_LOGON_TYPE);
                } else {
                    written.push_str(&format!(
                        "<{prefix}LogonType>{SIGNED_IN_LOGON_TYPE}</{prefix}LogonType>"
                    ));
                }
                edits.replace_with(element, &written);
                runs_as_a_person = true;
            }
            _ => {}
        }
    }
    let kept = edits.apply_to(xml);
    roxmltree::Document::parse(&kept)
        .is_ok()
        .then_some((kept, runs_as_a_person))
}

/// What came of looking for what a task says of an account's folders.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TaskThatNames {
    NothingOfTheirs,
    /// Only with the User Data option does it go at all.
    GoesWhole,
    /// `actions` is how many of what it runs went.
    LostSome {
        xml: String,
        actions: usize,
    },
}

fn part_of<'a, 'input>(
    action: roxmltree::Node<'a, 'input>,
    name: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    action
        .children()
        .find(|child| child.tag_name().name() == name)
}

/// A task's definition without what it says of someone's folders. A program run from there, or told
/// to work on something there, goes, unless that is all it runs: then what it does is theirs. A folder
/// to work in only loses the folder.
pub(crate) fn without_what_names_an_account(
    xml: &str,
    names_them: &dyn Fn(&str) -> bool,
    arguments_are_theirs: &dyn Fn(&str) -> bool,
) -> TaskThatNames {
    let Ok(document) = roxmltree::Document::parse(xml) else {
        return TaskThatNames::NothingOfTheirs;
    };
    let names = |action: roxmltree::Node<'_, '_>, name: &str| {
        part_of(action, name).is_some_and(|part| names_them(&node_text(part)))
    };
    let actions: Vec<_> = document
        .descendants()
        .filter(|node| node.tag_name().name() == "Exec")
        .collect();
    let (theirs, others): (Vec<_>, Vec<_>) = actions.into_iter().partition(|action| {
        names(*action, "Command")
            || part_of(*action, "Arguments")
                .is_some_and(|part| arguments_are_theirs(&node_text(part)))
    });
    if !theirs.is_empty() && others.is_empty() {
        return TaskThatNames::GoesWhole;
    }
    let mut edits = DocumentEdits::default();
    for action in &theirs {
        edits.remove(*action);
    }
    let mut changed = !theirs.is_empty();
    for action in &others {
        if names(*action, "WorkingDirectory")
            && let Some(folder) = part_of(*action, "WorkingDirectory")
        {
            edits.remove(folder);
            changed = true;
        }
    }
    if !changed {
        return TaskThatNames::NothingOfTheirs;
    }
    let kept = edits.apply_to(xml);
    if roxmltree::Document::parse(&kept).is_err() {
        return TaskThatNames::GoesWhole;
    }
    TaskThatNames::LostSome {
        xml: kept,
        actions: theirs.len(),
    }
}

#[derive(Default)]
struct ParsedTask {
    actions: Vec<TaskAction>,
    trigger_summary: Option<String>,
    run_level: Option<String>,
    account: Option<String>,
}

/// Extract the fields we need from a Task Scheduler XML definition. Namespaces
/// are ignored (roxmltree exposes local tag names), so both namespaced and bare
/// documents parse.
fn parse_task_xml(xml: &str) -> Result<ParsedTask, String> {
    let document = roxmltree::Document::parse(xml).map_err(|error| error.to_string())?;
    let mut parsed = ParsedTask::default();
    for node in document.descendants().filter(roxmltree::Node::is_element) {
        match node.tag_name().name() {
            "Exec" => {
                let part = |name: &str| {
                    node.children()
                        .find(|child| child.tag_name().name() == name)
                        .map(node_text)
                        .filter(|text| !text.is_empty())
                };
                if let Some(command) = part("Command") {
                    parsed.actions.push(TaskAction {
                        command,
                        arguments: part("Arguments"),
                        working_directory: part("WorkingDirectory"),
                    });
                }
            }
            "RunLevel" if parsed.run_level.is_none() => {
                parsed.run_level = Some(node_text(node)).filter(|text| !text.is_empty());
            }
            // Who it runs as. A trigger can have a `UserId` too, which comes first, and is not.
            "UserId" | "GroupId"
                if parsed.account.is_none()
                    && node
                        .parent_element()
                        .is_some_and(|parent| parent.tag_name().name() == "Principal") =>
            {
                parsed.account = Some(node_text(node)).filter(|text| !text.is_empty());
            }
            "Triggers" if parsed.trigger_summary.is_none() => {
                let summary = node
                    .children()
                    .filter(|child| child.is_element())
                    .map(|child| child.tag_name().name().to_owned())
                    .collect::<Vec<_>>()
                    .join("; ");
                if !summary.is_empty() {
                    parsed.trigger_summary = Some(summary);
                }
            }
            _ => {}
        }
    }
    Ok(parsed)
}

/// Derive `(TaskName, TaskPath)` from a task file's location under the Tasks
/// root, e.g. `<root>\Vendor\Update` → (`Update`, `\Vendor\`).
fn task_name_and_path(tasks_root: &Path, file: &Path) -> (String, String) {
    let relative = file.strip_prefix(tasks_root).unwrap_or(file);
    let task_name = relative
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_owned();
    let parent = relative
        .parent()
        .map(|value| value.to_string_lossy().replace('/', "\\"))
        .unwrap_or_default();
    let task_path = if parent.is_empty() {
        "\\".to_owned()
    } else {
        format!(r"\{parent}\")
    };
    (task_name, task_path)
}

/// A path in a task's definition, as its PC meant it. Installers write a command both with quotes
/// and without, and they mean the same. Only a comparison: this never goes near the disk.
fn task_path_of(value: &str, expand: &dyn Fn(&str) -> String, windows_dir: &Path) -> PathBuf {
    let trimmed = value.trim().trim_matches('"');
    for marker in [SYSTEM_ROOT_MARKER, SYSTEM_ROOT_VARIABLE] {
        if let Some(rest) = trimmed
            .get(..marker.len())
            .filter(|head| head.eq_ignore_ascii_case(marker))
            .map(|_| &trimmed[marker.len()..])
        {
            return windows_dir.join(rest);
        }
    }
    PathBuf::from(expand(trimmed))
}

/// Turn a task's file into text. The Task Scheduler writes UTF-16 with a byte order mark, and
/// other programs that make these files do not always, so the first bytes say which it is. Text
/// that is not what it says it is, is not read as something else: a path in it would not be what
/// was written, and the definition is restored from this.
fn decode_task_xml(bytes: &[u8]) -> Result<String, String> {
    let utf16 = |rest: &[u8], from_bytes: fn([u8; 2]) -> u16| {
        let (pairs, odd_byte) = rest.as_chunks::<2>();
        if !odd_byte.is_empty() {
            return Err(t!("core-task-ends-mid-character"));
        }
        let units: Vec<u16> = pairs.iter().map(|pair| from_bytes(*pair)).collect();
        String::from_utf16(&units)
            .map_err(|error| t!("core-task-not-utf16", error = error.to_string()))
    };
    if let Some(rest) = bytes.strip_prefix(&UTF16_LE_BOM) {
        return utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(&UTF16_BE_BOM) {
        return utf16(rest, u16::from_be_bytes);
    }
    let rest = bytes.strip_prefix(&UTF8_BOM).unwrap_or(bytes);
    // No mark, and every other byte empty, as `<` and `?` are in UTF-16.
    match rest {
        [b'<', 0, ..] => return utf16(rest, u16::from_le_bytes),
        [0, b'<', ..] => return utf16(rest, u16::from_be_bytes),
        _ => {}
    }
    std::str::from_utf8(rest)
        .map(ToOwned::to_owned)
        .map_err(|error| t!("core-task-not-text", error = error.to_string()))
}

fn task_requires_admin(run_level: Option<&str>, account: Option<&str>) -> bool {
    run_level.is_some_and(|value| {
        let normalized = value.trim().to_ascii_lowercase();
        normalized == "1" || normalized.contains("highest")
    }) || account.is_some_and(is_system_account)
}

fn path_matches(context: &TaskScanContext, candidate: &Path) -> bool {
    candidate
        .to_string_lossy()
        .eq_ignore_ascii_case(&context.executable_path.to_string_lossy())
        || context
            .install_location
            .as_ref()
            .is_some_and(|root| path_is_strictly_inside(candidate, root))
        || context
            .also_the_apps
            .iter()
            .any(|root| path_is_strictly_inside(candidate, root))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path_utils::hidden_command;

    fn context() -> TaskScanContext {
        TaskScanContext {
            executable_path: PathBuf::from(r"C:\Program Files\Demo\demo.exe"),
            install_location: Some(PathBuf::from(r"C:\Program Files\Demo")),
            also_the_apps: Vec::new(),
        }
    }

    fn windows() -> PathBuf {
        PathBuf::from(r"C:\Windows")
    }

    fn no_variables(text: &str) -> String {
        text.to_owned()
    }

    fn task_with(name: &str, commands: &[&str]) -> TaskFile {
        TaskFile {
            task_name: name.to_owned(),
            task_path: r"\Demo\".to_owned(),
            actions: commands
                .iter()
                .map(|command| TaskAction {
                    command: (*command).to_owned(),
                    arguments: None,
                    working_directory: None,
                })
                .collect(),
            trigger_summary: None,
            run_level: None,
            account: None,
            definition_xml: String::new(),
            file: PathBuf::new(),
        }
    }

    const PERSONAL_TASK: &str = r#"<?xml version="1.0"?>
<Task xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>OLD-PC\randy</Author>
    <URI>\Acme\Daily</URI>
    <SecurityDescriptor>D:(A;;FA;;;S-1-5-21-1-2-3-1001)</SecurityDescriptor>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger><Enabled>true</Enabled><UserId>OLD-PC\ran<!-- split -->dy</UserId></LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>S-1-5-21-1-2-3-1001</UserId>
      <DisplayName>Randy N</DisplayName>
      <LogonType>Password</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Actions Context="Author">
    <Exec><Command>C:\Program Files\Acme\acme.exe</Command></Exec>
    <Exec><Command>C:\Users\randy\tools\mine.exe</Command><Arguments>--x</Arguments></Exec>
  </Actions>
</Task>"#;

    #[test]
    fn a_task_says_nothing_of_who_it_ran_as_and_runs_as_whoever_installs_it() {
        let (kept, runs_as_a_person) =
            task_for_whoever_installs_it(PERSONAL_TASK).unwrap_or_else(|| panic!("it parses"));
        assert!(runs_as_a_person);
        for gone in [
            "OLD-PC", "randy N", "Randy N", "S-1-5-21", "<Author>", "Password",
        ] {
            assert!(!kept.contains(gone), "{gone}: {kept}");
        }
        assert_eq!(kept.matches(WHOEVER_INSTALLS_IT).count(), 2, "{kept}");
        assert!(
            kept.contains("<LogonType>InteractiveToken</LogonType>"),
            "{kept}"
        );
        let parsed = parse_task_xml(&kept).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(parsed.account.as_deref(), Some(WHOEVER_INSTALLS_IT));
        assert_eq!(
            parsed.actions.len(),
            2,
            "what it runs is not this one's to say"
        );
        let (again, _) = task_for_whoever_installs_it(&kept).unwrap_or_else(|| panic!("it parses"));
        assert_eq!(again, kept, "running again changes nothing");
    }

    /// Each of these is free text someone wrote, or who to mail, and none of it makes a task run.
    #[test]
    fn a_task_says_nothing_else_of_who_wrote_it() {
        let task = r#"<?xml version="1.0"?>
<Task xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <!-- written by acct-comment -->
  <RegistrationInfo>
    <Author>PC\acct-author</Author>
    <Description>What acct-description uses this for</Description>
    <Documentation>acct-documentation</Documentation>
    <Source>acct-source</Source>
    <URI>\acct-uri</URI>
    <SecurityDescriptor>D:(A;;FA;;;s-1-5-21-1-2-3-1001)</SecurityDescriptor>
  </RegistrationInfo>
  <Principals><Principal id="acct-principal"><UserId>S-1-5-18</UserId></Principal></Principals>
  <Data>acct-data</Data>
  <Actions Context="acct-principal">
    <Exec><Command>C:\App\a.exe</Command></Exec>
    <SendEmail><To>acct-mail@example.com</To></SendEmail>
    <ShowMessage><Title>acct-message</Title></ShowMessage>
  </Actions>
</Task>"#;
        let (kept, _) = task_for_whoever_installs_it(task).unwrap_or_else(|| panic!("it parses"));
        assert!(!kept.contains("acct-"), "{kept}");
        assert!(!kept.to_ascii_lowercase().contains("s-1-5-21"), "{kept}");
        assert!(kept.contains(r"C:\App\a.exe"), "{kept}");
        let parsed = parse_task_xml(&kept).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(parsed.actions.len(), 1);
        assert!(kept.contains(r#"id="Author""#), "{kept}");
        assert!(kept.contains(r#"Context="Author""#), "{kept}");
    }

    /// Windows does not write this, and part of a name in one would not be seen by what edits it.
    #[test]
    fn a_task_with_cdata_in_it_cannot_be_made_to_say_nobody() {
        let task = r#"<Task><Principals><Principal id="Author"><UserId>PC\<![CDATA[alice]]></UserId></Principal></Principals></Task>"#;
        assert_eq!(task_for_whoever_installs_it(task), None);
    }

    #[test]
    fn a_task_of_windows_own_accounts_stays_as_it_was() {
        for account in [
            "S-1-5-18",
            "SYSTEM",
            r"NT AUTHORITY\SYSTEM",
            "S-1-5-19",
            r"NT SERVICE\Acme",
            r"BUILTIN\Users",
            "Users",
        ] {
            let xml = format!(
                "<Task><Principals><Principal><UserId>{account}</UserId></Principal></Principals>\
                 <Actions><Exec><Command>a.exe</Command></Exec></Actions></Task>"
            );
            assert_eq!(
                task_for_whoever_installs_it(&xml),
                Some((xml.clone(), false)),
                "{account}"
            );
        }
    }

    #[test]
    fn a_name_like_windows_own_from_somewhere_else_is_somewhere_elses() {
        for theirs in [r"CORP\Users", r"CORP\Administrators", "randy", r"PC\randy"] {
            assert!(names_a_person(theirs), "{theirs}");
        }
        for its_own in [
            "Users",
            r".\Users",
            r"PC\SYSTEM",
            r"BUILTIN\Administrators",
            r"NT AUTHORITY\NETWORK SERVICE",
        ] {
            assert!(!names_a_person(its_own), "{its_own}");
        }
    }

    #[test]
    fn what_a_group_comes_to_is_in_the_documents_own_namespace() {
        let xml = r#"<t:Task xmlns:t="http://schemas.microsoft.com/windows/2004/02/mit/task"><t:Principals><t:Principal><t:GroupId>CORP\Finance</t:GroupId></t:Principal></t:Principals></t:Task>"#;
        let (kept, _) = task_for_whoever_installs_it(xml).unwrap_or_else(|| panic!("it parses"));
        assert!(kept.contains("<t:UserId>"), "{kept}");
        assert!(
            kept.contains("<t:LogonType>InteractiveToken</t:LogonType>"),
            "{kept}"
        );
        assert!(!kept.contains("<UserId>"), "{kept}");
    }

    #[test]
    fn a_group_with_a_logon_type_has_one_logon_type_afterward() {
        let xml = r"<Task><Principals><Principal><GroupId>CORP\Finance</GroupId><LogonType>Group</LogonType></Principal></Principals></Task>";
        let (kept, _) = task_for_whoever_installs_it(xml).unwrap_or_else(|| panic!("it parses"));
        assert_eq!(kept.matches("<LogonType>").count(), 1, "{kept}");
        assert!(
            kept.contains("<LogonType>InteractiveToken</LogonType>"),
            "{kept}"
        );
        assert!(kept.contains(WHOEVER_INSTALLS_IT), "{kept}");
    }

    #[test]
    fn a_group_of_theirs_comes_to_whoever_installs_it_and_not_to_everyone() {
        let xml = r"<Task><Principals><Principal><GroupId>CORP\Domain Users</GroupId></Principal></Principals></Task>";
        let (kept, runs_as_a_person) =
            task_for_whoever_installs_it(xml).unwrap_or_else(|| panic!("it parses"));
        assert!(runs_as_a_person);
        assert!(!kept.contains("S-1-5-32-545"), "{kept}");
        assert!(!kept.contains("CORP"), "{kept}");
        assert!(!kept.contains("GroupId"), "{kept}");
        let parsed = parse_task_xml(&kept).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(parsed.account.as_deref(), Some(WHOEVER_INSTALLS_IT));
    }

    #[test]
    fn a_task_loses_what_it_runs_from_someones_folders_unless_that_is_all_it_runs() {
        let names_them = |text: &str| text.contains(r"\Users\");
        let TaskThatNames::LostSome { xml, actions } =
            without_what_names_an_account(PERSONAL_TASK, &names_them, &names_them)
        else {
            panic!("it had one of each");
        };
        assert_eq!(actions, 1);
        assert!(!xml.contains("mine.exe"), "{xml}");
        assert!(xml.contains("acme.exe"), "{xml}");
        assert!(roxmltree::Document::parse(&xml).is_ok());

        let only = r"<Task><Actions><Exec><Command>C:\Users\randy\mine.exe</Command></Exec></Actions></Task>";
        assert_eq!(
            without_what_names_an_account(only, &names_them, &names_them),
            TaskThatNames::GoesWhole
        );
        let told = r"<Task><Actions><Exec><Command>C:\A\a.exe</Command><Arguments>C:\Users\randy\b.txt</Arguments></Exec></Actions></Task>";
        assert_eq!(
            without_what_names_an_account(told, &names_them, &names_them),
            TaskThatNames::GoesWhole
        );
        let folder = r"<Task><Actions><Exec><Command>C:\A\a.exe</Command><WorkingDirectory>C:\Users\randy\work</WorkingDirectory></Exec></Actions></Task>";
        let TaskThatNames::LostSome { xml, actions } =
            without_what_names_an_account(folder, &names_them, &names_them)
        else {
            panic!("the folder goes");
        };
        assert_eq!(actions, 0);
        assert!(!xml.contains("WorkingDirectory"), "{xml}");
        assert_eq!(
            without_what_names_an_account("<Task><Actions/></Task>", &names_them, &names_them),
            TaskThatNames::NothingOfTheirs
        );
    }

    #[test]
    fn who_a_task_runs_as_is_its_principal_and_not_whoever_triggers_it() {
        let parsed = parse_task_xml(
            r#"<Task xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
                 <Triggers><LogonTrigger><UserId>PC\alice</UserId></LogonTrigger></Triggers>
                 <Principals><Principal id="Author"><UserId>S-1-5-21-1-2-3-1002</UserId></Principal></Principals>
                 <Actions><Exec><Command>x.exe</Command></Exec></Actions>
               </Task>"#,
        );
        assert_eq!(
            parsed.ok().and_then(|parsed| parsed.account).as_deref(),
            Some("S-1-5-21-1-2-3-1002")
        );
    }

    fn entry_for(file: TaskFile) -> Option<ScheduledTaskEntry> {
        task_entry(&context(), &file, &no_variables, &windows())
    }

    #[test]
    fn a_quoted_command_is_the_same_program_as_a_bare_one() {
        for execute in [
            r#""C:\Program Files\Demo\demo.exe""#,
            r"C:\Program Files\Demo\demo.exe",
            r#"  "C:\Program Files\Demo\demo.exe"  "#,
            r"c:\program files\demo\bin\other.exe",
        ] {
            let task = entry_for(task_with("Update", &[execute]));
            assert!(
                task.is_some_and(|task| !task.action_command.to_string_lossy().contains('"')),
                "{execute}"
            );
        }
        assert!(entry_for(task_with("Other", &[r#""C:\Program Files\Demos\x.exe""#])).is_none());
        assert!(
            entry_for(task_with(
                "Climbs out",
                &[r"C:\Program Files\Demo\..\..\Windows\x.exe"]
            ))
            .is_none(),
            "a parent step does not make a path the app's"
        );
    }

    #[test]
    fn a_task_with_two_programs_is_one_task_and_either_can_be_the_apps() {
        let tasks: Vec<ScheduledTaskEntry> = [
            task_with(
                "Update",
                &[r"C:\Windows\helper.exe", r"C:\Program Files\Demo\demo.exe"],
            ),
            task_with("UPDATE", &[r"C:\Program Files\Demo\second.exe"]),
            task_with("Other", &[r"C:\Program Files\Demo\demo.exe"]),
            task_with("Neither", &[r"C:\Windows\helper.exe"]),
        ]
        .into_iter()
        .filter_map(entry_for)
        .collect();
        let tasks = one_entry_per_task(tasks);
        let names: Vec<&str> = tasks.iter().map(|task| task.task_name.as_str()).collect();
        assert_eq!(names, ["Update", "Other"]);
        assert_eq!(
            tasks[0].action_command,
            PathBuf::from(r"C:\Program Files\Demo\demo.exe"),
            "the program that matched is the one it is known by"
        );
    }

    const SAMPLE_TASK_XML: &str = r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><LogonTrigger><Enabled>true</Enabled></LogonTrigger></Triggers>
  <Principals>
    <Principal id="Author"><UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel></Principal>
  </Principals>
  <Actions Context="Author">
    <Exec>
      <Command>C:\Windows\helper.exe</Command>
    </Exec>
    <Exec>
      <Command>C:\Program Files\Demo\demo.exe</Command>
      <Arguments>/run</Arguments>
      <WorkingDirectory>C:\Program Files\Demo</WorkingDirectory>
    </Exec>
    <ComHandler><ClassId>{00000000-0000-0000-0000-000000000000}</ClassId></ComHandler>
  </Actions>
</Task>"#;

    #[test]
    fn parses_task_xml_fields_ignoring_namespace() -> Result<(), String> {
        let parsed = parse_task_xml(SAMPLE_TASK_XML)?;
        assert_eq!(
            parsed.actions,
            vec![
                TaskAction {
                    command: r"C:\Windows\helper.exe".to_owned(),
                    arguments: None,
                    working_directory: None,
                },
                TaskAction {
                    command: r"C:\Program Files\Demo\demo.exe".to_owned(),
                    arguments: Some("/run".to_owned()),
                    working_directory: Some(r"C:\Program Files\Demo".to_owned()),
                },
            ]
        );
        assert_eq!(parsed.run_level.as_deref(), Some("HighestAvailable"));
        assert_eq!(parsed.account.as_deref(), Some("S-1-5-18"));
        assert_eq!(parsed.trigger_summary.as_deref(), Some("LogonTrigger"));
        Ok(())
    }

    #[test]
    fn a_comment_in_a_command_does_not_hide_what_the_task_scheduler_reads() -> Result<(), String> {
        let parsed = parse_task_xml(
            r"<Task><Actions><Exec><Command>C:\Program Files\De<!-- x -->mo\demo.exe</Command></Exec></Actions></Task>",
        )?;
        assert_eq!(parsed.actions[0].command, r"C:\Program Files\Demo\demo.exe");
        Ok(())
    }

    #[test]
    fn derives_task_name_and_path_from_file_location() {
        let root = Path::new(r"E:\Windows\System32\Tasks");
        assert_eq!(
            task_name_and_path(root, Path::new(r"E:\Windows\System32\Tasks\Vendor\Update")),
            ("Update".to_owned(), r"\Vendor\".to_owned())
        );
        assert_eq!(
            task_name_and_path(root, Path::new(r"E:\Windows\System32\Tasks\GoogleUpdate")),
            ("GoogleUpdate".to_owned(), "\\".to_owned())
        );
    }

    #[test]
    fn a_path_in_a_definition_is_read_as_its_own_pc_meant_it() {
        let expand = |text: &str| text.replace("%ProgramFiles%", r"C:\Program Files");
        assert_eq!(
            task_path_of(r"%SystemRoot%\System32\svc.exe", &expand, &windows()),
            PathBuf::from(r"C:\Windows\System32\svc.exe")
        );
        assert_eq!(
            task_path_of(r"\SystemRoot\System32\svc.exe", &expand, &windows()),
            PathBuf::from(r"C:\Windows\System32\svc.exe")
        );
        assert_eq!(
            task_path_of(r#""%ProgramFiles%\Demo\demo.exe""#, &expand, &windows()),
            PathBuf::from(r"C:\Program Files\Demo\demo.exe")
        );
        assert_eq!(
            task_path_of(r"C:\Program Files\Demo\demo.exe", &expand, &windows()),
            PathBuf::from(r"C:\Program Files\Demo\demo.exe")
        );
    }

    #[test]
    fn classifies_highest_or_system_tasks_as_admin_only() {
        assert!(task_requires_admin(Some("Highest"), Some("user")));
        assert!(task_requires_admin(Some("1"), Some("user")));
        assert!(task_requires_admin(Some("HighestAvailable"), Some("user")));
        assert!(task_requires_admin(Some("Limited"), Some("SYSTEM")));
        assert!(task_requires_admin(
            Some("LeastPrivilege"),
            Some("S-1-5-18")
        ));
        assert!(!task_requires_admin(Some("Limited"), Some("DOMAIN\\user")));
        assert!(!task_requires_admin(None, None));
    }

    const NON_ASCII_TASK: &str = r"<?xml version='1.0'?><Task><Actions><Exec><Command>C:\Größe 日本\a.exe</Command></Exec></Actions></Task>";
    const NON_ASCII_COMMAND: &str = r"C:\Größe 日本\a.exe";

    fn with_bom(bom: &[u8], units: impl Iterator<Item = [u8; 2]>) -> Vec<u8> {
        let mut bytes = bom.to_vec();
        for unit in units {
            bytes.extend_from_slice(&unit);
        }
        bytes
    }

    #[test]
    fn every_encoding_a_task_comes_in_reads_the_same() -> Result<(), String> {
        let units = || NON_ASCII_TASK.encode_utf16();
        for (label, bytes) in [
            (
                "UTF-16 with a mark, as the Task Scheduler writes",
                with_bom(&UTF16_LE_BOM, units().map(u16::to_le_bytes)),
            ),
            (
                "UTF-16 big-endian with a mark",
                with_bom(&UTF16_BE_BOM, units().map(u16::to_be_bytes)),
            ),
            (
                "UTF-16 with no mark",
                with_bom(&[], units().map(u16::to_le_bytes)),
            ),
            (
                "UTF-16 big-endian with no mark",
                with_bom(&[], units().map(u16::to_be_bytes)),
            ),
            (
                "UTF-8 with a mark",
                [&UTF8_BOM[..], NON_ASCII_TASK.as_bytes()].concat(),
            ),
            ("UTF-8", NON_ASCII_TASK.as_bytes().to_vec()),
        ] {
            let text = decode_task_xml(&bytes)?;
            assert_eq!(text, NON_ASCII_TASK, "{label}");
            assert_eq!(
                parse_task_xml(&text)?.actions[0].command,
                NON_ASCII_COMMAND,
                "{label}"
            );
        }
        Ok(())
    }

    #[test]
    fn text_that_is_not_what_it_says_is_not_read_as_something_else() {
        let mut odd = with_bom(
            &UTF16_LE_BOM,
            "<Task/>".encode_utf16().map(u16::to_le_bytes),
        );
        odd.push(0);
        assert!(decode_task_xml(&odd).is_err());
        // A surrogate with no other half.
        let broken = with_bom(&UTF16_LE_BOM, [[0x00, 0xD8], [b'<', 0]].into_iter());
        assert!(decode_task_xml(&broken).is_err());
        // Latin-1, which is not UTF-8.
        assert!(decode_task_xml(b"<Task>Gr\xF6\xDFe</Task>").is_err());
        assert_eq!(decode_task_xml(b""), Ok(String::new()));
    }

    /// The whole of it, in a folder that stands in for a PC's: JSON through PowerShell lost every
    /// task over one that broke it, and no file here can do that.
    #[test]
    fn a_task_that_cannot_be_read_takes_no_other_with_it() -> std::io::Result<()> {
        let work = tempfile::tempdir()?;
        let root = work.path().join("Tasks");
        std::fs::create_dir_all(root.join(r"Vendor\Deep"))?;
        let write_utf16 = |path: PathBuf, text: &str| {
            std::fs::write(
                path,
                with_bom(&UTF16_LE_BOM, text.encode_utf16().map(u16::to_le_bytes)),
            )
        };
        write_utf16(root.join("Plain"), SAMPLE_TASK_XML)?;
        write_utf16(root.join(r"Vendor\Größe 日本"), NON_ASCII_TASK)?;
        write_utf16(
            root.join(r"Vendor\Deep\Newline in a value"),
            "<Task><Actions><Exec><Command>C:\\a.exe</Command><Arguments>--x \"y\"\r\n\u{1}?\
             </Arguments></Exec></Actions></Task>"
                .replace('\u{1}', "")
                .as_str(),
        )?;
        write_utf16(root.join("Not XML"), "this is not a task <")?;
        std::fs::write(root.join("Broken encoding"), b"\xFF\xFE\x00\xD8")?;
        std::fs::write(root.join("Not text"), b"\x80\x81\x82")?;
        std::fs::write(
            root.join("Too large"),
            vec![b' '; MAX_TASK_FILE_BYTES as usize + 1],
        )?;

        let (files, warnings) = read_task_files(&root);
        let names: Vec<String> = files
            .iter()
            .map(|file| format!("{}{}", file.task_path, file.task_name))
            .collect();
        assert_eq!(
            names,
            [
                r"\Plain",
                r"\Vendor\Größe 日本",
                r"\Vendor\Deep\Newline in a value"
            ]
        );
        assert_eq!(files[1].actions[0].command, NON_ASCII_COMMAND);
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        for warning in &warnings {
            assert_eq!(warning.code, "scheduled_task_unreadable");
            assert_eq!(warning.severity, WarningSeverity::Warning);
            assert!(warning.source.is_some());
        }
        Ok(())
    }

    #[test]
    fn a_task_is_not_read_through_a_link() -> std::io::Result<()> {
        let work = tempfile::tempdir()?;
        let root = work.path().join("Tasks");
        let elsewhere = work.path().join("elsewhere");
        std::fs::create_dir_all(&root)?;
        std::fs::create_dir_all(&elsewhere)?;
        std::fs::write(elsewhere.join("Theirs"), SAMPLE_TASK_XML)?;
        std::fs::write(root.join("Own"), SAMPLE_TASK_XML)?;
        let made = hidden_command("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(root.join("Linked"))
            .arg(&elsewhere)
            .output()?;
        assert!(made.status.success());
        let (files, warnings) = read_task_files(&root);
        let names: Vec<&str> = files.iter().map(|file| file.task_name.as_str()).collect();
        assert_eq!(names, ["Own"]);
        assert!(warnings.is_empty(), "{warnings:?}");
        Ok(())
    }
}
