// =============================================================================
//    Copyright (c) 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

//! Exercises public ffprobe classification, runner configuration, and failure
//! behavior.

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use qubit_command::CommandRunner;
use qubit_config::Config;
#[cfg(unix)]
use qubit_local_files::LocalFileSystem;
#[cfg(unix)]
use qubit_local_files::options::LocalTempDirectoryOptions;
use qubit_mime::CONFIG_COMMAND_OUTPUT_MAX_BYTES;
use qubit_mime::CONFIG_COMMAND_TIMEOUT;
use qubit_mime::CONFIG_MEDIA_STREAM_MAX_STAGING_SIZE;
use qubit_mime::DEFAULT_COMMAND_TIMEOUT;
use qubit_mime::FfprobeCommandMediaStreamClassifier;
#[cfg(unix)]
use qubit_mime::FileBasedMediaStreamClassifier;
#[cfg(unix)]
use qubit_mime::MediaStreamClassifier;
use qubit_mime::MediaStreamType;
use qubit_mime::MimeConfig;
#[cfg(unix)]
use qubit_mime::MimeError;

use crate::api::mime_config_tests::mime_config_test_lock;

#[test]
fn test_classify_stream_listing_maps_ffprobe_output() {
    assert_eq!(
        MediaStreamType::VideoWithAudio,
        FfprobeCommandMediaStreamClassifier::classify_stream_listing("video\naudio\n")
    );
    assert_eq!(
        MediaStreamType::VideoOnly,
        FfprobeCommandMediaStreamClassifier::classify_stream_listing("video\n")
    );
    assert_eq!(
        MediaStreamType::AudioOnly,
        FfprobeCommandMediaStreamClassifier::classify_stream_listing("audio\n")
    );
    assert_eq!(
        MediaStreamType::None,
        FfprobeCommandMediaStreamClassifier::classify_stream_listing("data\n")
    );
}

#[test]
fn test_with_command_runner_uses_runner_configuration() {
    let runner = CommandRunner::new(Duration::from_secs(2)).disable_logging(true);
    let mut classifier = FfprobeCommandMediaStreamClassifier::new().with_command_runner(runner);

    assert_eq!(
        Some(Duration::from_secs(2)),
        classifier.command_runner().configured_timeout()
    );
    assert!(classifier.command_runner().is_logging_disabled());

    classifier.set_command_runner(classifier.command_runner().clone().working_directory("."));
    assert_eq!(
        Some(std::path::Path::new(".")),
        classifier.command_runner().configured_working_directory()
    );
}

#[test]
fn test_default_uses_disabled_logging_runner() {
    let _guard = mime_config_test_lock();
    let default_config = MimeConfig::default();
    let classifier = FfprobeCommandMediaStreamClassifier::default();

    let debug = format!("{classifier:?}");
    assert!(debug.contains("FfprobeCommandMediaStreamClassifier"));
    assert!(classifier.command_runner().is_logging_disabled());
    assert_eq!(
        classifier.command_runner().configured_timeout(),
        Some(default_config.command_timeout()),
    );
    assert_eq!(
        classifier.command_runner().configured_max_stdout_bytes(),
        Some(default_config.command_output_max_bytes()),
    );
    assert_eq!(
        classifier.command_runner().configured_max_stderr_bytes(),
        Some(default_config.command_output_max_bytes()),
    );
    assert!(classifier.command_runner().is_output_truncation_failure_enabled());
}

#[test]
fn test_from_mime_config_sets_max_staging_size() {
    let mut config = Config::new();
    config
        .set(CONFIG_MEDIA_STREAM_MAX_STAGING_SIZE, 1024_u64)
        .expect("maximum staging size should be configurable");
    let classifier = FfprobeCommandMediaStreamClassifier::from_mime_config(
        MimeConfig::from_config(&config).expect("MIME config should parse"),
    );

    assert_eq!(1024, classifier.max_staging_size());
}

#[test]
fn test_from_mime_config_limits_ffprobe_output() {
    let mut config = Config::new();
    config
        .set(CONFIG_COMMAND_TIMEOUT, "31s")
        .expect("command timeout should be configurable");
    config
        .set(CONFIG_COMMAND_OUTPUT_MAX_BYTES, 1024_u64)
        .expect("command output limit should be configurable");
    let classifier = FfprobeCommandMediaStreamClassifier::from_mime_config(
        MimeConfig::from_config(&config).expect("MIME config should parse"),
    );

    assert_eq!(
        Some(Duration::from_secs(31)),
        classifier.command_runner().configured_timeout()
    );
    assert_eq!(Some(1024), classifier.command_runner().configured_max_stdout_bytes());
    assert_eq!(Some(1024), classifier.command_runner().configured_max_stderr_bytes());
    assert!(classifier.command_runner().is_output_truncation_failure_enabled());
}

#[test]
fn test_from_mime_config_uses_configured_timeout() {
    let mut config = Config::new();
    config
        .set(CONFIG_COMMAND_TIMEOUT, "2500ms")
        .expect("command timeout should be configurable");
    let classifier = FfprobeCommandMediaStreamClassifier::from_mime_config(
        MimeConfig::from_config(&config).expect("MIME config should parse"),
    );

    assert_eq!(
        Some(Duration::from_millis(2500)),
        classifier.command_runner().configured_timeout()
    );
}

#[test]
fn test_from_mime_config_limits_ffprobe_output_and_stage_size() {
    let mut config = Config::new();
    config
        .set(CONFIG_COMMAND_OUTPUT_MAX_BYTES, 1024_u64)
        .expect("command output limit should be configurable");
    let classifier = FfprobeCommandMediaStreamClassifier::from_mime_config(
        MimeConfig::from_config(&config).expect("MIME config should parse"),
    );

    assert_eq!(Some(1024), classifier.command_runner().configured_max_stdout_bytes());
    assert_eq!(Some(1024), classifier.command_runner().configured_max_stderr_bytes());
    assert!(classifier.command_runner().is_output_truncation_failure_enabled());
}

#[test]
fn test_max_staging_size_accessors_update_limit() {
    let mut classifier = FfprobeCommandMediaStreamClassifier::new();

    classifier.set_max_staging_size(2048);
    assert_eq!(2048, classifier.max_staging_size());

    let classifier = classifier.with_max_staging_size(4096);
    assert_eq!(4096, classifier.max_staging_size());
}

#[test]
fn test_working_directory_accessor_can_clear_override() {
    let mut classifier = FfprobeCommandMediaStreamClassifier::new();
    assert_eq!(None, classifier.working_directory());

    classifier.set_working_directory(Some("/tmp/media".to_owned()));
    assert_eq!(Some("/tmp/media"), classifier.working_directory());

    classifier.set_working_directory(None);
    assert_eq!(None, classifier.working_directory());
    let debug = format!("{classifier:?}");
    assert!(debug.contains("working_directory: None"));
}

#[test]
#[cfg(unix)]
fn test_classify_file_uses_ffprobe_stdout_and_working_directory() {
    let temp_dir = LocalFileSystem::host()
        .expect("Host filesystem should open")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("temporary command directory should be created");
    let script_path = temp_dir.path().join(FfprobeCommandMediaStreamClassifier::COMMAND);
    std::fs::write(&script_path, "#!/bin/sh\nprintf 'video\\naudio\\n'\n").expect("fake ffprobe should be written");
    let mut permissions = std::fs::metadata(&script_path)
        .expect("fake ffprobe metadata should be readable")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script_path, permissions).expect("fake ffprobe should be executable");
    if crate::support::run_test_in_path_child(
        "classifier::ffprobe_command_media_stream_classifier_tests::test_classify_file_uses_ffprobe_stdout_and_working_directory",
        temp_dir.path(),
        false,
    ) {
        return;
    }

    let classifier = FfprobeCommandMediaStreamClassifier::new()
        .with_command_runner(CommandRunner::new(DEFAULT_COMMAND_TIMEOUT).disable_logging(true));
    let mut working_classifier = classifier.clone();
    working_classifier.set_working_directory(Some(".".to_owned()));

    assert_eq!(Some("."), working_classifier.working_directory());
    assert!(FfprobeCommandMediaStreamClassifier::is_available());
    assert_eq!(
        MediaStreamType::VideoWithAudio,
        working_classifier
            .classify_file(std::path::Path::new("Cargo.toml"))
            .expect("fake ffprobe should classify staged file")
    );
    assert_eq!(
        MediaStreamType::VideoWithAudio,
        working_classifier
            .classify_content(b"media")
            .expect("fake ffprobe should classify staged content")
    );

    let trait_classifier: &dyn MediaStreamClassifier = &working_classifier;
    assert_eq!(
        MediaStreamType::VideoWithAudio,
        trait_classifier
            .classify_file(std::path::Path::new("Cargo.toml"))
            .expect("trait object should delegate to ffprobe classifier")
    );
}

#[test]
#[cfg(unix)]
fn test_classify_file_propagates_ffprobe_start_error() {
    let temp_dir = LocalFileSystem::host()
        .expect("Host filesystem should open")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("temporary command directory should be created");
    if crate::support::run_test_in_path_child(
        "classifier::ffprobe_command_media_stream_classifier_tests::test_classify_file_propagates_ffprobe_start_error",
        temp_dir.path(),
        true,
    ) {
        return;
    }
    let classifier = FfprobeCommandMediaStreamClassifier::new()
        .with_command_runner(CommandRunner::new(DEFAULT_COMMAND_TIMEOUT).disable_logging(true));

    let private_path = temp_dir.path().join("private-customer-source-video.mp4");
    std::fs::write(&private_path, b"media").expect("private media fixture should be written");
    let error = classifier
        .classify_file(&private_path)
        .expect_err("missing ffprobe executable should report command error");

    assert!(error.to_string().contains("ffprobe"));
    assert!(!error.to_string().contains(private_path.to_string_lossy().as_ref()));
    assert!(!format!("{error:?}").contains(private_path.to_string_lossy().as_ref()));
}

#[test]
#[cfg(unix)]
fn test_classify_file_maps_unexpected_ffprobe_exit_to_none() {
    let temp_dir = LocalFileSystem::host()
        .expect("Host filesystem should open")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("temporary command directory should be created");
    let script_path = temp_dir.path().join(FfprobeCommandMediaStreamClassifier::COMMAND);
    std::fs::write(&script_path, "#!/bin/sh\nexit 7\n").expect("fake ffprobe should be written");
    let mut permissions = std::fs::metadata(&script_path)
        .expect("fake ffprobe metadata should be readable")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script_path, permissions).expect("fake ffprobe should be executable");
    if crate::support::run_test_in_path_child(
        "classifier::ffprobe_command_media_stream_classifier_tests::test_classify_file_maps_unexpected_ffprobe_exit_to_none",
        temp_dir.path(),
        false,
    ) {
        return;
    }

    let classifier = FfprobeCommandMediaStreamClassifier::new()
        .with_command_runner(CommandRunner::new(DEFAULT_COMMAND_TIMEOUT).disable_logging(true));

    assert_eq!(
        MediaStreamType::None,
        classifier
            .classify_file(std::path::Path::new("Cargo.toml"))
            .expect("unexpected ffprobe exit should be best-effort none")
    );
}

#[test]
#[cfg(unix)]
fn test_classify_file_passes_path_through_ffprobe_input_option() {
    let temp_dir = LocalFileSystem::host()
        .expect("Host filesystem should open")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("temporary command directory should be created");
    let script_path = temp_dir.path().join(FfprobeCommandMediaStreamClassifier::COMMAND);
    std::fs::write(
        &script_path,
        r#"#!/bin/sh
[ "$1" = "-v" ] && [ "$2" = "error" ] && \
[ "$3" = "-show_entries" ] && [ "$4" = "stream=codec_type" ] && \
[ "$5" = "-of" ] && [ "$6" = "csv=p=0" ] && [ "$7" = "-i" ] || exit 9
case "$8" in
"$(pwd -P)"/--qubit-ffprobe-leading-dash-*) ;;
*) exit 9 ;;
esac
printf 'video\n'
"#,
    )
    .expect("fake ffprobe should be written");
    let mut permissions = std::fs::metadata(&script_path)
        .expect("fake ffprobe metadata should be readable")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script_path, permissions).expect("fake ffprobe should be executable");
    if crate::support::run_test_in_path_child(
        "classifier::ffprobe_command_media_stream_classifier_tests::test_classify_file_passes_path_through_ffprobe_input_option",
        temp_dir.path(),
        false,
    ) {
        return;
    }
    let relative_path = format!("--qubit-ffprobe-leading-dash-{}", std::process::id(),);
    std::fs::write(&relative_path, b"media").expect("leading-dash media fixture should be written");

    let classifier = FfprobeCommandMediaStreamClassifier::new()
        .with_command_runner(CommandRunner::new(DEFAULT_COMMAND_TIMEOUT).disable_logging(true));

    let result = classifier.classify_file(std::path::Path::new(&relative_path));
    std::fs::remove_file(&relative_path).expect("leading-dash media fixture should be removed");
    assert_eq!(
        MediaStreamType::VideoOnly,
        result.expect("ffprobe should receive the path after -i")
    );
}

#[test]
#[cfg(unix)]
fn test_classify_file_rejects_invalid_utf8_stdout() {
    let temp_dir = LocalFileSystem::host()
        .expect("Host filesystem should open")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("temporary command directory should be created");
    let script_path = temp_dir.path().join(FfprobeCommandMediaStreamClassifier::COMMAND);
    std::fs::write(&script_path, "#!/bin/sh\nprintf '\\377'\n").expect("fake ffprobe should be written");
    let mut permissions = std::fs::metadata(&script_path)
        .expect("fake ffprobe metadata should be readable")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script_path, permissions).expect("fake ffprobe should be executable");
    if crate::support::run_test_in_path_child(
        "classifier::ffprobe_command_media_stream_classifier_tests::test_classify_file_rejects_invalid_utf8_stdout",
        temp_dir.path(),
        false,
    ) {
        return;
    }
    let media_path = temp_dir.path().join("media.bin");
    std::fs::write(&media_path, b"media").expect("media fixture should be written");

    let classifier = FfprobeCommandMediaStreamClassifier::new()
        .with_command_runner(CommandRunner::new(DEFAULT_COMMAND_TIMEOUT).disable_logging(true));
    let error = classifier
        .classify_file(&media_path)
        .expect_err("invalid ffprobe UTF-8 should be reported");

    assert!(matches!(
        error,
        MimeError::ClassifierBackend { backend, reason }
            if backend == "ffprobe" && reason.contains("UTF-8")
    ));
}

#[test]
#[cfg(unix)]
fn test_command_contract_rejects_truncation_and_uses_actual_exit_status() {
    let directory = LocalFileSystem::host()
        .expect("host filesystem available")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("fixture directory created");
    let script = directory.path().join("ffprobe");
    std::fs::write(&script, "#!/bin/sh\nprintf 'video\\naudio\\n'\n").expect("script written");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("script executable");
    if crate::support::run_test_in_path_child(
        "classifier::ffprobe_command_media_stream_classifier_tests::test_command_contract_rejects_truncation_and_uses_actual_exit_status",
        directory.path(),
        false,
    ) {
        return;
    }
    let runner = CommandRunner::new(DEFAULT_COMMAND_TIMEOUT).disable_logging(true);
    let classifier = FfprobeCommandMediaStreamClassifier::new()
        .with_command_runner(runner.clone().max_stdout_bytes(6).fail_on_output_truncation(false));
    assert!(matches!(
        classifier.classify_by_local_file(std::path::Path::new("input")),
        Err(MimeError::ClassifierBackend { .. })
    ));
    let classifier =
        FfprobeCommandMediaStreamClassifier::new().with_command_runner(runner.clone().success_exit_codes(&[7]));
    assert_eq!(
        classifier
            .classify_by_local_file(std::path::Path::new("input"))
            .expect("actual zero must be accepted"),
        MediaStreamType::VideoWithAudio
    );
    // Replace the inode instead of truncating a recently executed script.
    let replacement = directory.path().join("ffprobe-next");
    std::fs::write(&replacement, "#!/bin/sh\nprintf 'video\\naudio\\n'\nexit 7\n").expect("nonzero fixture written");
    std::fs::set_permissions(&replacement, std::fs::Permissions::from_mode(0o755)).expect("replacement executable");
    std::fs::rename(&replacement, &script).expect("nonzero fixture installed");
    let classifier = FfprobeCommandMediaStreamClassifier::new().with_command_runner(runner.success_exit_codes(&[0, 7]));
    assert_eq!(
        classifier
            .classify_by_local_file(std::path::Path::new("input"))
            .expect("nonzero probe is best effort"),
        MediaStreamType::None
    );
}
