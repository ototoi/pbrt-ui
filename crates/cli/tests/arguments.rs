use serde_json::{Value, json};
use std::process::{Command, Output};

fn ctl(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pbrt-ui-ctl"))
        .args(args)
        .output()
        .expect("run pbrt-ui-ctl")
}

#[test]
fn help_and_version_work_without_an_endpoint() {
    let help = ctl(&["project", "view", "--help"]);
    assert!(help.status.success());
    assert!(help.stderr.is_empty());
    let help: Value = serde_json::from_slice(&help.stdout).unwrap();
    assert!(
        help["usage"].as_str().unwrap().contains("project view")
            || help["usage"].as_str().unwrap().contains("view [JSON]")
    );
    assert!(
        help["query_options"]
            .as_array()
            .unwrap()
            .contains(&json!("--up +X|-X|+Y|-Y|+Z|-Z"))
    );
    let usage = help["usage"].as_str().unwrap();
    assert!(
        !usage.contains("view [JSON] [--mode solid|normal|wireframe|lit] [--size WxH] [--time T]")
    );
    assert!(usage.contains("export DIR [--scene ID] [--timeline ID --time T]"));
    assert!(
        help["query_options"]
            .as_array()
            .unwrap()
            .contains(&json!("--time T"))
    );
    assert!(
        help["query_options"]
            .as_array()
            .unwrap()
            .contains(&json!("--timeline ID"))
    );

    let version = ctl(&["--version"]);
    assert!(version.status.success());
    assert!(version.stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&version.stdout).unwrap(),
        json!({"version": env!("CARGO_PKG_VERSION")})
    );
}

#[test]
fn option_errors_keep_the_client_error_envelope() {
    let output = ctl(&["project", "state", "--unknown"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "client_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--unknown")
    );
}

#[test]
fn view_time_option_points_to_animation_seek() {
    let output = ctl(&["project", "view", "--time", "0.5"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "client_error");
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains("animation seek"), "{message}");
    assert!(message.contains("animation.seek"), "{message}");
}

#[test]
fn timeline_export_options_pass_argument_validation() {
    for args in [
        &[
            "project",
            "export",
            "/tmp/export",
            "--timeline",
            "00000000-0000-0000-0000-000000000000",
            "--time",
            "0.5",
        ][..],
        &["project", "export", "/tmp/export", "--time", "0.5"][..],
    ] {
        let output = ctl(args);
        assert!(!output.status.success(), "{args:?} unexpectedly succeeded");
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        let message = error["error"]["message"].as_str().unwrap_or_default();
        assert!(
            !message.contains("query options apply")
                && !message.contains("wrong number of command arguments"),
            "{args:?} was rejected by argument validation: {message}"
        );
    }
}

#[test]
fn pick_rejects_export_only_timeline_options() {
    for args in [
        &[
            "project",
            "pick",
            "0.5",
            "0.5",
            "--timeline",
            "00000000-0000-0000-0000-000000000000",
        ][..],
        &["project", "pick", "0.5", "0.5", "--time", "0.5"][..],
    ] {
        let output = ctl(args);
        assert!(!output.status.success(), "{args:?} unexpectedly succeeded");
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["error"]["code"], "client_error");
        let message = error["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains("query options apply"), "{message}");
    }
}

#[test]
fn playback_subcommands_pass_argument_validation() {
    for args in [
        &["animation", "play"][..],
        &["animation", "play", "--loop"][..],
        &["animation", "pause"][..],
        &["animation", "advance", "0"][..],
        &[
            "animation",
            "render-sequence",
            "00000000-0000-0000-0000-000000000000",
            "/tmp/frames",
            "--format",
            "png",
            "--frames",
            "0:3",
        ][..],
    ] {
        let output = ctl(args);
        assert!(!output.status.success(), "{args:?} unexpectedly succeeded");
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        let message = error["error"]["message"].as_str().unwrap_or_default();
        assert!(
            !message.contains("unknown animation subcommand")
                && !message.contains("wrong number of command arguments"),
            "{args:?} was rejected by argument validation: {message}"
        );
    }
}

#[test]
fn render_sequence_rejects_bad_format_and_frame_range_syntax() {
    for args in [
        &[
            "animation",
            "render-sequence",
            "00000000-0000-0000-0000-000000000000",
            "/tmp/f",
            "--format",
            "jpg",
        ][..],
        &[
            "animation",
            "render-sequence",
            "00000000-0000-0000-0000-000000000000",
            "/tmp/f",
            "--frames",
            "0-3",
        ][..],
    ] {
        let output = ctl(args);
        assert!(!output.status.success());
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["error"]["code"], "client_error");
    }
}

#[test]
fn capture_takes_a_known_mode_and_a_number_of_samples() {
    let message = |args: &[&str]| {
        let output = ctl(&[&["project", "capture"], args].concat());
        assert!(!output.status.success());
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        error["error"]["message"].as_str().unwrap().to_owned()
    };
    // Valid options get as far as asking for a host.
    let valid = message(&["--mode", "path_trace", "--samples", "16", "--no-denoise"]);
    assert!(valid.contains("--endpoint"), "{valid}");
    let samples = message(&["--samples", "many"]);
    assert!(samples.contains("invalid samples"), "{samples}");
}
