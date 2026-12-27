//! Drives the real screen headlessly. Set `WAM_UI_PREVIEW_DIR` to also write a PNG
//! of each state, for checking the design without touching a live window.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

use winappmigrator_core::space::DriveRoom;
use winappmigrator_core::{
    AppArchitecture, BuildStep, InstallScope, InstalledApp, PackageResult, ProfileChoice,
    ProfilePicker, ProfileRow, RoomCheck, SourceIdentity, VerificationReport, Warning,
    WarningSeverity,
};

use winappmigrator_ui::window::Opening;

use crate::theme::{Role, ThemeMode};
use crate::views::{compare_versions, outcome_summary, star_button};
use crate::{
    BuildProgress, InventoryState, MigrationOutcome, OperationState, WinAppMigratorApp, fonts_dir,
    theme,
};

const PREVIEW_DIR_VARIABLE: &str = "WAM_UI_PREVIEW_DIR";

fn sample_app(name: &str, publisher: &str, version: &str, scope: InstallScope) -> InstalledApp {
    InstalledApp {
        display_name: name.to_owned(),
        publisher: Some(publisher.to_owned()),
        version: Some(version.to_owned()),
        install_location: Some(PathBuf::from(format!(r"C:\Program Files\{name}"))),
        uninstall_string: None,
        main_executable: None,
        registry_source_path: String::new(),
        architecture: AppArchitecture::X64,
        install_scope: scope,
        owner_profile: None,
    }
}

fn sample_apps() -> Vec<InstalledApp> {
    vec![
        sample_app(
            "Contoso Notes",
            "Contoso Ltd.",
            "11.4.2",
            InstallScope::PerUser,
        ),
        sample_app(
            "Fabrikam Data Sync",
            "Fabrikam Inc.",
            "1.7.3",
            InstallScope::PerMachine,
        ),
        sample_app(
            "Northwind Photo Kit with an unusually long product name that cannot fit in its column",
            "Northwind Media",
            "6.1.0",
            InstallScope::PerMachine,
        ),
        sample_app(
            "Tailspin Toolbar",
            "Tailspin Toys",
            "9.11.0",
            InstallScope::PerMachine,
        ),
        sample_app(
            "Wide World Importer",
            "Wide World Importers",
            "10.2.0",
            InstallScope::PerUser,
        ),
    ]
}

pub(crate) fn sample_outcome(warnings: Vec<Warning>, package_valid: bool) -> MigrationOutcome {
    MigrationOutcome {
        app_name: "Fabrikam Data Sync".to_owned(),
        package: PackageResult {
            package_root: PathBuf::from(r"C:\staging"),
            manifest_path: PathBuf::from(r"C:\staging\manifest.json"),
            reports_dir: PathBuf::from(r"C:\staging\reports"),
            files_copied: 1290,
            warnings,
            self_extracting_archive_path: Some(PathBuf::from(
                r"C:\Users\You\WinAppMigrator\Fabrikam Data Sync\Fabrikam_Data_Sync_installer.exe",
            )),
            data_file_path: None,
        },
        verification: VerificationReport {
            schema_version: String::new(),
            verified_at_utc: String::new(),
            package_root: PathBuf::from(r"C:\staging"),
            target_root: None,
            package_valid,
            restore_valid: None,
            items: Vec::new(),
            warnings: Vec::new(),
            errors: Vec::new(),
            report_json: None,
            report_markdown: None,
        },
        installer_bytes: 412 * 1024 * 1024,
    }
}

pub(crate) fn sample_room() -> RoomCheck {
    RoomCheck {
        drives: vec![DriveRoom {
            drive: "C:".to_owned(),
            needed_bytes: 412 * 1024 * 1024,
            free_bytes: Some(356 * 1024 * 1024 * 1024),
            what_for: vec!["the installer"],
        }],
    }
}

pub(crate) fn copy_failure() -> Warning {
    Warning::new(
        "file_copy_failed",
        WarningSeverity::Warning,
        "Could not copy file into package: the file is in use.",
        Some(r"C:\Program Files\Fabrikam\engine.dll".to_owned()),
    )
}

/// A scan that finds what the sample app has, with nothing of the PC this runs on. It speaks the
/// language its test does, as a real scan speaks the one chosen in the app.
fn fake_scan() -> crate::ScanRunner {
    let language = winappmigrator_i18n::current();
    std::sync::Arc::new(move |options, _monitor| {
        winappmigrator_i18n::with_language(language, || match &options.selection {
            winappmigrator_core::AppSelection::InstalledApp(app) => {
                Ok(crate::ui_tests_footprint::sample_report(app))
            }
            winappmigrator_core::AppSelection::ExecutablePath(_) => Err(
                winappmigrator_core::WinAppMigratorError::InvalidInput("no such app".to_owned()),
            ),
        })
    })
}

fn loaded_app(mode: ThemeMode) -> impl FnOnce(&egui::Context) -> WinAppMigratorApp {
    move |ctx| {
        let mut app = WinAppMigratorApp::new(ctx.clone(), mode);
        app.apps = sample_apps();
        app.inventory_state = InventoryState::Loaded;
        app.stub_available = true;
        app.set_scan_runner(fake_scan());
        app
    }
}

pub(crate) fn harness_with(
    mode: ThemeMode,
    setup: impl FnOnce(&mut WinAppMigratorApp),
) -> Harness<'static, WinAppMigratorApp> {
    harness_sized(mode, egui::vec2(1240.0, 780.0), setup)
}

pub(crate) fn harness_sized(
    mode: ThemeMode,
    size: egui::Vec2,
    setup: impl FnOnce(&mut WinAppMigratorApp),
) -> Harness<'static, WinAppMigratorApp> {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx, &fonts_dir());
    let mut app = loaded_app(mode)(&ctx);
    setup(&mut app);

    let mut builder = Harness::builder();
    builder = builder.with_size(size);
    let builder = if preview_dir().is_some() {
        builder.wgpu()
    } else {
        builder
    };
    let mut harness = builder
        .with_context_setup(move |ctx| {
            theme::install_fonts(ctx, &fonts_dir());
            crate::Theme::new(mode).apply(ctx);
        })
        .build_ui_state(
            |ui, app: &mut WinAppMigratorApp| {
                // What a frame of the real window does before it draws.
                app.opening.settle(ui.ctx(), &mut app.theme);
                app.poll_workers();
                app.keep_scan_current();
                // The harness adds a margin around its UI. The real window has none.
                let window = ui.ctx().content_rect();
                ui.scope_builder(egui::UiBuilder::new().max_rect(window), |ui| app.draw(ui));
            },
            app,
        );
    harness.run_steps(3);
    harness
}

fn preview_dir() -> Option<PathBuf> {
    std::env::var_os(PREVIEW_DIR_VARIABLE).map(PathBuf::from)
}

/// Save a PNG of the current state when previews were asked for.
pub(crate) fn preview(harness: &mut Harness<'_, WinAppMigratorApp>, name: &str) {
    let Some(directory) = preview_dir() else {
        return;
    };
    harness.run_steps(2);
    let Ok(image) = harness.render() else {
        return;
    };
    let _ = std::fs::create_dir_all(&directory);
    let _ = image.save(directory.join(format!("{name}.png")));
}

pub(crate) fn select_first(app: &mut WinAppMigratorApp) {
    app.select_app(1);
    // The default comes from the real user profile, which has no place in a screenshot.
    app.output_dir = r"C:\Users\You\WinAppMigrator\Fabrikam Data Sync".to_owned();
}

/// [`select_first`], with the app looked at and found to have what the sample has.
pub(crate) fn select_first_looked_at(app: &mut WinAppMigratorApp) {
    select_first(app);
    crate::ui_tests_footprint::with_ready_scan(app);
}

#[test]
fn nothing_selected_invites_a_pick() {
    for (mode, name) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
        let mut harness = harness_with(mode, |_| {});
        assert!(harness.query_by_label("Pick an Application").is_some());
        assert!(harness.query_by_label("Create Installer").is_none());
        preview(&mut harness, &format!("empty-{name}"));
    }
}

#[test]
fn selected_app_offers_the_build() {
    for (mode, name) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
        let mut harness = harness_with(mode, select_first_looked_at);
        assert!(harness.query_by_label("Create Installer").is_some());
        assert!(
            harness
                .query_by_label_contains("License and Activation Data")
                .is_some()
        );
        preview(&mut harness, &format!("selected-{name}"));
    }
}

#[test]
fn a_drive_with_windows_7_says_which_and_what_becomes_of_its_apps() {
    for (mode, name) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
        let mut harness = harness_with(mode, |app| {
            app.set_source_for_tests(Path::new(r"E:\"));
            app.source_windows = Some(SourceIdentity {
                computer_name: None,
                windows_version: None,
                windows_build: Some(7601),
                architecture_name: Some("x86".to_owned()),
                product_name: Some("Windows 7 Professional".to_owned()),
                service_pack: Some("Service Pack 1".to_owned()),
            });
        });
        preview(&mut harness, &format!("windows-7-drive-{name}"));
        assert!(
            harness
                .query_by_label(r"E:\ · Windows 7 Professional Service Pack 1, 32-bit")
                .is_some()
        );
        assert!(
            harness
                .query_by_label_contains("so they go to Program Files (x86)")
                .is_some()
        );
        assert!(harness.query_by_label_contains("Disk Image").is_some());
    }
}

#[test]
fn a_drive_with_windows_11_needs_no_note() {
    let harness = harness_with(ThemeMode::Light, |app| {
        app.set_source_for_tests(Path::new(r"E:\"));
        app.source_windows = Some(SourceIdentity {
            computer_name: None,
            windows_version: None,
            windows_build: Some(26100),
            architecture_name: Some("AMD64".to_owned()),
            product_name: Some("Windows 10 Pro".to_owned()),
            service_pack: None,
        });
    });
    assert!(
        harness
            .query_by_label(r"E:\ · Windows 11 Pro, 64-bit")
            .is_some()
    );
    assert!(
        harness
            .query_by_label_contains("made for Windows 10 and 11")
            .is_none()
    );
}

fn profile_row(name: &str, is_default: bool) -> ProfileRow {
    ProfileRow {
        id: format!("id of {name}"),
        name: name.to_owned(),
        has_data: true,
        is_default,
    }
}

fn with_picker(app: &mut WinAppMigratorApp, picker: ProfilePicker) {
    select_first(app);
    app.picker_receiver = None;
    app.chosen_profile = picker.selected.clone();
    app.profile_picker = Some(picker);
}

#[test]
fn with_one_account_there_is_nothing_to_choose() {
    let mut harness = harness_with(ThemeMode::Dark, |app| {
        with_picker(
            app,
            ProfilePicker {
                rows: Vec::new(),
                selected: Some("id of alice".to_owned()),
                note: None,
            },
        );
        app.backup_user_data = true;
    });
    harness.run_steps(1);
    assert!(harness.query_by_label("Whose Data").is_none());
    assert_eq!(
        harness.state().profile_choice(),
        ProfileChoice::Profile("id of alice".to_owned())
    );
}

#[test]
fn accounts_with_data_can_be_chosen_between_and_a_build_goes_by_the_choice() {
    let picker = ProfilePicker {
        rows: vec![profile_row("alice", true), profile_row("bob", false)],
        selected: Some("id of alice".to_owned()),
        note: None,
    };
    let mut harness = harness_with(ThemeMode::Dark, |app| {
        with_picker(app, picker);
        app.backup_user_data = true;
    });
    harness.run_steps(1);
    assert!(harness.query_by_label("Whose Data").is_some());
    assert_eq!(
        harness.state().profile_choice(),
        ProfileChoice::Profile("id of alice".to_owned())
    );
    preview(&mut harness, "profiles-dark");

    harness.get_by_label("bob").click();
    harness.run_steps(2);
    assert_eq!(
        harness.state().profile_choice(),
        ProfileChoice::Profile("id of bob".to_owned())
    );
}

#[test]
fn the_choice_is_about_user_data_and_only_shows_with_it() {
    let picker = ProfilePicker {
        rows: vec![profile_row("alice", true), profile_row("bob", false)],
        selected: Some("id of alice".to_owned()),
        note: None,
    };
    let mut harness = harness_with(ThemeMode::Dark, |app| {
        with_picker(app, picker);
        app.backup_user_data = false;
    });
    harness.run_steps(1);
    assert!(harness.query_by_label("Whose Data").is_none());
}

#[test]
fn when_who_is_signed_in_cannot_be_told_that_is_said_and_no_one_is_assumed() {
    let picker = ProfilePicker {
        rows: vec![profile_row("alice", false), profile_row("bob", false)],
        selected: None,
        note: Some(
            "Could not tell who is signed in (no reason). Choose whose data to include.".to_owned(),
        ),
    };
    let mut harness = harness_with(ThemeMode::Dark, |app| {
        with_picker(app, picker);
        app.backup_user_data = true;
    });
    harness.run_steps(1);
    assert!(
        harness
            .query_by_label_contains("Could not tell who is signed in")
            .is_some()
    );
    assert_eq!(harness.state().profile_choice(), ProfileChoice::Nobody);
    preview(&mut harness, "profiles-unknown-dark");

    harness.get_by_label("alice").click();
    harness.run_steps(2);
    assert_eq!(
        harness.state().profile_choice(),
        ProfileChoice::Profile("id of alice".to_owned())
    );
}

#[test]
fn before_the_accounts_have_been_looked_at_a_build_goes_by_the_default() {
    let harness = harness_with(ThemeMode::Dark, select_first_looked_at);
    assert_eq!(harness.state().profile_choice(), ProfileChoice::Default);
}

#[test]
fn a_running_build_locks_the_selection() {
    // Selecting another row mid-build used to reset the state and re-enable the build
    // button, starting a second build that deleted the first one's staging folder.
    let mut harness = harness_with(ThemeMode::Dark, |app| {
        select_first_looked_at(app);
        app.migrate_state = OperationState::Running;
        app.build_progress = Some(BuildProgress::Build(BuildStep::Packing {
            done: 412,
            total: 1290,
            bytes_done: 90 * 1024 * 1024,
            bytes_total: 410 * 1024 * 1024,
        }));
        app.build_room = Some(sample_room());
    });
    assert!(harness.query_by_label("Create Installer").is_none());
    assert!(harness.query_by_label("Cancel").is_some());
    assert!(
        harness
            .query_by_label_contains("Reading and compressing files: 412 of 1,290")
            .is_some()
    );
    assert!(
        harness.query_by_label("356.0 GB").is_some(),
        "how much room there is is in the window, as the build itself found it"
    );
    preview(&mut harness, "building-dark");

    harness.state_mut().select_app(0);
    assert_eq!(harness.state().selected_app_index, Some(1));
}

#[test]
fn a_build_needs_a_full_output_path() {
    let mut harness = harness_with(ThemeMode::Dark, |app| {
        select_first(app);
        app.output_dir = r"relative\folder".to_owned();
    });
    harness.run_steps(1);
    assert!(!harness.state().output_dir_is_valid());
    assert!(
        harness
            .query_by_label_contains("Enter a full folder path")
            .is_some()
    );
    let button = harness.get_by_label("Create Installer");
    assert!(button.accesskit_node().is_disabled());
}

/// A person picking an app and clicking Create installer, with nothing of the window's work done for it:
/// the scan and the build are the real ones, on their own threads, as far as an installer on disk. Every
/// other test here gives it a scan or a build of its own, which is how the app came to fail every build
/// it was asked for, for a while, with all of its tests passing.
#[test]
fn a_person_who_picks_an_app_and_clicks_create_gets_an_installer()
-> Result<(), Box<dyn std::error::Error>> {
    const STEP: std::time::Duration = std::time::Duration::from_millis(25);
    const LONGEST: std::time::Duration = std::time::Duration::from_secs(180);
    let work = tempfile::tempdir()?;
    let app_folder = work.path().join("WAM Real Build");
    std::fs::create_dir_all(&app_folder)?;
    let program = app_folder.join("wam-real-build.exe");
    std::fs::copy(std::env::current_exe()?, &program)?;
    let stub = work.path().join("stub.bin");
    std::fs::write(&stub, b"a stub")?;
    let mut app = sample_app(
        "WAM Real Build",
        "WAM Test",
        "1.0.0",
        InstallScope::PerMachine,
    );
    app.install_location = Some(app_folder);
    app.main_executable = Some(program);
    let installers = work.path().join("installers");
    let stub_file = stub.clone();
    let mut harness = harness_with(ThemeMode::Dark, move |window| {
        window.apps = vec![app];
        window.set_scan_runner(std::sync::Arc::new(winappmigrator_core::scan_app));
        window.stub_for_tests = Some(winappmigrator_core::InstallerStub::File(stub_file));
    });
    harness.run_steps(2);
    harness.get_by_label_contains("WAM Real Build").click();
    harness.run_steps(2);
    assert_eq!(harness.state().selected_app_index, Some(0));
    // Where it would go by itself is that person's own folders. This much is typed.
    harness.state_mut().output_dir = installers.display().to_string();

    let started = std::time::Instant::now();
    while harness.state().ready_scan().is_none() {
        assert!(started.elapsed() < LONGEST, "the scan never finished");
        std::thread::sleep(STEP);
        harness.run_steps(1);
    }
    harness.run_steps(2);
    harness.get_by_label("Create Installer").click();
    harness.run_steps(1);
    assert!(
        harness.state().is_building(),
        "{:?}",
        harness.state().last_error
    );
    while harness.state().is_building() {
        assert!(started.elapsed() < LONGEST, "the build never finished");
        std::thread::sleep(STEP);
        harness.run_steps(1);
    }

    let window = harness.state();
    assert_eq!(window.last_error, None);
    let installer = window
        .last_outcome
        .as_ref()
        .and_then(|outcome| outcome.package.self_extracting_archive_path.clone())
        .ok_or("the build finished with no installer")?;
    assert!(installer.starts_with(&installers));
    let package = winappmigrator_core::EmbeddedPackage::open(&installer)?
        .ok_or("the installer has no package")?;
    assert!(!package.read_file("manifest.json")?.is_empty());
    assert!(!package.read_file("reports/scan_report.json")?.is_empty());
    assert!(!std::path::Path::new("reports").exists());
    Ok(())
}

#[test]
fn a_folder_chosen_for_installers_is_kept_for_the_next_app_until_an_apps_own_is_used() {
    let mut harness = harness_with(ThemeMode::Dark, |_| {});
    let app = harness.state_mut();
    app.select_app(1);
    let first = app.apps[1].display_name.clone();
    assert_eq!(app.output_dir, crate::default_output_for(&first));
    app.output_dir = r" D:\Installers ".to_owned();
    app.remember_the_output_folder(&first);
    assert_eq!(app.chosen_output.as_deref(), Some(r"D:\Installers"));
    app.select_app(0);
    assert_eq!(
        app.output_dir, r"D:\Installers",
        "the next app goes there too"
    );
    // Building in an app's own folder, however it is written, goes back to each having its own.
    let second = app.apps[0].display_name.clone();
    app.output_dir = format!("{}/", crate::default_output_for(&second).to_uppercase());
    app.remember_the_output_folder(&second);
    assert_eq!(app.chosen_output, None);
    app.select_app(1);
    assert_eq!(app.output_dir, crate::default_output_for(&first));
}

#[test]
fn the_first_time_it_takes_the_theme_windows_is_in_and_a_choice_stays() {
    let mut first = harness_with(ThemeMode::Dark, |app| {
        app.opening = Opening::new(crate::WINDOW_SIZES);
    });
    first.input_mut().system_theme = Some(egui::Theme::Light);
    first.run_steps(2);
    assert_eq!(first.state().theme.mode, ThemeMode::Light);

    let mut chosen = harness_with(ThemeMode::Dark, |app| {
        app.opening = Opening::new(crate::WINDOW_SIZES);
        app.toggle_theme();
        app.toggle_theme();
    });
    chosen.input_mut().system_theme = Some(egui::Theme::Light);
    chosen.run_steps(2);
    assert_eq!(chosen.state().theme.mode, ThemeMode::Dark);
}

#[test]
fn search_narrows_the_list() {
    let mut harness = harness_with(ThemeMode::Dark, |app| {
        app.app_search = "tailspin".to_owned();
    });
    assert!(
        harness
            .query_by_label_contains("Tailspin Toolbar")
            .is_some()
    );
    assert!(harness.query_by_label_contains("Contoso Notes").is_none());
    preview(&mut harness, "search-dark");

    harness.state_mut().app_search = "no such app".to_owned();
    harness.run_steps(2);
    assert!(harness.query_by_label("No Matching Applications").is_some());
    preview(&mut harness, "no-results-dark");
}

#[test]
fn a_clean_build_reads_as_success() {
    let outcome = sample_outcome(Vec::new(), true);
    assert!(outcome_summary(&outcome).0 == Role::Success);

    for (mode, name) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
        let mut harness = harness_with(mode, |app| {
            select_first_looked_at(app);
            app.migrate_state = OperationState::Completed;
            app.last_outcome = Some(sample_outcome(Vec::new(), true));
        });
        assert!(harness.query_by_label_contains("Installer ready").is_some());
        preview(&mut harness, &format!("done-{name}"));
    }
}

#[test]
fn a_star_is_asked_for_only_when_everything_went_right() {
    let asked_after = |outcome: fn() -> MigrationOutcome| {
        let harness = harness_with(ThemeMode::Dark, |app| {
            select_first_looked_at(app);
            app.migrate_state = OperationState::Completed;
            app.last_outcome = Some(outcome());
        });
        harness.query_by_label("Star on GitHub").is_some()
    };
    assert!(asked_after(|| sample_outcome(Vec::new(), true)));
    assert!(
        !asked_after(|| sample_outcome(vec![copy_failure()], true)),
        "files are missing from it"
    );
    assert!(
        !asked_after(|| sample_outcome(Vec::new(), false)),
        "it failed its hash check"
    );

    let harness = harness_with(ThemeMode::Dark, |app| {
        select_first_looked_at(app);
        app.migrate_state = OperationState::Failed;
        app.last_error = Some("It failed.".to_owned());
    });
    assert!(harness.query_by_label("Star on GitHub").is_none());
}

/// The button by itself, as clicking it in the window would open a browser.
#[test]
fn the_star_button_says_when_it_was_chosen() {
    let mut harness = Harness::new_ui_state(
        |ui, chosen: &mut bool| {
            *chosen |= star_button(ui, &theme::Theme::new(ThemeMode::Dark));
        },
        false,
    );
    theme::install_fonts(&harness.ctx, &crate::fonts_dir());
    harness.run();
    assert!(!*harness.state());
    harness.get_by_label("Star on GitHub").click();
    harness.run();
    assert!(*harness.state());
}

/// The last look over a package is about what a stranger could read, and it comes last of however
/// many warnings a build has. A green line above a closed list of them would hide it.
#[test]
fn what_a_package_still_says_of_who_it_came_from_cannot_be_missed() {
    let mut warnings: Vec<Warning> = (0..300)
        .map(|index| {
            Warning::new(
                "something_else",
                WarningSeverity::Info,
                format!("Something else {index}"),
                None,
            )
        })
        .collect();
    warnings.push(Warning::new(
        winappmigrator_core::account_traces::MENTIONS_CODE,
        WarningSeverity::Warning,
        "This package mentions an account's name in scheduled tasks (1).",
        None,
    ));
    let outcome = sample_outcome(warnings.clone(), true);
    assert!(outcome_summary(&outcome).0 == Role::Warning);

    let mut harness = harness_with(ThemeMode::Dark, |app| {
        select_first_looked_at(app);
        app.migrate_state = OperationState::Completed;
        app.last_outcome = Some(sample_outcome(warnings.clone(), true));
    });
    harness.run();
    assert!(harness.query_by_label_contains("Installer ready").is_none());
    assert!(
        harness
            .query_by_label_contains("This package mentions an account")
            .is_some(),
        "it is on the screen with nothing opened"
    );
    assert!(
        harness
            .query_by_label_contains("still says something of who it came from")
            .is_some()
    );
}

#[test]
fn a_build_too_big_for_one_file_says_its_two_files_must_stay_together() {
    let two_files = || {
        let mut outcome = sample_outcome(Vec::new(), true);
        outcome.package.data_file_path = Some(PathBuf::from(
            r"C:\Users\You\WinAppMigrator\Fabrikam Data Sync\Fabrikam_Data_Sync_installer.wamdata",
        ));
        outcome.installer_bytes = 6 * 1024 * 1024 * 1024;
        outcome
    };
    for (mode, name) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
        let mut harness = harness_with(mode, |app| {
            select_first_looked_at(app);
            app.migrate_state = OperationState::Completed;
            app.last_outcome = Some(two_files());
        });
        assert!(
            harness
                .query_by_label_contains("have to stay together")
                .is_some()
        );
        assert_eq!(
            harness
                .query_all_by_label_contains("Fabrikam_Data_Sync_installer.wamdata")
                .count(),
            2,
            "in what it says, and as a path of its own"
        );
        preview(&mut harness, &format!("done-two-files-{name}"));
    }
    // And a build of one file does not bring it up.
    let harness = harness_with(ThemeMode::Dark, |app| {
        select_first(app);
        app.migrate_state = OperationState::Completed;
        app.last_outcome = Some(sample_outcome(Vec::new(), true));
    });
    assert!(
        harness
            .query_by_label_contains("have to stay together")
            .is_none()
    );
}

#[test]
fn a_partial_build_does_not_read_as_success() {
    let outcome = sample_outcome(vec![copy_failure(), copy_failure()], true);
    let (role, message) = outcome_summary(&outcome);
    assert!(role == Role::Warning);
    assert!(message.contains("2 files"), "{message}");

    let mut harness = harness_with(ThemeMode::Dark, |app| {
        select_first_looked_at(app);
        app.migrate_state = OperationState::Completed;
        app.last_outcome = Some(sample_outcome(vec![copy_failure()], true));
    });
    assert!(
        harness
            .query_by_label_contains("could not be captured")
            .is_some()
    );
    preview(&mut harness, "partial-dark");
}

#[test]
fn files_gone_since_the_app_was_looked_at_are_said_to_be() {
    let gone = Warning::new(
        "file_gone_since_it_was_looked_at",
        WarningSeverity::Warning,
        "This was there when the app was looked at and is gone now.",
        Some(r"C:\Program Files\Fabrikam\engine.dll".to_owned()),
    );
    let outcome = sample_outcome(vec![gone.clone()], true);
    let (role, message) = outcome_summary(&outcome);
    assert!(role == Role::Warning);
    assert!(message.contains("1 file was gone"), "{message}");

    let outcome = sample_outcome(vec![gone, copy_failure()], true);
    let (role, message) = outcome_summary(&outcome);
    assert!(role == Role::Warning);
    assert!(message.contains("2 files"), "{message}");
}

#[test]
fn a_failed_hash_check_says_not_to_use_the_installer() {
    let outcome = sample_outcome(Vec::new(), false);
    let (role, message) = outcome_summary(&outcome);
    assert!(role == Role::Danger);
    assert!(message.contains("Do not use"), "{message}");
}

#[test]
fn failed_and_cancelled_builds_explain_themselves() {
    let mut harness = harness_with(ThemeMode::Dark, |app| {
        select_first(app);
        app.migrate_state = OperationState::Failed;
        app.last_error = Some("I/O failed for D:\\Out: access is denied".to_owned());
    });
    assert!(
        harness
            .query_by_label_contains("access is denied")
            .is_some()
    );
    assert!(harness.query_by_label("Copy Error").is_some());
    assert!(
        harness.query_by_label("Log").is_none(),
        "there is no log to point at"
    );
    preview(&mut harness, "failed-dark");

    let harness = harness_with(ThemeMode::Dark, |app| {
        select_first(app);
        app.migrate_state = OperationState::Failed;
        app.last_error = Some("It failed.".to_owned());
        app.log_file = Some(PathBuf::from(
            r"C:\ProgramData\WinAppMigrator\logs\app-1.log",
        ));
    });
    assert!(harness.query_by_label_contains("app-1.log").is_some());

    let harness = harness_with(ThemeMode::Dark, |app| {
        select_first(app);
        app.migrate_state = OperationState::Cancelled;
    });
    assert!(harness.query_by_label_contains("Build cancelled").is_some());
}

/// The window speaks the language in use, from its title down, and offers the others.
#[test]
fn the_window_speaks_the_language_in_use() {
    winappmigrator_i18n::with_language(&winappmigrator_i18n::PSEUDO_LONG, || {
        let harness = harness_with(ThemeMode::Dark, |_| {});
        let title = winappmigrator_i18n::t!("app-name");
        assert!(winappmigrator_i18n::is_marked(&title), "{title}");
        assert!(harness.query_by_label(&title).is_some(), "{title}");
        assert!(
            harness.query_by_label("WinAppMigrator").is_none(),
            "the title is not left in English"
        );
        assert!(
            harness
                .query_by_role(egui::accesskit::Role::ComboBox)
                .is_some(),
            "the Language menu is in the header"
        );
    });
}

#[test]
fn versions_sort_by_number_not_by_text() {
    assert_eq!(compare_versions("9.11.0", "10.2.0"), Ordering::Less);
    assert_eq!(compare_versions("1.7.3", "1.7.3"), Ordering::Equal);
    assert_eq!(compare_versions("2.0", "1.99"), Ordering::Greater);
}
