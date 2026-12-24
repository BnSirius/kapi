//! Exercise the installed CLI entry point using only synthetic paths and file contents.
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

const SENTINEL: &str = "SECRET_SENTINEL_999";

fn doctor(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kapi"));
    command
        .arg("doctor")
        .env_clear()
        .env("HOME", home)
        .env("XDG_CONFIG_DIRS", home.join("etc-xdg"))
        .env("KAPI_LIBEXEC_DIR", home.join("libexec"))
        .env("PATH", home.join("bin"));
    command
}

fn report(output: Output, exit_code: i32) -> Value {
    assert_eq!(output.status.code(), Some(exit_code), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert!(!String::from_utf8_lossy(&output.stdout).contains(SENTINEL));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["ok"], exit_code == 0);
    assert_eq!(report["version"], kapi_server::VERSION);
    assert_eq!(report.as_object().unwrap().len(), 3);
    let checks = report["checks"].as_array().unwrap();
    let ids = ["version", "data_dir", "vault", "desktop_app", "autostart"];
    assert_eq!(checks.len(), ids.len());
    for (check, id) in checks.iter().zip(ids) {
        assert_eq!(check.as_object().unwrap().len(), 3);
        assert_eq!(check["id"], id);
        assert!(matches!(
            check["status"].as_str(),
            Some("ok" | "warn" | "error")
        ));
        assert!(!check["detail"].as_str().unwrap().is_empty());
    }
    report
}

fn check<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["id"] == id)
        .unwrap()
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn missing_default_directory_warns_without_creating_anything() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join(".local/share/kapi");
    let output = doctor(home.path()).arg("--json").output().unwrap();
    let report = report(output, 0);
    assert_eq!(check(&report, "data_dir")["status"], "warn");
    assert_eq!(check(&report, "vault")["status"], "warn");
    assert!(!data.exists());
    assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
}

#[test]
fn empty_directory_is_left_empty() {
    let data = tempfile::tempdir().unwrap();
    let output = doctor(data.path())
        .env("KAPI_DATA_DIR", data.path())
        .arg("--json")
        .output()
        .unwrap();
    let report = report(output, 0);
    assert_eq!(check(&report, "vault")["status"], "warn");
    assert_eq!(fs::read_dir(data.path()).unwrap().count(), 0);
}

#[test]
fn complete_private_vault_exposes_no_contents_or_paths() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join(SENTINEL);
    fs::create_dir(&data).unwrap();
    set_mode(&data, 0o700);
    for name in [kapi_store::KEYFILE_NAME, "kapi.db"] {
        fs::write(data.join(name), SENTINEL).unwrap();
    }
    let output = doctor(home.path())
        .env("KAPI_DATA_DIR", home.path().join("missing"))
        .arg(format!("--data-dir={}", data.display()))
        .arg("--json")
        .output()
        .unwrap();
    let report = report(output, 0);
    assert_eq!(check(&report, "version")["status"], "ok");
    assert_eq!(check(&report, "data_dir")["status"], "ok");
    assert_eq!(check(&report, "vault")["status"], "ok");
    assert_eq!(fs::read_dir(&data).unwrap().count(), 2);
    for name in [kapi_store::KEYFILE_NAME, "kapi.db"] {
        assert_eq!(fs::read_to_string(data.join(name)).unwrap(), SENTINEL);
    }
}

#[test]
fn broad_directory_permissions_warn() {
    let home = tempfile::tempdir().unwrap();
    set_mode(home.path(), 0o755);
    let output = doctor(home.path())
        .arg("--data-dir")
        .arg(home.path())
        .arg("--json")
        .output()
        .unwrap();
    let report = report(output, 0);
    assert_eq!(check(&report, "data_dir")["status"], "warn");
}

#[test]
fn partial_vault_is_an_error_in_both_output_formats() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(kapi_store::KEYFILE_NAME), SENTINEL).unwrap();
    let mut command = doctor(dir.path());
    command.env("KAPI_DATA_DIR", dir.path());

    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty());
    let output = String::from_utf8(output.stdout).unwrap();
    assert!(!output.contains(SENTINEL));
    assert!(output.contains("[HATA] Kasa"));
    assert!(output.lines().last().unwrap().starts_with("Özet"));

    let report = report(command.arg("--json").output().unwrap(), 1);
    assert_eq!(check(&report, "vault")["status"], "error");
    assert!(!dir.path().join("kapi.db").exists());
}

#[test]
fn file_in_place_of_data_directory_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let data_path = dir.path().join("kasa");
    fs::write(&data_path, SENTINEL).unwrap();
    let output = doctor(dir.path())
        .env("KAPI_DATA_DIR", data_path)
        .arg("--json")
        .output()
        .unwrap();
    let report = report(output, 1);
    assert_eq!(check(&report, "data_dir")["status"], "error");
}

#[test]
fn desktop_checks_respect_the_helper_dir_path_and_config_home() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let config = home.join("config");
    fs::create_dir_all(config.join("autostart")).unwrap();
    fs::write(config.join("autostart/kapi.desktop"), SENTINEL).unwrap();

    let mut command = doctor(home);
    command.env("XDG_CONFIG_HOME", &config).arg("--json");
    let initial = report(command.output().unwrap(), 0);
    assert_eq!(check(&initial, "autostart")["detail"], "Etkin.");
    assert_eq!(check(&initial, "desktop_app")["status"], "warn");

    for helper_dir in ["libexec", "bin"] {
        let helper = home.join(helper_dir);
        fs::create_dir(&helper).unwrap();
        let app = helper.join("kapi-app");
        fs::write(&app, SENTINEL).unwrap();
        set_mode(&app, 0o700);
        let found = report(command.output().unwrap(), 0);
        assert_eq!(check(&found, "desktop_app")["status"], "ok");
        fs::remove_file(app).unwrap();
    }
}

#[test]
fn unknown_flag_and_empty_data_dir_use_exit_code_two() {
    let home = tempfile::tempdir().unwrap();
    for args in [
        vec!["--json", "--unknown"],
        vec!["--data-dir="],
        vec!["--data-dir", ""],
    ] {
        let output = doctor(home.path()).args(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
    }
    assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
}

#[test]
fn autostart_honours_hidden_override_and_system_entry() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let config = home.join("config");
    let sys_xdg = home.join("etc-xdg");
    fs::create_dir_all(sys_xdg.join("autostart")).unwrap();
    fs::write(
        sys_xdg.join("autostart/kapi.desktop"),
        "[Desktop Entry]\nExec=kapi\n",
    )
    .unwrap();

    // System-wide entry counts as enabled when user has not overridden it.
    let enabled = report(
        doctor(home)
            .env("XDG_CONFIG_HOME", &config)
            .arg("--json")
            .output()
            .unwrap(),
        0,
    );
    assert_eq!(check(&enabled, "autostart")["detail"], "Etkin.");

    // User Hidden=true disables the system-wide entry.
    fs::create_dir_all(config.join("autostart")).unwrap();
    fs::write(
        config.join("autostart/kapi.desktop"),
        "[Desktop Entry]\nHidden=true\n",
    )
    .unwrap();
    let hidden = report(
        doctor(home)
            .env("XDG_CONFIG_HOME", &config)
            .arg("--json")
            .output()
            .unwrap(),
        0,
    );
    assert_eq!(check(&hidden, "autostart")["detail"], "Kapalı.");
}

#[test]
fn autostart_ignores_relative_config_home() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let relative = home.join("relative/config");
    fs::create_dir_all(relative.join("autostart")).unwrap();
    fs::write(
        relative.join("autostart/kapi.desktop"),
        "[Desktop Entry]\nExec=kapi\n",
    )
    .unwrap();

    let res = report(
        doctor(home)
            .current_dir(home)
            .env("XDG_CONFIG_HOME", "relative/config")
            .arg("--json")
            .output()
            .unwrap(),
        0,
    );
    assert_eq!(check(&res, "autostart")["detail"], "Kapalı.");
}

#[test]
fn autostart_system_dir_hidden_blocks_lower_priority_system_dir() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let sys1 = home.join("sys1");
    let sys2 = home.join("sys2");
    fs::create_dir_all(sys1.join("autostart")).unwrap();
    fs::create_dir_all(sys2.join("autostart")).unwrap();
    fs::write(
        sys1.join("autostart/kapi.desktop"),
        "[Desktop Entry]\nHidden=true\n",
    )
    .unwrap();
    fs::write(
        sys2.join("autostart/kapi.desktop"),
        "[Desktop Entry]\nExec=kapi\n",
    )
    .unwrap();

    let config_dirs = format!("{}:{}", sys1.display(), sys2.display());
    let res = report(
        doctor(home)
            .env("XDG_CONFIG_DIRS", config_dirs)
            .arg("--json")
            .output()
            .unwrap(),
        0,
    );
    assert_eq!(check(&res, "autostart")["detail"], "Kapalı.");
}
