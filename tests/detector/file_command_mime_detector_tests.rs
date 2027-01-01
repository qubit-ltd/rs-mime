// =============================================================================
//    Copyright (c) 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

#[cfg(unix)]
use qubit_command::CommandErrorKind;
use qubit_command::CommandRunner;
use qubit_config::Config;
#[cfg(unix)]
use qubit_local_files::LocalFileSystem;
#[cfg(unix)]
use qubit_local_files::options::LocalTempDirectoryOptions;
use qubit_mime::CONFIG_COMMAND_OUTPUT_MAX_BYTES;
use qubit_mime::CONFIG_COMMAND_TIMEOUT;
use qubit_mime::CONFIG_MEDIA_STREAM_CLASSIFIER_DEFAULT;
use qubit_mime::CONFIG_MIME_DETECTOR_DEFAULT;
use qubit_mime::CONFIG_MIME_ENABLE_PRECISE_DETECTION;
use qubit_mime::CONFIG_MIME_MAX_BUFFER_SIZE;
use qubit_mime::DEFAULT_COMMAND_OUTPUT_MAX_BYTES;
use qubit_mime::DEFAULT_COMMAND_TIMEOUT;
use qubit_mime::FileBasedMimeDetector;
use qubit_mime::FileCommandMimeDetector;
use qubit_mime::MimeConfig;
#[cfg(unix)]
use qubit_mime::MimeDetectionPolicy;
use qubit_mime::MimeDetector;
#[cfg(unix)]
use qubit_mime::MimeError;
use qubit_mime::MimeRepository;

#[test]
fn test_custom_repository_relations() {
    let repository = MimeRepository::from_xml(
        r#"<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="application/x-review-report">
    <glob pattern="*.review-report"/>
    <alias type="application/x-review-report-alias"/>
    <sub-class-of type="application/pdf"/>
  </mime-type>
</mime-info>"#,
    )
    .expect("custom repository should parse");
    let detector = FileCommandMimeDetector::with_repository(&repository);
    let filename = vec!["application/x-review-report".to_owned()];
    let content = vec!["application/pdf".to_owned()];
    assert_eq!(
        filename.first().cloned(),
        detector.core().merge_results(&filename, &content)
    );
    let aliases = vec!["application/x-review-report-alias".to_owned()];
    assert_eq!(
        aliases.first().cloned(),
        detector.core().merge_results(&aliases, &content)
    );
}

#[test]
fn test_empty_repository_relations() {
    let repository = MimeRepository::empty();
    let detector = FileCommandMimeDetector::with_repository(&repository);
    let filename = vec!["text/html".to_owned()];
    let content = vec!["text/plain".to_owned()];
    assert_eq!(
        content.first().cloned(),
        detector.core().merge_results(&filename, &content)
    );
}

#[test]
fn test_detect_by_filename_uses_repository_candidates() {
    let detector = FileCommandMimeDetector::new();

    assert_eq!(
        Some("image/jpeg".to_owned()),
        detector
            .detect_by_filename("photo.jpg")
            .expect("filename detection should succeed")
    );
}

#[test]
fn test_file_based_detector_native_basename_preserves_backslash() {
    let repository = MimeRepository::from_xml(
        r#"<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="application/x-native-basename">
    <glob pattern="left\right.mimecase" weight="80"/>
  </mime-type>
</mime-info>"#,
    )
    .expect("custom filename repository should parse");
    let detector = FileCommandMimeDetector::with_repository(&repository);

    assert_eq!(
        vec!["application/x-native-basename"],
        FileBasedMimeDetector::guess_from_filename_basename(&detector, r"left\right.mimecase"),
    );
}

#[cfg(unix)]
#[test]
fn test_public_prefer_filename_uses_native_basename_without_provider_or_command_io() {
    use qubit_fs::FileSystem;
    use qubit_fs::Path as FsPath;

    use crate::support::PrefixFileSystemSpi;

    let repository = MimeRepository::from_xml(
        r#"<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="application/x-native-basename">
    <glob pattern="left\right.mimecase" weight="80"/>
  </mime-type>
  <mime-type type="application/x-string-basename">
    <glob pattern="right.mimecase" weight="50"/>
  </mime-type>
</mime-info>"#,
    )
    .expect("custom filename repository should parse");
    let detector = FileCommandMimeDetector::with_repository(&repository);
    let native_name = r"left\right.mimecase";

    assert_eq!(
        Some("application/x-string-basename".to_owned()),
        detector
            .detect_by_filename(native_name)
            .expect("bare filename hint should retain string separator semantics"),
    );

    let temp_dir = LocalFileSystem::host()
        .expect("host filesystem should open")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("temporary directory should be created");
    let local_file = temp_dir.path().join(native_name);
    std::fs::write(&local_file, b"fixture").expect("local fixture should be written");
    let marker = temp_dir.path().join("file-command-invoked");
    let executable_dir = temp_dir.path().join("bin");
    std::fs::create_dir(&executable_dir).expect("command directory should be created");
    let executable = executable_dir.join(FileCommandMimeDetector::COMMAND);
    let script = format!(
        "#!/bin/sh\nprintf invoked >> '{}'\nprintf 'application/x-command-content\\n'\n",
        marker.display(),
    );
    std::fs::write(&executable, script).expect("fake file command should be written");
    let mut permissions = std::fs::metadata(&executable)
        .expect("fake file command metadata should be readable")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&executable, permissions).expect("fake file command should be executable");
    if crate::support::run_test_in_path_child(
        "detector::file_command_mime_detector_tests::test_public_prefer_filename_uses_native_basename_without_provider_or_command_io",
        &executable_dir,
        false,
    ) {
        return;
    }

    assert_eq!(
        Some("application/x-native-basename".to_owned()),
        detector
            .detect_file(&local_file, MimeDetectionPolicy::PreferFilename)
            .expect("public local-file API should use the native POSIX basename"),
    );
    assert!(!marker.exists(), "filename success should skip the system file command");

    let provider = PrefixFileSystemSpi::hierarchical(b"provider content".to_vec());
    let filesystem = FileSystem::from_spi(provider.clone()).expect("filesystem facade should build");
    let path = FsPath::parse("/left\\right.mimecase").expect("typed provider path should parse");
    let public_detector: &dyn MimeDetector = &detector;
    assert_eq!(
        Some("application/x-native-basename".to_owned()),
        public_detector
            .detect_path(&filesystem, &path, 16, MimeDetectionPolicy::PreferFilename,)
            .expect("public provider-path API should use the typed native basename"),
    );
    assert_eq!(
        0,
        provider.opened(),
        "filename success should skip provider content reads"
    );
    assert_eq!(
        0,
        provider.stat_calls(),
        "filename success should skip provider metadata reads"
    );
    assert!(
        !marker.exists(),
        "provider filename success should not invoke the system file command"
    );
}

#[test]
fn test_is_available_can_be_called_without_panicking() {
    let _ = FileCommandMimeDetector::is_available();
}

#[cfg(unix)]
#[test]
fn test_is_available_is_false_when_command_cannot_be_resolved() {
    let empty_path = std::env::temp_dir().join(format!("qubit-mime-empty-command-path-{}", std::process::id()));
    if crate::support::run_test_in_path_child(
        "detector::file_command_mime_detector_tests::test_is_available_is_false_when_command_cannot_be_resolved",
        &empty_path,
        true,
    ) {
        return;
    }

    assert!(!FileCommandMimeDetector::is_available());
}

#[test]
fn test_default_detector_debug_reports_configuration_without_command_execution() {
    let detector = FileCommandMimeDetector::default();
    let debug = format!("{detector:?}");

    assert!(debug.contains("FileCommandMimeDetector"));
    assert!(debug.contains("execution_services_configured: false"));
}

#[test]
fn test_default_file_command_runner_uses_default_timeout() {
    let detector = FileCommandMimeDetector::from_mime_config(
        MimeConfig::from_config(&Config::new()).expect("empty config should use defaults"),
    );

    assert_eq!(
        detector.command_runner().configured_timeout(),
        Some(DEFAULT_COMMAND_TIMEOUT),
    );
    assert_eq!(
        detector.command_runner().configured_max_stdout_bytes(),
        Some(DEFAULT_COMMAND_OUTPUT_MAX_BYTES),
    );
    assert_eq!(
        detector.command_runner().configured_max_stderr_bytes(),
        Some(DEFAULT_COMMAND_OUTPUT_MAX_BYTES),
    );
    assert!(detector.command_runner().is_output_truncation_failure_enabled());
}

#[test]
fn test_from_mime_config_limits_file_command_output() {
    let mut config = Config::new();
    config
        .set(CONFIG_COMMAND_OUTPUT_MAX_BYTES, 1024_u64)
        .expect("command output limit should be configurable");
    let detector =
        FileCommandMimeDetector::from_mime_config(MimeConfig::from_config(&config).expect("MIME config should parse"));

    assert_eq!(Some(1024), detector.command_runner().configured_max_stdout_bytes());
    assert_eq!(Some(1024), detector.command_runner().configured_max_stderr_bytes());
    assert!(detector.command_runner().is_output_truncation_failure_enabled());
}

#[test]
fn test_with_repository_and_runner_uses_runner_configuration() {
    let repository = MimeRepository::empty();
    let runner = CommandRunner::new(Duration::from_secs(2)).disable_logging(true);
    let mut detector = FileCommandMimeDetector::with_repository_and_runner(&repository, runner);

    assert_eq!(
        Some(Duration::from_secs(2)),
        detector.command_runner().configured_timeout()
    );
    assert!(detector.command_runner().is_logging_disabled());

    detector.set_command_runner(detector.command_runner().clone().working_directory("."));
    assert_eq!(
        Some(std::path::Path::new(".")),
        detector.command_runner().configured_working_directory()
    );

    detector.set_command_runner(CommandRunner::new(Duration::from_secs(10)).disable_logging(false));
    assert!(!detector.command_runner().is_logging_disabled());
}

#[test]
#[cfg(unix)]
fn test_detect_file_by_content_propagates_runner_timeout() {
    let temp_dir = LocalFileSystem::host()
        .expect("Host filesystem should open")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("temporary command directory should be created");
    let script_path = temp_dir.path().join(FileCommandMimeDetector::COMMAND);
    std::fs::write(&script_path, "#!/bin/sh\nsleep 1\n").expect("fake file command should be written");
    let mut permissions = std::fs::metadata(&script_path)
        .expect("fake file command metadata should be readable")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script_path, permissions).expect("fake file command should be executable");
    if crate::support::run_test_in_path_child(
        "detector::file_command_mime_detector_tests::test_detect_file_by_content_propagates_runner_timeout",
        temp_dir.path(),
        false,
    ) {
        return;
    }
    let repository = MimeRepository::empty();
    let detector = FileCommandMimeDetector::with_repository_and_runner(
        &repository,
        CommandRunner::new(Duration::from_millis(20)).disable_logging(true),
    );

    let error = detector
        .detect_file_by_content(std::path::Path::new("Cargo.toml"))
        .expect_err("slow fake file command should time out");

    assert!(matches!(
        error,
        MimeError::Command(ref command_error)
            if command_error.kind() == CommandErrorKind::TimedOut
    ));
}

#[test]
#[cfg(unix)]
fn test_detect_file_by_content_reads_file_command_stdout() {
    let temp_dir = LocalFileSystem::host()
        .expect("Host filesystem should open")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("temporary command directory should be created");
    let script_path = temp_dir.path().join(FileCommandMimeDetector::COMMAND);
    std::fs::write(&script_path, "#!/bin/sh\nprintf 'text/plain\\n'\n").expect("fake file command should be written");
    let mut permissions = std::fs::metadata(&script_path)
        .expect("fake file command metadata should be readable")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script_path, permissions).expect("fake file command should be executable");
    if crate::support::run_test_in_path_child(
        "detector::file_command_mime_detector_tests::test_detect_file_by_content_reads_file_command_stdout",
        temp_dir.path(),
        false,
    ) {
        return;
    }
    let repository = MimeRepository::empty();
    let detector = FileCommandMimeDetector::with_repository_and_runner(
        &repository,
        CommandRunner::new(Duration::from_secs(10)).disable_logging(true),
    );

    assert_eq!(0, detector.repository().all().len());
    assert_eq!(
        Some("text/plain".to_owned()),
        detector
            .detect_file_by_content(std::path::Path::new("Cargo.toml"))
            .expect("fake file command should return MIME text")
    );
    assert_eq!(
        Some("text/plain".to_owned()),
        detector
            .detect_by_content(b"plain text")
            .expect("content detection should succeed")
    );
    let mut reader = std::io::Cursor::new(b"plain text".to_vec());
    assert_eq!(
        Some("text/plain".to_owned()),
        detector
            .detect_reader(&mut reader, None, MimeDetectionPolicy::VerifyContent)
            .expect("fake file command should support reader detection")
    );
    assert_eq!(
        Some("text/plain".to_owned()),
        detector
            .detect_file(std::path::Path::new("Cargo.toml"), MimeDetectionPolicy::PreferFilename,)
            .expect("fake file command should support full file detection")
    );
}

#[test]
#[cfg(unix)]
fn test_detect_file_by_content_ends_file_option_parsing_before_path() {
    let temp_dir = LocalFileSystem::host()
        .expect("Host filesystem should open")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("temporary command directory should be created");
    let script_path = temp_dir.path().join(FileCommandMimeDetector::COMMAND);
    std::fs::write(
        &script_path,
        "#!/bin/sh\n\
         [ \"$1\" = \"--mime-type\" ] && [ \"$2\" = \"--brief\" ] && \\\n         [ \"$3\" = \"--\" ] && [ \"$4\" = \"$(pwd -P)/--leading-dash\" ] || exit 9\n\
         printf 'text/plain\\n'\n",
    )
    .expect("fake file command should be written");
    let mut permissions = std::fs::metadata(&script_path)
        .expect("fake file command metadata should be readable")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script_path, permissions).expect("fake file command should be executable");
    if crate::support::run_test_in_path_child(
        "detector::file_command_mime_detector_tests::test_detect_file_by_content_ends_file_option_parsing_before_path",
        temp_dir.path(),
        false,
    ) {
        return;
    }
    let repository = MimeRepository::empty();
    let detector = FileCommandMimeDetector::with_repository_and_runner(
        &repository,
        CommandRunner::new(Duration::from_secs(10)).disable_logging(true),
    );

    assert_eq!(
        Some("text/plain".to_owned()),
        detector
            .detect_file_by_content(std::path::Path::new("--leading-dash"))
            .expect("file command should receive the path after its option terminator")
    );
}

#[test]
#[cfg(unix)]
fn test_detect_file_preserves_native_link_semantics_and_accepts_inode_mimes() {
    let directory = LocalFileSystem::host()
        .expect("Host filesystem should open")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("temporary command directory should be created");
    let script = directory.path().join(FileCommandMimeDetector::COMMAND);
    std::fs::write(
        &script,
        "#!/bin/sh\n\
         [ \"$#\" -eq 4 ] && [ \"$1\" = \"--mime-type\" ] && [ \"$2\" = \"--brief\" ] && [ \"$3\" = \"--\" ] || exit 9\n\
         case \"$4\" in *link-input) printf 'inode/symlink\\n' ;; *directory-input) printf 'inode/directory\\n' ;; *) exit 8 ;; esac\n",
    )
    .expect("fake file command should be written");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("fake file command should be executable");
    let target = directory.path().join("regular-target");
    std::fs::write(&target, b"target").expect("symlink target should be written");
    let link = directory.path().join("link-input");
    let directory_input = directory.path().join("directory-input");
    std::os::unix::fs::symlink(&target, &link).expect("valid symlink should be created");
    std::fs::create_dir(&directory_input).expect("directory input should be created");
    if crate::support::run_test_in_path_child(
        "detector::file_command_mime_detector_tests::test_detect_file_preserves_native_link_semantics_and_accepts_inode_mimes",
        directory.path(),
        false,
    ) {
        return;
    }
    let repository = MimeRepository::empty();
    let detector = FileCommandMimeDetector::with_repository_and_runner(
        &repository,
        CommandRunner::new(Duration::from_secs(10)).disable_logging(true),
    );

    assert_eq!(
        Some("inode/symlink".to_owned()),
        detector
            .detect_file(&link, MimeDetectionPolicy::VerifyContent)
            .expect("native symlink MIME should pass MIME validation")
    );
    assert_eq!(
        Some("inode/directory".to_owned()),
        detector
            .detect_file(&directory_input, MimeDetectionPolicy::VerifyContent)
            .expect("native directory MIME should pass MIME validation")
    );
}

#[test]
#[cfg(unix)]
fn test_detect_file_by_content_returns_none_for_empty_stdout() {
    let temp_dir = LocalFileSystem::host()
        .expect("Host filesystem should open")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("temporary command directory should be created");
    let script_path = temp_dir.path().join(FileCommandMimeDetector::COMMAND);
    std::fs::write(&script_path, "#!/bin/sh\nexit 0\n").expect("fake file command should be written");
    let mut permissions = std::fs::metadata(&script_path)
        .expect("fake file command metadata should be readable")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script_path, permissions).expect("fake file command should be executable");
    if crate::support::run_test_in_path_child(
        "detector::file_command_mime_detector_tests::test_detect_file_by_content_returns_none_for_empty_stdout",
        temp_dir.path(),
        false,
    ) {
        return;
    }
    let repository = MimeRepository::empty();
    let detector = FileCommandMimeDetector::with_repository_and_runner(
        &repository,
        CommandRunner::new(Duration::from_secs(10)).disable_logging(true),
    );

    assert_eq!(
        None,
        detector
            .detect_file_by_content(std::path::Path::new("Cargo.toml"))
            .expect("empty file command output should be accepted")
    );
}

#[test]
#[cfg(unix)]
fn test_detect_file_by_content_rejects_invalid_utf8_stdout() {
    let temp_dir = LocalFileSystem::host()
        .expect("Host filesystem should open")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("temporary command directory should be created");
    let script_path = temp_dir.path().join(FileCommandMimeDetector::COMMAND);
    std::fs::write(&script_path, "#!/bin/sh\nprintf '\\377'\n").expect("fake file command should be written");
    let mut permissions = std::fs::metadata(&script_path)
        .expect("fake file command metadata should be readable")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script_path, permissions).expect("fake file command should be executable");
    if crate::support::run_test_in_path_child(
        "detector::file_command_mime_detector_tests::test_detect_file_by_content_rejects_invalid_utf8_stdout",
        temp_dir.path(),
        false,
    ) {
        return;
    }
    let repository = MimeRepository::empty();
    let detector = FileCommandMimeDetector::with_repository_and_runner(
        &repository,
        CommandRunner::new(Duration::from_secs(10)).disable_logging(true),
    );

    let error = detector
        .detect_file_by_content(std::path::Path::new("Cargo.toml"))
        .expect_err("invalid file UTF-8 should be reported");

    assert!(matches!(
        error,
        MimeError::DetectorBackend { backend, reason }
            if backend == "file" && reason.contains("UTF-8")
    ));
}

#[test]
#[cfg(unix)]
fn test_file_command_error_redacts_input_path() {
    let temp_dir = LocalFileSystem::host()
        .expect("Host filesystem should open")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("temporary command directory should be created");
    if crate::support::run_test_in_path_child(
        "detector::file_command_mime_detector_tests::test_file_command_error_redacts_input_path",
        temp_dir.path(),
        true,
    ) {
        return;
    }
    let repository = MimeRepository::empty();
    let detector = FileCommandMimeDetector::with_repository(&repository);
    let private_path = std::path::Path::new("/private/customer/source-document.bin");

    let error = detector
        .detect_file_by_content(private_path)
        .expect_err("missing file executable should report command error");
    let display = error.to_string();
    let debug = format!("{error:?}");

    assert!(!display.contains(private_path.to_string_lossy().as_ref()));
    assert!(!debug.contains(private_path.to_string_lossy().as_ref()));
}

#[test]
fn test_file_command_detector_accessors_and_repository_only_policy() {
    let repository = MimeRepository::empty();
    let mut detector = FileCommandMimeDetector::with_repository_runner_and_config(
        &repository,
        CommandRunner::new(Duration::from_secs(10)),
        create_precise_config(),
    );

    detector.core_mut().set_media_stream_classifier(None);
    assert!(detector.core().media_stream_classifier().is_none());
    assert_eq!(0, detector.repository().all().len());
    assert_eq!(detector.core().max_buffer_size(), detector.max_test_bytes());

    let replaced = FileCommandMimeDetector::with_repository(&repository)
        .with_command_runner(CommandRunner::new(Duration::from_secs(10)).disable_logging(true));
    assert!(replaced.command_runner().is_logging_disabled());

    assert_eq!(
        None,
        detector
            .detect_by_filename("unknown.bin")
            .expect("filename detection should succeed")
    );
}

#[test]
fn test_file_reader_staging_budget_from_config() {
    let mut source = Config::new();
    source
        .set(CONFIG_MIME_MAX_BUFFER_SIZE, 8_u64)
        .expect("reader budget should be configurable");
    #[cfg(not(unix))]
    {
        let repository = MimeRepository::empty();
        let detector = FileCommandMimeDetector::with_repository_runner_and_config(
            &repository,
            CommandRunner::new(Duration::from_secs(10)).disable_logging(true),
            MimeConfig::from_config(&source).expect("MIME config should parse"),
        );
        assert_eq!(8, FileBasedMimeDetector::max_test_bytes(&detector));
    }

    #[cfg(unix)]
    {
        let directory = LocalFileSystem::host()
            .expect("host filesystem available")
            .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
            .expect("fixture directory created");
        let script = directory.path().join("file");
        std::fs::write(
            &script,
            "#!/bin/sh\nfor input_path do :; done\nif [ \"$(cat \"$input_path\")\" = \"%PDF-1.7\" ]; then printf 'application/pdf\\n'; else printf 'application/octet-stream\\n'; fi\n",
        )
        .expect("fake file command written");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("fake file command executable");
        if crate::support::run_test_in_path_child(
            "detector::file_command_mime_detector_tests::test_file_reader_staging_budget_from_config",
            directory.path(),
            false,
        ) {
            return;
        }

        let input = b"%PDF-1.7TAIL";
        for repository_xml in [
            None,
            Some(
                r#"<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info"><mime-type type="application/x-glob"><glob pattern="*.glob"/></mime-type></mime-info>"#,
            ),
            Some(
                r#"<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info"><mime-type type="application/x-magic"><magic><match type="string" value="P" offset="0"/></magic></mime-type></mime-info>"#,
            ),
        ] {
            let repository = repository_xml
                .map(MimeRepository::from_xml)
                .transpose()
                .expect("fixture repository should parse")
                .unwrap_or_else(MimeRepository::empty);
            let detector = FileCommandMimeDetector::with_repository_runner_and_config(
                &repository,
                CommandRunner::new(Duration::from_secs(10)).disable_logging(true),
                MimeConfig::from_config(&source).expect("MIME config should parse"),
            );
            assert_eq!(
                Some("application/pdf".to_owned()),
                detector
                    .detect_reader(
                        &mut std::io::Cursor::new(input),
                        None,
                        MimeDetectionPolicy::VerifyContent
                    )
                    .expect("reader command should classify its eight staged bytes"),
            );
        }

        let mut source = Config::new();
        source
            .set(CONFIG_MIME_MAX_BUFFER_SIZE, 32_u64)
            .expect("larger budget should be configurable");
        let config = MimeConfig::from_config(&source).expect("MIME config should parse");
        let repository = MimeRepository::empty();
        let detector = FileCommandMimeDetector::with_repository_runner_and_config(
            &repository,
            CommandRunner::new(Duration::from_secs(10)).disable_logging(true),
            config,
        );
        let short = b"%PDF-1.7";
        let by_content = detector
            .detect_by_content(short)
            .expect("bytes detection should succeed");
        let by_reader = detector
            .detect_reader(
                &mut std::io::Cursor::new(short.to_vec()),
                None,
                MimeDetectionPolicy::VerifyContent,
            )
            .expect("reader detection should succeed");
        let short_path = directory.path().join("short-input");
        std::fs::write(&short_path, short).expect("short input written");
        let by_file = detector
            .detect_file(&short_path, MimeDetectionPolicy::VerifyContent)
            .expect("local file detection should succeed");
        assert_eq!(by_content, by_reader);
        assert_eq!(by_reader, by_file);

        let mut cursor = std::io::Cursor::new(short.to_vec());
        cursor.set_position(3);
        assert_eq!(
            Some("application/pdf".to_owned()),
            detector
                .detect_reader(&mut cursor, None, MimeDetectionPolicy::VerifyContent)
                .expect("reader detection should inspect from zero and restore position"),
        );
        assert_eq!(3, cursor.position());

        let mut zero_source = Config::new();
        zero_source
            .set(CONFIG_MIME_MAX_BUFFER_SIZE, 0_u64)
            .expect("zero budget should be configurable");
        let zero_config = MimeConfig::from_config(&zero_source).expect("zero config should parse");
        let zero_detector = FileCommandMimeDetector::with_repository_runner_and_config(
            &repository,
            CommandRunner::new(Duration::from_secs(10)).disable_logging(true),
            zero_config,
        );
        std::fs::write(
            &script,
            "#!/bin/sh\nfor input_path do :; done\nif [ ! -s \"$input_path\" ]; then printf 'application/pdf\\n'; else printf 'application/octet-stream\\n'; fi\n",
        )
        .expect("zero-budget fake command written");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("zero-budget fake command executable");
        assert_eq!(
            Some("application/pdf".to_owned()),
            zero_detector
                .detect_reader(
                    &mut std::io::Cursor::new(input),
                    None,
                    MimeDetectionPolicy::VerifyContent
                )
                .expect("zero-budget reader staging should be empty"),
        );

        let custom_repository = MimeRepository::from_xml(
            r#"<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info"><mime-type type="application/x-review-report"><glob pattern="*.review-report"/><sub-class-of type="application/pdf"/></mime-type></mime-info>"#,
        )
        .expect("custom repository should parse");
        std::fs::write(
            &script,
            "#!/bin/sh\nfor input_path do :; done\nif [ \"$(cat \"$input_path\")\" = \"%PDF-1.7\" ]; then printf 'application/pdf\\n'; else printf 'application/octet-stream\\n'; fi\n",
        )
        .expect("custom-relation fake command written");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("custom-relation fake command executable");
        let custom_detector = FileCommandMimeDetector::with_repository_runner_and_config(
            &custom_repository,
            CommandRunner::new(Duration::from_secs(10)).disable_logging(true),
            MimeConfig::from_config(&source).expect("MIME config should parse"),
        );
        assert_eq!(
            Some("application/x-review-report".to_owned()),
            custom_detector
                .detect_reader(
                    &mut std::io::Cursor::new(short.to_vec()),
                    Some("report.review-report"),
                    MimeDetectionPolicy::Freedesktop,
                )
                .expect("Freedesktop policy should merge custom inheritance"),
        );
        assert_eq!(
            Some("application/pdf".to_owned()),
            custom_detector
                .detect_reader(
                    &mut std::io::Cursor::new(short.to_vec()),
                    Some("report.review-report"),
                    MimeDetectionPolicy::ContentFirst,
                )
                .expect("ContentFirst should prefer the command result"),
        );
        assert_eq!(32, FileBasedMimeDetector::max_test_bytes(&detector));
    }
}

#[test]
fn test_default_file_command_runner_uses_config_timeout() {
    let mut config = Config::new();
    config
        .set(CONFIG_COMMAND_TIMEOUT, "2500ms")
        .expect("command timeout should support unit-based value");
    let detector = FileCommandMimeDetector::from_mime_config(
        MimeConfig::from_config(&config).expect("file command config should parse"),
    );

    assert_eq!(
        Some(Duration::from_millis(2500)),
        detector.command_runner().configured_timeout(),
    );
}

fn create_precise_config() -> MimeConfig {
    let mut config = Config::new();
    config
        .set(CONFIG_MIME_DETECTOR_DEFAULT, "file")
        .expect("detector default should be configurable");
    config
        .set(CONFIG_MEDIA_STREAM_CLASSIFIER_DEFAULT, "ffprobe")
        .expect("classifier default should be configurable");
    config
        .set(CONFIG_MIME_ENABLE_PRECISE_DETECTION, true)
        .expect("precise detection should be configurable");
    MimeConfig::from_config(&config).expect("file command config should parse")
}

#[test]
#[cfg(unix)]
fn test_file_command_contract_checks_truncation_and_actual_exit_status() {
    let directory = LocalFileSystem::host()
        .expect("host filesystem available")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("fixture directory created");
    let script = directory.path().join("file");
    std::fs::write(&script, "#!/bin/sh\nprintf text/plain\n").expect("script written");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("script executable");
    if crate::support::run_test_in_path_child(
        "detector::file_command_mime_detector_tests::test_file_command_contract_checks_truncation_and_actual_exit_status",
        directory.path(),
        false,
    ) {
        return;
    }
    let runner = CommandRunner::new(DEFAULT_COMMAND_TIMEOUT).disable_logging(true);
    let detector = FileCommandMimeDetector::default()
        .with_command_runner(runner.clone().max_stdout_bytes(4).fail_on_output_truncation(false));
    assert!(matches!(
        detector.detect_file_by_content(std::path::Path::new("input")),
        Err(MimeError::DetectorBackend { .. })
    ));
    let detector = FileCommandMimeDetector::default().with_command_runner(runner.clone().success_exit_codes(&[7]));
    assert_eq!(
        detector
            .detect_file_by_content(std::path::Path::new("input"))
            .expect("actual zero must parse"),
        Some("text/plain".to_owned())
    );
    // Replace the inode instead of truncating a recently executed script.
    let replacement = directory.path().join("file-next");
    std::fs::write(&replacement, "#!/bin/sh\nprintf text/plain\nexit 7\n").expect("nonzero script written");
    std::fs::set_permissions(&replacement, std::fs::Permissions::from_mode(0o755)).expect("replacement executable");
    std::fs::rename(&replacement, &script).expect("nonzero script installed");
    let detector = FileCommandMimeDetector::default().with_command_runner(runner.success_exit_codes(&[0, 7]));
    assert!(matches!(
        detector.detect_file_by_content(std::path::Path::new("input")),
        Err(MimeError::DetectorBackend { .. })
    ));
}

#[test]
#[cfg(unix)]
fn test_detect_file_rejects_successful_command_error_text() {
    let directory = LocalFileSystem::host()
        .expect("host filesystem available")
        .create_temp_directory_with_options(&LocalTempDirectoryOptions::new())
        .expect("fixture directory created");
    let script = directory.path().join("file");
    std::fs::write(&script, "#!/bin/sh\nprintf 'cannot open private-media\\n'\nexit 0\n")
        .expect("fake utility written");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("script executable");
    if crate::support::run_test_in_path_child(
        "detector::file_command_mime_detector_tests::test_detect_file_rejects_successful_command_error_text",
        directory.path(),
        false,
    ) {
        return;
    }
    let detector = FileCommandMimeDetector::new()
        .with_command_runner(CommandRunner::new(DEFAULT_COMMAND_TIMEOUT).disable_logging(true));
    let error = detector
        .detect_file(
            std::path::Path::new("private-media"),
            MimeDetectionPolicy::VerifyContent,
        )
        .expect_err("successful utility error text must be rejected");
    assert!(matches!(error, MimeError::DetectorBackend { ref backend, ref reason }
        if backend == "file" && reason == "file returned an invalid MIME type"
            && !reason.contains("private-media")));
    assert!(!format!("{error:?}").contains("private-media"));
}

#[cfg(unix)]
#[test]
fn test_detect_file_reports_missing_input_with_host_file_utility() {
    if !FileCommandMimeDetector::is_available() {
        eprintln!("skipping: host file utility is unavailable");
        return;
    }
    let detector = FileCommandMimeDetector::new();
    let error = detector
        .detect_file_by_content(std::path::Path::new("qubit-mime-input-that-does-not-exist"))
        .expect_err("host file utility should reject a missing input");
    assert!(matches!(
        error,
        MimeError::DetectorBackend { .. } | MimeError::Command(_)
    ));
}

#[test]
#[ignore = "requires an explicitly prepared file binary"]
fn test_real_file_command_sync_entry_points() {
    use std::io::Cursor;

    use qubit_mime::MimeDetectionPolicy;

    assert!(
        FileCommandMimeDetector::is_available(),
        "real file command smoke requires file on PATH"
    );
    let path = std::env::temp_dir().join(format!("mime-file-command-api-{}.pdf", std::process::id()));
    std::fs::write(&path, b"%PDF-1.7\n").expect("test PDF should be created");
    let detector = FileCommandMimeDetector::new();
    assert!(FileBasedMimeDetector::max_test_bytes(&detector) > 0);
    assert!(FileBasedMimeDetector::core(&detector).max_buffer_size() > 0);
    assert_eq!(
        vec!["application/pdf"],
        FileBasedMimeDetector::guess_from_filename(&detector, "document.pdf")
    );
    assert_eq!(
        vec!["application/pdf"],
        FileBasedMimeDetector::guess_from_local_file(&detector, &path)
            .expect("file-based local path should use the system file command")
    );
    assert_eq!(
        Some("application/pdf".to_owned()),
        detector
            .detect_file_by_content(&path)
            .expect("direct content helper should use the command result")
    );
    assert_eq!(
        Some("application/pdf".to_owned()),
        detector
            .detect_file(&path, MimeDetectionPolicy::VerifyContent)
            .expect("detector file API should verify file content")
    );
    let mut reader = Cursor::new(b"%PDF-1.7\n".to_vec());
    reader.set_position(4);
    assert_eq!(
        Some("application/pdf".to_owned()),
        detector
            .detect_reader(&mut reader, Some("document.pdf"), MimeDetectionPolicy::VerifyContent)
            .expect("reader API should stage and inspect the input")
    );
    assert_eq!(
        4,
        reader.position(),
        "reader position is restored after the command call"
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn test_public_core_repository_and_runner_accessors_preserve_detector_state() {
    use std::sync::Arc;

    use qubit_mime::FfprobeCommandMediaStreamClassifier;

    let repository = MimeRepository::empty();
    let mut detector = FileCommandMimeDetector::with_repository(&repository);

    assert!(std::ptr::eq(&repository, detector.repository()));
    assert!(detector.core().max_buffer_size() > 0);
    detector
        .core_mut()
        .set_media_stream_classifier(Some(Arc::new(FfprobeCommandMediaStreamClassifier::new())));
    assert!(
        detector.core().media_stream_classifier().is_some(),
        "mutating the shared core should install the requested classifier"
    );
    detector.core_mut().set_media_stream_classifier(None);
    assert!(detector.core().media_stream_classifier().is_none());

    let runner = CommandRunner::new(Duration::from_secs(7)).disable_logging(true);
    detector.set_command_runner(runner);
    assert_eq!(
        Some(Duration::from_secs(7)),
        detector.command_runner().configured_timeout()
    );
    assert!(detector.command_runner().is_logging_disabled());

    let debug = format!("{detector:?}");
    assert!(debug.contains("FileCommandMimeDetector"));
    assert!(debug.contains("execution_services_configured: false"));
}
