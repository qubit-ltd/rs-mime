// =============================================================================
//    Copyright (c) 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::mpsc;
use std::task::Context;
use std::task::Poll;
use std::task::Wake;
use std::task::Waker;

use qubit_atomic::Atomic;
use qubit_mime::AsyncMediaStreamClassifierBackend;
use qubit_mime::AsyncMediaStreamClassifierProvider;
use qubit_mime::AsyncMimeDetectorBackend;
use qubit_mime::AsyncMimeDetectorProvider;
use qubit_mime::BorrowedMimeInput;
use qubit_mime::ContentRequirement;
use qubit_mime::FixedMimeExecutionPort;
use qubit_mime::InputExtent;
use qubit_mime::InspectedExtent;
use qubit_mime::MediaStreamClassifier;
use qubit_mime::MediaStreamClassifierRegistry;
use qubit_mime::MediaStreamType;
use qubit_mime::MimeCandidate;
use qubit_mime::MimeCandidates;
use qubit_mime::MimeCapability;
use qubit_mime::MimeConfig;
use qubit_mime::MimeDetectionPolicy;
use qubit_mime::MimeDetector;
use qubit_mime::MimeDetectorBackend;
use qubit_mime::MimeDetectorCore;
use qubit_mime::MimeDetectorRegistry;
use qubit_mime::MimeError;
use qubit_mime::MimeExecutionServices;
use qubit_mime::MimeFuture;
use qubit_mime::MimeOperationOptions;
use qubit_mime::MimeRepository;
use qubit_mime::OwnedMimeInput;
use qubit_mime::RandomAccessCapability;
use qubit_mime::detector::MimeRuntime;
use qubit_spi::ProviderDescriptor;
use qubit_spi::ProviderId;
use qubit_spi::ProviderMetadata;
use qubit_spi::ServiceProvider;
use qubit_spi::error::ProviderFailure;
use qubit_spi::provider_descriptor;

#[test]
fn test_operation_provider_same_object_and_path_replacement_uses_open_snapshot() {
    let manager = qubit_operation::OperationManager::new(Default::default()).unwrap();
    let group = manager.group(qubit_operation::GroupOptions { capacity: 2 }).unwrap();
    let services =
        MimeExecutionServices::new(manager, group, Arc::new(FixedMimeExecutionPort::new(1, 2)), 1024).unwrap();
    services.prepare().unwrap();

    let content = Arc::new(Mutex::new(b"%PDF".to_vec()));
    let opens = Arc::new(Atomic::<usize>::new(0));
    let (read_started_tx, read_started_rx) = mpsc::channel();
    let released = Arc::new(Atomic::<bool>::new(false));
    let read_waker = Arc::new(Mutex::new(None));
    let file_system = qubit_fs::AsyncFileSystem::from_spi(SnapshotGateFileSystem::new(
        Arc::clone(&content),
        Arc::clone(&opens),
        read_started_tx,
        Arc::clone(&released),
        Arc::clone(&read_waker),
        None,
    ))
    .unwrap();

    let registry = MimeDetectorRegistry::default();
    registry.register_async_provider(SnapshotProvider).unwrap();
    let runtime = MimeRuntime::builtin()
        .unwrap()
        .with_execution_services(services.clone())
        .with_async_provider_selection(&registry, &qubit_spi::ProviderSelection::named("snapshot").unwrap())
        .unwrap();
    let mut operation = runtime
        .try_submit_detection(
            OwnedMimeInput::Provider {
                file_system: Arc::new(file_system),
                path: qubit_fs::Path::parse("/input").unwrap(),
            },
            MimeOperationOptions::default(),
        )
        .unwrap_or_else(|_| panic!("prepared snapshot operation should be admitted"));

    read_started_rx
        .recv()
        .expect("provider read should reach its deterministic gate");
    *content.lock().unwrap() = b"NOPE".to_vec();
    released.store_seq_cst(true);
    read_waker
        .lock()
        .unwrap()
        .take()
        .expect("pending provider read should register a waker")
        .wake();

    match block_on(operation.wait_outcome()).unwrap() {
        qubit_operation::OperationOutcome::Succeeded(report) => {
            assert_eq!(report.mime_type.as_deref(), Some("application/x-snapshot"));
            assert_eq!(report.budget.bytes_read, 4);
        }
        other => panic!("operation should inspect the already-open object: {other:?}"),
    }
    assert_eq!(opens.load_seq_cst(), 1, "replacement must not reopen the path");
    let shutdown = services.shutdown();
    assert!(block_on(shutdown.wait_services_settled()).is_ok());
    assert!(shutdown.stop_services().is_ok());
}

#[test]
fn test_no_read_low_limit_association_does_not_cap_later_direct_provider() {
    use qubit_operation::ChildFailurePolicy;
    use qubit_operation::OperationOutcome;

    let mut manager_options = qubit_operation::ManagerOptions::default();
    manager_options.async_executor.worker_count = 3;
    let manager = qubit_operation::OperationManager::new(manager_options).unwrap();
    let group = manager.group(qubit_operation::GroupOptions { capacity: 2 }).unwrap();
    let services =
        MimeExecutionServices::new(manager.clone(), group, Arc::new(FixedMimeExecutionPort::new(1, 2)), 4).unwrap();
    services.prepare().unwrap();
    let registry = MimeDetectorRegistry::default();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    registry
        .register_async_provider(NoReadGateProvider {
            entered: entered_tx,
            release: Arc::new(Mutex::new(release_rx)),
            first_call: Arc::new(Atomic::<bool>::new(false)),
        })
        .unwrap();
    let runtime = MimeRuntime::builtin()
        .unwrap()
        .with_execution_services(services.clone())
        .with_async_provider_selection(&registry, &qubit_spi::ProviderSelection::named("no-read-gate").unwrap())
        .unwrap();
    let opens = Arc::new(Atomic::<usize>::new(0));
    let opens_body = Arc::clone(&opens);
    let parent_options = qubit_operation::OperationOptions {
        child_failure_policy: ChildFailurePolicy::ContinueSiblings,
        limits: qubit_operation::ScopeLimits {
            child_operations: 2,
            resources: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut parent = manager
        .as_async()
        .try_submit(parent_options, move |scope| {
            let body_runtime = runtime.clone();
            async move {
                let mut no_read = body_runtime
                    .try_submit_detection_in(
                        &scope,
                        OwnedMimeInput::Bytes {
                            content: b"%PDF".to_vec().into(),
                            extent: InputExtent::Complete,
                            filename: None,
                        },
                        MimeOperationOptions {
                            max_read_bytes: Some(1),
                            operation: qubit_operation::OperationOptions {
                                requirement: qubit_operation::ChildRequirement::Optional,
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    )
                    .unwrap_or_else(|failure| panic!("no-read child should be admitted: {:?}", failure.reason));
                entered_rx
                    .recv()
                    .expect("the no-read backend should hold its scope open");

                let file_system = Arc::new(
                    qubit_fs::AsyncFileSystem::from_spi(SnapshotGateFileSystem::new(
                        Arc::new(Mutex::new(b"%PDF".to_vec())),
                        Arc::clone(&opens_body),
                        mpsc::channel().0,
                        Arc::new(Atomic::<bool>::new(true)),
                        Arc::new(Mutex::new(None)),
                        None,
                    ))
                    .unwrap(),
                );
                let mut provider = body_runtime
                    .try_submit_detection_in(
                        &scope,
                        OwnedMimeInput::Provider {
                            file_system,
                            path: qubit_fs::Path::parse("/input").unwrap(),
                        },
                        MimeOperationOptions {
                            max_buffer_bytes: Some(4),
                            max_read_bytes: Some(4),
                            operation: qubit_operation::OperationOptions {
                                requirement: qubit_operation::ChildRequirement::Optional,
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    )
                    .unwrap_or_else(|failure| panic!("provider child should be admitted: {:?}", failure.reason));
                release_tx.send(()).unwrap();
                assert!(matches!(
                    no_read.wait_outcome().await.unwrap(),
                    OperationOutcome::Succeeded(_)
                ));
                let _ = no_read.wait_settlement().await;
                drop(no_read);
                let bytes_read = match provider.wait_outcome().await.unwrap() {
                    OperationOutcome::Succeeded(report) => report.budget.bytes_read,
                    other => panic!("provider should read the full requested prefix: {other:?}"),
                };
                let _ = provider.wait_settlement().await;
                drop(provider);
                assert!(matches!(
                    scope.reserve_resource(),
                    Err(qubit_operation::ResourceCapacityError::CapacityExceeded)
                ));
                Ok::<_, ()>(bytes_read)
            }
        })
        .unwrap();
    let bytes_read = match block_on(parent.wait_outcome()).unwrap() {
        OperationOutcome::Succeeded(bytes_read) => bytes_read,
        other => panic!("parent should finish successfully: {other:?}"),
    };
    let _ = block_on(parent.wait_settlement());
    assert_eq!(
        4, bytes_read,
        "the no-read one-byte scope must not cap its provider sibling"
    );
    assert_eq!(1, opens.load_seq_cst());

    let shutdown = services.shutdown();
    let _ = block_on(shutdown.wait_services_settled()).unwrap();
    let _ = shutdown.stop_services().unwrap();
}

#[test]
fn test_operation_provider_driver_loss_is_pending() {
    let manager = qubit_operation::OperationManager::new(Default::default()).unwrap();
    let group = manager.group(qubit_operation::GroupOptions { capacity: 2 }).unwrap();
    let services =
        MimeExecutionServices::new(manager, group, Arc::new(FixedMimeExecutionPort::new(1, 2)), 1024).unwrap();
    services.prepare().unwrap();

    let content = Arc::new(Mutex::new(b"%PDF".to_vec()));
    let opens = Arc::new(Atomic::<usize>::new(0));
    let (read_started_tx, read_started_rx) = mpsc::channel();
    let released = Arc::new(Atomic::<bool>::new(false));
    let owner_dropped = Arc::new(Atomic::<bool>::new(false));
    let (drop_started_tx, drop_started_rx) = mpsc::channel();
    let (drop_release_tx, drop_release_rx) = mpsc::channel();
    let reader_drop_gate = Arc::new(SnapshotReaderDropGate::new(drop_started_tx, drop_release_rx));
    let read_waker = Arc::new(Mutex::new(None));
    let file_system = qubit_fs::AsyncFileSystem::from_spi(
        SnapshotGateFileSystem::new(
            content,
            opens,
            read_started_tx,
            Arc::clone(&released),
            Arc::clone(&read_waker),
            Some(Arc::clone(&owner_dropped)),
        )
        .with_reader_drop_gate(Arc::clone(&reader_drop_gate)),
    )
    .unwrap();

    let registry = MimeDetectorRegistry::default();
    registry.register_async_provider(SnapshotProvider).unwrap();
    let runtime = MimeRuntime::builtin()
        .unwrap()
        .with_execution_services(services.clone())
        .with_async_provider_selection(&registry, &qubit_spi::ProviderSelection::named("snapshot").unwrap())
        .unwrap();
    let operation = runtime
        .try_submit_detection(
            OwnedMimeInput::Provider {
                file_system: Arc::new(file_system),
                path: qubit_fs::Path::parse("/input").unwrap(),
            },
            MimeOperationOptions::default(),
        )
        .unwrap_or_else(|_| panic!("prepared provider operation should be admitted"));
    let observer = operation.observer().as_sync();

    read_started_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("provider read should reach its deterministic gate");
    drop(operation);
    drop_started_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("cancellation should enter the controlled reader cleanup gate");

    let snapshot = observer.snapshot();
    assert!(snapshot.settlement.is_none(), "settlement must remain pending");
    assert!(
        !owner_dropped.load_seq_cst(),
        "the provider reader owner must survive loss of the caller handle"
    );

    let _ = drop_release_tx.send(());
    released.store_seq_cst(true);
    read_waker
        .lock()
        .unwrap()
        .take()
        .expect("pending provider read should register a waker")
        .wake();
    observer
        .wait_settlement()
        .expect("observer should see worker settlement");
    assert!(
        owner_dropped.load_seq_cst(),
        "the provider reader owner should be released after worker settlement"
    );

    let shutdown = services.shutdown();
    assert!(block_on(shutdown.wait_services_settled()).is_ok());
    assert!(shutdown.stop_services().is_ok());
}

#[test]
fn test_operation_provider_random_access_backend_preserves_sample_extent() {
    let manager = qubit_operation::OperationManager::new(Default::default()).unwrap();
    let group = manager.group(qubit_operation::GroupOptions { capacity: 2 }).unwrap();
    let services = MimeExecutionServices::new(
        manager,
        group,
        Arc::new(FixedMimeExecutionPort::new(1, 2)),
        16 * 1024 * 1024,
    )
    .unwrap();
    services.prepare().unwrap();

    let content = Arc::new(Mutex::new(b"sample-object".to_vec()));
    let opens = Arc::new(Atomic::<usize>::new(0));
    let (read_started, _read_started_rx) = mpsc::channel();
    let released = Arc::new(Atomic::<bool>::new(true));
    let read_waker = Arc::new(Mutex::new(None));
    let file_system = qubit_fs::AsyncFileSystem::from_spi(
        SnapshotGateFileSystem::new(content, Arc::clone(&opens), read_started, released, read_waker, None)
            .with_random_error_first_read(),
    )
    .unwrap();

    let registry = MimeDetectorRegistry::default();
    registry.register_async_provider(RandomAccessProvider).unwrap();
    let runtime = MimeRuntime::builtin()
        .unwrap()
        .with_execution_services(services.clone())
        .with_async_provider_selection(&registry, &qubit_spi::ProviderSelection::named("file").unwrap())
        .unwrap();
    let mut operation = runtime
        .try_submit_detection(
            OwnedMimeInput::Provider {
                file_system: Arc::new(file_system),
                path: qubit_fs::Path::parse("/sample").unwrap(),
            },
            MimeOperationOptions::default(),
        )
        .unwrap_or_else(|_| panic!("random-access provider operation should be admitted"));

    match block_on(operation.wait_outcome()).unwrap() {
        qubit_operation::OperationOutcome::Succeeded(report) => {
            assert_eq!(report.mime_type.as_deref(), Some("application/x-sampled"));
            assert_eq!(report.inspected_extent, InspectedExtent::RandomAccessSamples);
            assert_eq!(
                report.budget.bytes_read, 6,
                "repeated sample bytes are charged each time"
            );
        }
        other => panic!("random-access backend should report its sample extent: {other:?}"),
    }
    assert_eq!(
        opens.load_seq_cst(),
        1,
        "random sampling must retain one opened provider object"
    );
    let shutdown = services.shutdown();
    assert!(block_on(shutdown.wait_services_settled()).is_ok());
    assert!(shutdown.stop_services().is_ok());
}

#[test]
fn test_cancelled_prefix_child_charges_only_successful_bytes_to_sibling_budget() {
    assert_pending_prefix_child_charges_only_successful_bytes_to_sibling_budget(false);
}

#[test]
fn test_deadline_pending_prefix_child_charges_only_successful_bytes_to_sibling_budget() {
    assert_pending_prefix_child_charges_only_successful_bytes_to_sibling_budget(true);
}

fn assert_pending_prefix_child_charges_only_successful_bytes_to_sibling_budget(with_deadline: bool) {
    use qubit_operation::ChildFailurePolicy;
    use qubit_operation::OperationOutcome;
    use qubit_operation::StopReason;

    let expected_stop_reason = if with_deadline {
        StopReason::Timeout
    } else {
        StopReason::UserCancelled
    };

    let manager = qubit_operation::OperationManager::new(Default::default()).unwrap();
    let group = manager.group(qubit_operation::GroupOptions { capacity: 4 }).unwrap();
    let services =
        MimeExecutionServices::new(manager.clone(), group, Arc::new(FixedMimeExecutionPort::new(1, 2)), 4).unwrap();
    services.prepare().unwrap();
    let runtime = MimeRuntime::builtin()
        .unwrap()
        .with_execution_services(services.clone());
    let deadline_clock = with_deadline.then(|| Arc::new(super::operation_runtime_tests::DeadlineClock::new()));
    let deadline_clock_body = deadline_clock.clone();
    let opens = Arc::new(Atomic::<usize>::new(0));
    let opens_body = Arc::clone(&opens);
    let (pending_tx, pending_rx) = mpsc::channel();
    let parent_options = qubit_operation::OperationOptions {
        child_failure_policy: ChildFailurePolicy::ContinueSiblings,
        limits: qubit_operation::ScopeLimits {
            child_operations: 2,
            resources: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut parent = manager
        .as_async()
        .try_submit(parent_options, move |scope| {
            let body_runtime = runtime.clone();
            async move {
                let first_file_system = Arc::new(
                    qubit_fs::AsyncFileSystem::from_spi(
                        SnapshotGateFileSystem::new(
                            Arc::new(Mutex::new(b"%PDF".to_vec())),
                            Arc::clone(&opens_body),
                            pending_tx,
                            Arc::new(Atomic::<bool>::new(false)),
                            Arc::new(Mutex::new(None)),
                            None,
                        )
                        .with_pending_after_first_read(),
                    )
                    .unwrap(),
                );
                let operation_context = deadline_clock_body.as_ref().map_or_else(Default::default, |clock| {
                    qubit_operation::ContextOptions {
                        clock: Some(Arc::clone(clock) as Arc<dyn qubit_operation::ClockSource>),
                        deadline: Some(qubit_operation::Deadline::at(qubit_operation::MonotonicTime::new(
                            clock.domain,
                            10,
                        ))),
                        ..Default::default()
                    }
                });
                let first_options = MimeOperationOptions {
                    max_buffer_bytes: Some(4),
                    max_read_bytes: Some(4),
                    operation: qubit_operation::OperationOptions {
                        requirement: qubit_operation::ChildRequirement::Optional,
                        context: operation_context,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut first = body_runtime
                    .try_submit_detection_in(
                        &scope,
                        OwnedMimeInput::Provider {
                            file_system: first_file_system,
                            path: qubit_fs::Path::parse("/first").unwrap(),
                        },
                        first_options,
                    )
                    .unwrap_or_else(|failure| panic!("first child should be admitted: {:?}", failure.reason));
                pending_rx
                    .recv()
                    .expect("first read should complete and the second read should pend");
                if let Some(clock) = &deadline_clock_body {
                    assert!(
                        clock.active_registrations() > 0,
                        "child should register its fake deadline"
                    );
                    clock.advance_to(10);
                } else {
                    assert_eq!(
                        qubit_operation::StopRequestStatus::Accepted,
                        first.request_stop(StopReason::UserCancelled),
                    );
                }
                let first_stopped = matches!(
                    first.wait_outcome().await.unwrap(),
                    OperationOutcome::Stopped(ref report) if report.reason == expected_stop_reason
                );
                let _ = first.wait_settlement().await;
                drop(first);

                let over_limit_file_system = Arc::new(
                    qubit_fs::AsyncFileSystem::from_spi(SnapshotGateFileSystem::new(
                        Arc::new(Mutex::new(b"ABCD".to_vec())),
                        Arc::clone(&opens_body),
                        mpsc::channel().0,
                        Arc::new(Atomic::<bool>::new(true)),
                        Arc::new(Mutex::new(None)),
                        None,
                    ))
                    .unwrap(),
                );
                let mut over_limit = body_runtime
                    .try_submit_detection_in(
                        &scope,
                        OwnedMimeInput::Provider {
                            file_system: over_limit_file_system,
                            path: qubit_fs::Path::parse("/over-limit").unwrap(),
                        },
                        MimeOperationOptions {
                            max_buffer_bytes: Some(4),
                            max_read_bytes: Some(4),
                            operation: qubit_operation::OperationOptions {
                                requirement: qubit_operation::ChildRequirement::Optional,
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    )
                    .unwrap_or_else(|failure| panic!("over-limit child should be admitted: {:?}", failure.reason));
                let over_limit_rejected = matches!(
                    over_limit.wait_outcome().await.unwrap(),
                    OperationOutcome::Failed(qubit_mime::MimeError::BudgetExceeded { kind: "read", .. })
                );
                let _ = over_limit.wait_settlement().await;
                drop(over_limit);

                let second_file_system = Arc::new(
                    qubit_fs::AsyncFileSystem::from_spi(SnapshotGateFileSystem::new(
                        Arc::new(Mutex::new(b"ABCD".to_vec())),
                        Arc::clone(&opens_body),
                        mpsc::channel().0,
                        Arc::new(Atomic::<bool>::new(true)),
                        Arc::new(Mutex::new(None)),
                        None,
                    ))
                    .unwrap(),
                );
                let mut second = body_runtime
                    .try_submit_detection_in(
                        &scope,
                        OwnedMimeInput::Provider {
                            file_system: second_file_system,
                            path: qubit_fs::Path::parse("/second").unwrap(),
                        },
                        MimeOperationOptions {
                            max_buffer_bytes: Some(3),
                            max_read_bytes: Some(3),
                            operation: qubit_operation::OperationOptions {
                                requirement: qubit_operation::ChildRequirement::Optional,
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    )
                    .unwrap_or_else(|failure| panic!("second child should be admitted: {:?}", failure.reason));
                let second_bytes = match second.wait_outcome().await.unwrap() {
                    OperationOutcome::Succeeded(report) => report.budget.bytes_read,
                    other => panic!("second child should read the remaining prefix allowance: {other:?}"),
                };
                let _ = second.wait_settlement().await;
                drop(second);
                Ok::<_, ()>((first_stopped, over_limit_rejected, second_bytes))
            }
        })
        .unwrap();
    let (first_stopped, over_limit_rejected, second_bytes) = match block_on(parent.wait_outcome()).unwrap() {
        qubit_operation::OperationOutcome::Succeeded(result) => result,
        other => panic!("external parent should complete after both children: {other:?}"),
    };
    let _ = block_on(parent.wait_settlement());

    assert!(first_stopped);
    assert!(
        over_limit_rejected,
        "the sibling's full four-byte request exceeds the remaining three bytes"
    );
    assert_eq!(3, second_bytes, "the first child's one delivered byte remains charged");
    assert_eq!(2, opens.load_seq_cst(), "each sibling opens its provider once");

    let shutdown = services.shutdown();
    let _ = block_on(shutdown.wait_services_settled()).unwrap();
    let _ = shutdown.stop_services().unwrap();
}

#[test]
fn test_prefix_error_open_failure_eof_and_zero_settle_observed_bytes() {
    let options = |max_buffer_bytes| MimeOperationOptions {
        max_buffer_bytes: Some(max_buffer_bytes),
        max_read_bytes: Some(4),
        operation: qubit_operation::OperationOptions {
            requirement: qubit_operation::ChildRequirement::Optional,
            ..Default::default()
        },
        ..Default::default()
    };

    assert_prefix_child_then_sibling(
        SnapshotGateFileSystem::new(
            Arc::new(Mutex::new(b"ABCD".to_vec())),
            Arc::new(Atomic::<usize>::new(0)),
            mpsc::channel().0,
            Arc::new(Atomic::<bool>::new(true)),
            Arc::new(Mutex::new(None)),
            None,
        )
        .with_open_error(),
        options(4),
        None,
        4,
    );
    assert_prefix_child_then_sibling(
        SnapshotGateFileSystem::new(
            Arc::new(Mutex::new(b"ABCD".to_vec())),
            Arc::new(Atomic::<usize>::new(0)),
            mpsc::channel().0,
            Arc::new(Atomic::<bool>::new(true)),
            Arc::new(Mutex::new(None)),
            None,
        )
        .with_error_after_first_read(),
        options(4),
        None,
        3,
    );
    assert_prefix_child_then_sibling(
        SnapshotGateFileSystem::new(
            Arc::new(Mutex::new(b"A".to_vec())),
            Arc::new(Atomic::<usize>::new(0)),
            mpsc::channel().0,
            Arc::new(Atomic::<bool>::new(true)),
            Arc::new(Mutex::new(None)),
            None,
        ),
        options(4),
        Some(1),
        3,
    );
    assert_prefix_child_then_sibling(
        SnapshotGateFileSystem::new(
            Arc::new(Mutex::new(Vec::new())),
            Arc::new(Atomic::<usize>::new(0)),
            mpsc::channel().0,
            Arc::new(Atomic::<bool>::new(true)),
            Arc::new(Mutex::new(None)),
            None,
        ),
        options(4),
        Some(0),
        4,
    );
}

fn assert_prefix_child_then_sibling(
    first_file_system: SnapshotGateFileSystem,
    first_options: MimeOperationOptions,
    expected_first_bytes: Option<u64>,
    expected_second_bytes: u64,
) {
    use qubit_operation::ChildFailurePolicy;
    use qubit_operation::OperationOutcome;

    let manager = qubit_operation::OperationManager::new(Default::default()).unwrap();
    let group = manager.group(qubit_operation::GroupOptions { capacity: 4 }).unwrap();
    let services =
        MimeExecutionServices::new(manager.clone(), group, Arc::new(FixedMimeExecutionPort::new(1, 2)), 4).unwrap();
    services.prepare().unwrap();
    let runtime = MimeRuntime::builtin()
        .unwrap()
        .with_execution_services(services.clone());
    let opens = Arc::clone(&first_file_system.opens);
    let opens_body = Arc::clone(&opens);
    let parent_options = qubit_operation::OperationOptions {
        child_failure_policy: ChildFailurePolicy::ContinueSiblings,
        limits: qubit_operation::ScopeLimits {
            child_operations: 2,
            resources: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut parent = manager
        .as_async()
        .try_submit(parent_options, move |scope| {
            let body_runtime = runtime.clone();
            async move {
                let mut first = body_runtime
                    .try_submit_detection_in(
                        &scope,
                        OwnedMimeInput::Provider {
                            file_system: Arc::new(qubit_fs::AsyncFileSystem::from_spi(first_file_system).unwrap()),
                            path: qubit_fs::Path::parse("/first").unwrap(),
                        },
                        first_options,
                    )
                    .unwrap_or_else(|failure| panic!("first child should be admitted: {:?}", failure.reason));
                let first_bytes = match first.wait_outcome().await.unwrap() {
                    OperationOutcome::Succeeded(report) => Some(report.budget.bytes_read),
                    OperationOutcome::Failed(_) => None,
                    other => panic!("first child should finish normally or with an I/O error: {other:?}"),
                };
                let _ = first.wait_settlement().await;
                drop(first);

                if expected_second_bytes < 4 {
                    let over_limit_file_system = SnapshotGateFileSystem::new(
                        Arc::new(Mutex::new(b"ABCD".to_vec())),
                        Arc::clone(&opens_body),
                        mpsc::channel().0,
                        Arc::new(Atomic::<bool>::new(true)),
                        Arc::new(Mutex::new(None)),
                        None,
                    );
                    let mut over_limit = body_runtime
                        .try_submit_detection_in(
                            &scope,
                            OwnedMimeInput::Provider {
                                file_system: Arc::new(
                                    qubit_fs::AsyncFileSystem::from_spi(over_limit_file_system).unwrap(),
                                ),
                                path: qubit_fs::Path::parse("/over-limit").unwrap(),
                            },
                            MimeOperationOptions {
                                max_buffer_bytes: Some(4),
                                max_read_bytes: Some(4),
                                operation: qubit_operation::OperationOptions {
                                    requirement: qubit_operation::ChildRequirement::Optional,
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                        )
                        .unwrap_or_else(|failure| {
                            panic!("over-limit sibling should be admitted: {:?}", failure.reason)
                        });
                    let over_limit_rejected = matches!(
                        over_limit.wait_outcome().await.unwrap(),
                        OperationOutcome::Failed(qubit_mime::MimeError::BudgetExceeded { kind: "read", .. })
                    );
                    let _ = over_limit.wait_settlement().await;
                    drop(over_limit);
                    assert!(
                        over_limit_rejected,
                        "a full prefix request must exceed the remaining sibling allowance"
                    );
                }

                let second_file_system = SnapshotGateFileSystem::new(
                    Arc::new(Mutex::new(b"ABCD".to_vec())),
                    Arc::clone(&opens_body),
                    mpsc::channel().0,
                    Arc::new(Atomic::<bool>::new(true)),
                    Arc::new(Mutex::new(None)),
                    None,
                );
                let second_options = MimeOperationOptions {
                    max_buffer_bytes: Some(usize::try_from(expected_second_bytes).unwrap()),
                    max_read_bytes: Some(expected_second_bytes),
                    operation: qubit_operation::OperationOptions {
                        requirement: qubit_operation::ChildRequirement::Optional,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut second = body_runtime
                    .try_submit_detection_in(
                        &scope,
                        OwnedMimeInput::Provider {
                            file_system: Arc::new(qubit_fs::AsyncFileSystem::from_spi(second_file_system).unwrap()),
                            path: qubit_fs::Path::parse("/second").unwrap(),
                        },
                        second_options,
                    )
                    .unwrap_or_else(|failure| panic!("second child should be admitted: {:?}", failure.reason));
                let second_bytes = match second.wait_outcome().await.unwrap() {
                    OperationOutcome::Succeeded(report) => report.budget.bytes_read,
                    other => panic!("second child should read the remaining allowance: {other:?}"),
                };
                let _ = second.wait_settlement().await;
                drop(second);
                Ok::<_, ()>((first_bytes, second_bytes))
            }
        })
        .unwrap();
    let (first_bytes, second_bytes) = match block_on(parent.wait_outcome()).unwrap() {
        qubit_operation::OperationOutcome::Succeeded(result) => result,
        other => panic!("external parent should complete after both children: {other:?}"),
    };
    let _ = block_on(parent.wait_settlement());

    assert_eq!(expected_first_bytes, first_bytes);
    assert_eq!(expected_second_bytes, second_bytes);
    assert_eq!(2, opens.load_seq_cst());

    let shutdown = services.shutdown();
    let _ = block_on(shutdown.wait_services_settled()).unwrap();
    let _ = shutdown.stop_services().unwrap();
}

#[test]
fn test_complete_extension_always_uses_metered_sequential_reads_and_eof_probe() {
    let manager = qubit_operation::OperationManager::new(Default::default()).unwrap();
    let group = manager.group(qubit_operation::GroupOptions { capacity: 2 }).unwrap();
    let services =
        MimeExecutionServices::new(manager, group, Arc::new(FixedMimeExecutionPort::new(1, 2)), 1024).unwrap();
    services.prepare().unwrap();

    let opens = Arc::new(Atomic::<usize>::new(0));

    let registry = MimeDetectorRegistry::default();
    registry.register_async_provider(CompleteSessionProvider).unwrap();
    let runtime = MimeRuntime::builtin()
        .unwrap()
        .with_execution_services(services.clone())
        .with_async_provider_selection(
            &registry,
            &qubit_spi::ProviderSelection::named("complete-session").unwrap(),
        )
        .unwrap();
    for selector in ["file", "complete-session"] {
        let (read_started, _read_started_rx) = mpsc::channel();
        let file_system = qubit_fs::AsyncFileSystem::from_spi(SnapshotGateFileSystem::new(
            Arc::new(Mutex::new(b"full".to_vec())),
            Arc::clone(&opens),
            read_started,
            Arc::new(Atomic::<bool>::new(true)),
            Arc::new(Mutex::new(None)),
            None,
        ))
        .unwrap();
        let mut operation = runtime
            .try_submit_detection(
                OwnedMimeInput::Provider {
                    file_system: Arc::new(file_system),
                    path: qubit_fs::Path::parse("/complete").unwrap(),
                },
                MimeOperationOptions::default(),
            )
            .unwrap_or_else(|_| panic!("complete session operation should be admitted"));

        match block_on(operation.wait_outcome()).unwrap() {
            qubit_operation::OperationOutcome::Succeeded(report) => {
                assert_eq!(report.mime_type.as_deref(), Some("application/x-complete-session"));
                assert_eq!(
                    report.budget.bytes_read, 4,
                    "the EOF probe transfers no additional bytes"
                );
            }
            other => panic!("custom provider selected by {selector} should receive managed input: {other:?}"),
        }
    }
    assert_eq!(2, opens.load_seq_cst());
    let shutdown = services.shutdown();
    assert!(block_on(shutdown.wait_services_settled()).is_ok());
    assert!(shutdown.stop_services().is_ok());
}

#[test]
fn test_provider_capability_hook_can_reenter_runtime_before_submission_lock() {
    let manager = qubit_operation::OperationManager::new(Default::default()).unwrap();
    let group = manager.group(qubit_operation::GroupOptions { capacity: 2 }).unwrap();
    let services =
        MimeExecutionServices::new(manager, group, Arc::new(FixedMimeExecutionPort::new(1, 2)), 1024).unwrap();
    services.prepare().unwrap();

    let backend = Arc::new(ReentrantBackend::default());
    let registry = MimeDetectorRegistry::default();
    registry
        .register_async_provider(ReentrantProvider(Arc::clone(&backend)))
        .unwrap();
    let runtime = MimeRuntime::builtin()
        .unwrap()
        .with_execution_services(services.clone())
        .with_async_provider_selection(&registry, &qubit_spi::ProviderSelection::named("reentrant").unwrap())
        .unwrap();
    *backend.runtime.lock().unwrap() = Some(runtime.clone());

    let mut operation = runtime
        .try_submit_detection(
            OwnedMimeInput::bytes(Arc::from(b"outer".as_slice()), InputExtent::Complete),
            MimeOperationOptions::default(),
        )
        .unwrap_or_else(|_| panic!("reentrant capability hook must not block submission"));
    assert!(matches!(
        block_on(operation.wait_outcome()).unwrap(),
        qubit_operation::OperationOutcome::Succeeded(_)
    ));
    assert_eq!(2, backend.requirement_calls.load_seq_cst());
    assert_eq!(2, backend.random_access_calls.load_seq_cst());
    assert_eq!(2, backend.managed_reads_calls.load_seq_cst());

    let shutdown = services.shutdown();
    assert!(block_on(shutdown.wait_services_settled()).is_ok());
    assert!(shutdown.stop_services().is_ok());
}

#[derive(Debug)]
struct ReentrantProvider(Arc<ReentrantBackend>);

impl ProviderMetadata for ReentrantProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::new(ProviderId::new("reentrant").unwrap())
    }
}

impl AsyncMimeDetectorProvider for ReentrantProvider {
    fn create_async_backend(
        &self,
        _config: &MimeConfig,
        _services: &MimeExecutionServices,
    ) -> Result<Arc<dyn AsyncMimeDetectorBackend>, MimeError> {
        let backend: Arc<dyn AsyncMimeDetectorBackend> = self.0.clone();
        Ok(backend)
    }
}

#[derive(Debug, Default)]
struct ReentrantBackend {
    runtime: Mutex<Option<MimeRuntime>>,
    reentered: Atomic<bool>,
    requirement_calls: Atomic<usize>,
    random_access_calls: Atomic<usize>,
    managed_reads_calls: Atomic<usize>,
}

impl AsyncMimeDetectorBackend for ReentrantBackend {
    fn content_requirement(&self) -> ContentRequirement {
        self.requirement_calls.seq_cst().fetch_add(1);
        if !self.reentered.seq_cst().swap(true) {
            let runtime = self
                .runtime
                .lock()
                .unwrap()
                .clone()
                .expect("runtime installed before submit");
            let mut nested = runtime
                .try_submit_detection(
                    OwnedMimeInput::bytes(Arc::from(b"nested".as_slice()), InputExtent::Complete),
                    MimeOperationOptions::default(),
                )
                .unwrap_or_else(|_| panic!("capability reentry should admit a nested operation"));
            assert!(matches!(
                block_on(nested.wait_outcome()).unwrap(),
                qubit_operation::OperationOutcome::Succeeded(_)
            ));
        }
        ContentRequirement::Prefix(0)
    }

    fn random_access_capability(&self) -> RandomAccessCapability {
        self.random_access_calls.seq_cst().fetch_add(1);
        RandomAccessCapability::Unsupported
    }

    fn uses_managed_provider_reads(&self) -> bool {
        self.managed_reads_calls.seq_cst().fetch_add(1);
        false
    }

    fn guess_content_in<'a>(
        &'a self,
        _scope: &'a qubit_operation::OperationScope,
        _input: BorrowedMimeInput<'a>,
        _options: &'a MimeOperationOptions,
    ) -> MimeFuture<'a, MimeCandidates> {
        Box::pin(async {
            Ok(MimeCandidates {
                candidates: vec![MimeCandidate {
                    mime_type: "application/x-reentrant".into(),
                    rank: 0,
                }],
                inspected_extent: InspectedExtent::Prefix(0),
                retained_prefix: Vec::new(),
                staging_bytes: 0,
            })
        })
    }
}

#[derive(Debug)]
struct SnapshotProvider;

impl ProviderMetadata for SnapshotProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::new(ProviderId::new("snapshot").unwrap())
    }
}

impl AsyncMimeDetectorProvider for SnapshotProvider {
    fn create_async_backend(
        &self,
        _config: &MimeConfig,
        _services: &MimeExecutionServices,
    ) -> Result<Arc<dyn AsyncMimeDetectorBackend>, MimeError> {
        Ok(Arc::new(SnapshotBackend))
    }
}

#[derive(Debug)]
struct SnapshotBackend;

impl AsyncMimeDetectorBackend for SnapshotBackend {
    fn content_requirement(&self) -> ContentRequirement {
        ContentRequirement::Prefix(4)
    }

    fn random_access_capability(&self) -> RandomAccessCapability {
        RandomAccessCapability::Unsupported
    }

    fn guess_content_in<'a>(
        &'a self,
        _scope: &'a qubit_operation::OperationScope,
        input: BorrowedMimeInput<'a>,
        _options: &'a MimeOperationOptions,
    ) -> MimeFuture<'a, MimeCandidates> {
        Box::pin(async move {
            let content = match input {
                BorrowedMimeInput::Bytes { content, .. } => content,
                BorrowedMimeInput::Provider { .. } | BorrowedMimeInput::ManagedProvider { .. } => {
                    panic!("default Prefix backends must receive bounded bytes")
                }
            };
            assert_eq!(content, b"%PDF", "the opened reader must retain its original snapshot");
            Ok(MimeCandidates {
                candidates: vec![MimeCandidate {
                    mime_type: "application/x-snapshot".into(),
                    rank: 0,
                }],
                inspected_extent: InspectedExtent::Prefix(content.len()),
                retained_prefix: content.to_vec(),
                staging_bytes: 0,
            })
        })
    }
}

#[derive(Debug)]
struct NoReadGateProvider {
    entered: mpsc::Sender<()>,
    release: Arc<Mutex<mpsc::Receiver<()>>>,
    first_call: Arc<Atomic<bool>>,
}

impl ProviderMetadata for NoReadGateProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::new(ProviderId::new("no-read-gate").unwrap())
    }
}

impl AsyncMimeDetectorProvider for NoReadGateProvider {
    fn create_async_backend(
        &self,
        _config: &MimeConfig,
        _services: &MimeExecutionServices,
    ) -> Result<Arc<dyn AsyncMimeDetectorBackend>, MimeError> {
        Ok(Arc::new(NoReadGateBackend {
            entered: self.entered.clone(),
            release: Arc::clone(&self.release),
            first_call: Arc::clone(&self.first_call),
        }))
    }
}

#[derive(Debug)]
struct NoReadGateBackend {
    entered: mpsc::Sender<()>,
    release: Arc<Mutex<mpsc::Receiver<()>>>,
    first_call: Arc<Atomic<bool>>,
}

impl AsyncMimeDetectorBackend for NoReadGateBackend {
    fn content_requirement(&self) -> ContentRequirement {
        ContentRequirement::Prefix(4)
    }

    fn random_access_capability(&self) -> RandomAccessCapability {
        RandomAccessCapability::Unsupported
    }

    fn guess_content_in<'a>(
        &'a self,
        _scope: &'a qubit_operation::OperationScope,
        input: BorrowedMimeInput<'a>,
        _options: &'a MimeOperationOptions,
    ) -> MimeFuture<'a, MimeCandidates> {
        let wait = !self.first_call.seq_cst().swap(true);
        let entered = self.entered.clone();
        let release = Arc::clone(&self.release);
        Box::pin(async move {
            if wait {
                entered.send(()).unwrap();
                release.lock().unwrap().recv().unwrap();
            }
            let content = match input {
                BorrowedMimeInput::Bytes { content, .. } => content,
                BorrowedMimeInput::Provider { .. } | BorrowedMimeInput::ManagedProvider { .. } => {
                    panic!("prefix provider should receive bounded bytes")
                }
            };
            Ok(MimeCandidates {
                candidates: vec![MimeCandidate {
                    mime_type: "application/x-no-read-gate".into(),
                    rank: 0,
                }],
                inspected_extent: InspectedExtent::Prefix(content.len()),
                retained_prefix: content.to_vec(),
                staging_bytes: 0,
            })
        })
    }
}

#[derive(Debug)]
struct RandomAccessProvider;

impl ProviderMetadata for RandomAccessProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::new(ProviderId::new("file").unwrap())
    }
}

impl AsyncMimeDetectorProvider for RandomAccessProvider {
    fn create_async_backend(
        &self,
        _config: &MimeConfig,
        _services: &MimeExecutionServices,
    ) -> Result<Arc<dyn AsyncMimeDetectorBackend>, MimeError> {
        Ok(Arc::new(RandomAccessBackend))
    }
}

#[derive(Debug)]
struct RandomAccessBackend;

impl AsyncMimeDetectorBackend for RandomAccessBackend {
    fn content_requirement(&self) -> ContentRequirement {
        ContentRequirement::Prefix(1)
    }

    fn random_access_capability(&self) -> RandomAccessCapability {
        RandomAccessCapability::SamplesSameObject
    }

    fn guess_content_in<'a>(
        &'a self,
        _scope: &'a qubit_operation::OperationScope,
        input: BorrowedMimeInput<'a>,
        _options: &'a MimeOperationOptions,
    ) -> MimeFuture<'a, MimeCandidates> {
        Box::pin(async move {
            let BorrowedMimeInput::ManagedProvider { session, .. } = input else {
                panic!("random-access provider must receive its metered session")
            };
            let mut failed_sample = [0xCC; 3];
            assert!(session.read_at(7, &mut failed_sample).await.is_err());
            assert_eq!([0xCC; 3], failed_sample, "partial error bytes stay in private scratch");
            let mut sample = [0; 3];
            assert_eq!(3, session.read_at(7, &mut sample).await?);
            assert_eq!(&sample, b"obj");
            assert_eq!(3, session.read_at(7, &mut sample).await?);
            Ok(MimeCandidates {
                candidates: vec![MimeCandidate {
                    mime_type: "application/x-sampled".into(),
                    rank: 0,
                }],
                inspected_extent: InspectedExtent::RandomAccessSamples,
                retained_prefix: Vec::new(),
                staging_bytes: 0,
            })
        })
    }
}

#[derive(Debug)]
struct CompleteSessionProvider;

impl ProviderMetadata for CompleteSessionProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::new(ProviderId::new("file").unwrap())
            .with_aliases(["complete-session"])
            .unwrap()
    }
}

impl AsyncMimeDetectorProvider for CompleteSessionProvider {
    fn create_async_backend(
        &self,
        _config: &MimeConfig,
        _services: &MimeExecutionServices,
    ) -> Result<Arc<dyn AsyncMimeDetectorBackend>, MimeError> {
        Ok(Arc::new(CompleteSessionBackend))
    }
}

#[derive(Debug)]
struct CompleteSessionBackend;

impl AsyncMimeDetectorBackend for CompleteSessionBackend {
    fn content_requirement(&self) -> ContentRequirement {
        ContentRequirement::Complete
    }

    fn random_access_capability(&self) -> RandomAccessCapability {
        RandomAccessCapability::Unsupported
    }

    fn uses_managed_provider_reads(&self) -> bool {
        false
    }

    fn guess_content_in<'a>(
        &'a self,
        _scope: &'a qubit_operation::OperationScope,
        input: BorrowedMimeInput<'a>,
        _options: &'a MimeOperationOptions,
    ) -> MimeFuture<'a, MimeCandidates> {
        Box::pin(async move {
            let BorrowedMimeInput::ManagedProvider { session, .. } = input else {
                panic!("complete extension backend must opt into a metered session")
            };
            let mut bytes = [0; 8];
            assert_eq!(4, session.read(&mut bytes).await?);
            assert_eq!(&bytes[..4], b"full");
            assert_eq!(0, session.read(&mut bytes).await?, "complete reads need an EOF probe");
            Ok(MimeCandidates {
                candidates: vec![MimeCandidate {
                    mime_type: "application/x-complete-session".into(),
                    rank: 0,
                }],
                inspected_extent: InspectedExtent::Complete,
                retained_prefix: Vec::new(),
                staging_bytes: 0,
            })
        })
    }
}

struct SnapshotGateFileSystem {
    properties: qubit_fs::spi::ProviderProperties,
    content: Arc<Mutex<Vec<u8>>>,
    opens: Arc<Atomic<usize>>,
    read_started: mpsc::Sender<()>,
    released: Arc<Atomic<bool>>,
    read_waker: Arc<Mutex<Option<Waker>>>,
    owner_dropped: Option<Arc<Atomic<bool>>>,
    reader_drop_gate: Option<Arc<SnapshotReaderDropGate>>,
    random_error_first_read: bool,
    pending_after_first_read: bool,
    open_error: bool,
    error_after_first_read: bool,
}

impl SnapshotGateFileSystem {
    fn new(
        content: Arc<Mutex<Vec<u8>>>,
        opens: Arc<Atomic<usize>>,
        read_started: mpsc::Sender<()>,
        released: Arc<Atomic<bool>>,
        read_waker: Arc<Mutex<Option<Waker>>>,
        owner_dropped: Option<Arc<Atomic<bool>>>,
    ) -> Self {
        use qubit_fs::metadata::FileSystemCapabilities;
        use qubit_fs::metadata::FileSystemCapability;
        use qubit_fs::metadata::FileSystemId;
        use qubit_fs::metadata::FileSystemInfo;
        use qubit_fs::metadata::FileSystemLimits;
        use qubit_fs::metadata::SymlinkPolicy;
        use qubit_fs::path::PathConstraints;
        use qubit_fs::path::PathSemantics;
        use qubit_fs::spi::ProviderOperation;
        use qubit_fs::spi::ProviderOperations;
        let properties = qubit_fs::spi::ProviderProperties::new(
            FileSystemInfo::new(
                FileSystemId::new("mime-operation-snapshot").unwrap(),
                "mime-operation-snapshot",
                PathSemantics::Hierarchical,
            ),
            ProviderOperations::new()
                .with(ProviderOperation::OpenReader)
                .with(ProviderOperation::OpenRandomAccessReader),
            FileSystemCapabilities::new()
                .with_guaranteed(FileSystemCapability::Read)
                .with_guaranteed(FileSystemCapability::RangeRead),
            FileSystemLimits::unknown(),
            PathConstraints::absolute(),
            SymlinkPolicy::Reject,
        )
        .unwrap();
        Self {
            properties,
            content,
            opens,
            read_started,
            released,
            read_waker,
            owner_dropped,
            reader_drop_gate: None,
            random_error_first_read: false,
            pending_after_first_read: false,
            open_error: false,
            error_after_first_read: false,
        }
    }

    fn with_random_error_first_read(mut self) -> Self {
        self.random_error_first_read = true;
        self
    }

    fn with_pending_after_first_read(mut self) -> Self {
        self.pending_after_first_read = true;
        self
    }

    fn with_open_error(mut self) -> Self {
        self.open_error = true;
        self
    }

    fn with_error_after_first_read(mut self) -> Self {
        self.error_after_first_read = true;
        self
    }

    fn with_reader_drop_gate(mut self, gate: Arc<SnapshotReaderDropGate>) -> Self {
        self.reader_drop_gate = Some(gate);
        self
    }
}

impl qubit_fs::spi::AsyncFileSystemSpi for SnapshotGateFileSystem {
    fn properties(&self) -> qubit_fs::spi::ProviderProperties {
        self.properties.clone()
    }

    fn stat<'a>(
        &'a self,
        _request: qubit_fs::spi::StatRequest<'a>,
    ) -> qubit_fs::spi::SpiFuture<'a, qubit_fs::FsResult<qubit_fs::spi::StatResponse>> {
        Box::pin(async { panic!("runtime prefix reading must not stat provider input") })
    }

    fn open_reader<'a>(
        &'a self,
        request: qubit_fs::spi::OpenReaderRequest<'a>,
    ) -> qubit_fs::spi::SpiFuture<'a, qubit_fs::FsResult<qubit_fs::spi::OpenedAsyncReader>> {
        self.opens.seq_cst().fetch_add(1);
        if self.open_error {
            return Box::pin(async {
                Err(qubit_fs::FsError::new(
                    qubit_fs::error::FsErrorKind::Io,
                    qubit_fs::error::FsOperation::OpenReader,
                    "injected reader open failure",
                ))
            });
        }
        let snapshot = self.content.lock().unwrap().clone();
        let info = qubit_fs::metadata::OpenedFileInfo::new(
            qubit_fs::metadata::FileSystemId::new("mime-operation-snapshot").unwrap(),
            request.path().clone(),
        );
        let input = SnapshotGateInput {
            bytes: snapshot,
            offset: 0,
            read_started: Some(self.read_started.clone()),
            released: Arc::clone(&self.released),
            read_waker: Arc::clone(&self.read_waker),
            owner_dropped: self.owner_dropped.as_ref().map(Arc::clone),
            reader_drop_gate: self.reader_drop_gate.as_ref().map(Arc::clone),
            pending_after_first_read: self.pending_after_first_read,
            error_after_first_read: self.error_after_first_read,
        };
        Box::pin(async move { Ok(qubit_fs::spi::OpenedAsyncReader::new(info, Box::new(input))) })
    }

    fn open_random_access_reader<'a>(
        &'a self,
        request: qubit_fs::spi::OpenReaderRequest<'a>,
    ) -> qubit_fs::spi::SpiFuture<'a, qubit_fs::FsResult<qubit_fs::spi::OpenedAsyncRandomAccessReader>> {
        self.opens.seq_cst().fetch_add(1);
        let snapshot = self.content.lock().unwrap().clone();
        let error_first_read = self.random_error_first_read;
        let info = qubit_fs::metadata::OpenedFileInfo::new(
            qubit_fs::metadata::FileSystemId::new("mime-operation-snapshot").unwrap(),
            request.path().clone(),
        )
        .with_metadata(
            qubit_fs::metadata::FileMetadata::new(qubit_fs::metadata::FileKind::File)
                .with_len(Some(snapshot.len() as u64)),
        );
        Box::pin(async move {
            Ok(qubit_fs::spi::OpenedAsyncRandomAccessReader::new(
                info,
                Box::new(SnapshotRandomSession {
                    content: snapshot,
                    error_first_read,
                }),
            ))
        })
    }
}

struct SnapshotRandomSession {
    content: Vec<u8>,
    error_first_read: bool,
}

impl qubit_fs::spi::AsyncRandomAccessReadSession for SnapshotRandomSession {
    fn read_at_async<'a>(
        self: Pin<&'a mut Self>,
        offset: u64,
        output: &'a mut [u8],
    ) -> qubit_fs::spi::SpiFuture<'a, qubit_fs::FsResult<usize>> {
        Box::pin(async move {
            let this = self.get_mut();
            if this.error_first_read {
                this.error_first_read = false;
                if !output.is_empty() {
                    output[0] = b'!';
                }
                return Err(qubit_fs::FsError::new(
                    qubit_fs::error::FsErrorKind::Io,
                    qubit_fs::error::FsOperation::Read,
                    "injected partial random-access failure",
                ));
            }
            let offset = usize::try_from(offset).unwrap_or(usize::MAX);
            let count = output.len().min(this.content.len().saturating_sub(offset));
            output[..count].copy_from_slice(&this.content[offset..offset + count]);
            Ok(count)
        })
    }
}

struct SnapshotGateInput {
    bytes: Vec<u8>,
    offset: usize,
    read_started: Option<mpsc::Sender<()>>,
    released: Arc<Atomic<bool>>,
    read_waker: Arc<Mutex<Option<Waker>>>,
    owner_dropped: Option<Arc<Atomic<bool>>>,
    reader_drop_gate: Option<Arc<SnapshotReaderDropGate>>,
    pending_after_first_read: bool,
    error_after_first_read: bool,
}

impl Drop for SnapshotGateInput {
    fn drop(&mut self) {
        if let Some(gate) = &self.reader_drop_gate {
            gate.block_cleanup();
        }
        if let Some(owner_dropped) = &self.owner_dropped {
            owner_dropped.store_seq_cst(true);
        }
    }
}

struct SnapshotReaderDropGate {
    started: mpsc::Sender<()>,
    released: Mutex<mpsc::Receiver<()>>,
}

impl SnapshotReaderDropGate {
    fn new(started: mpsc::Sender<()>, released: mpsc::Receiver<()>) -> Self {
        Self {
            started,
            released: Mutex::new(released),
        }
    }

    fn block_cleanup(&self) {
        let _ = self.started.send(());
        let _ = self
            .released
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5));
    }
}

impl qubit_io::AsyncInput for SnapshotGateInput {
    type Item = u8;

    unsafe fn poll_read_unchecked(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        output: &mut [u8],
        index: usize,
        count: usize,
    ) -> Poll<Result<usize, qubit_io::TransferError>> {
        let this = self.get_mut();
        if this.pending_after_first_read && this.offset > 0 && !this.released.load_seq_cst() {
            *this.read_waker.lock().unwrap() = Some(context.waker().clone());
            if let Some(sender) = this.read_started.take() {
                sender.send(()).expect("test should observe the blocked second read");
            }
            return Poll::Pending;
        }
        if this.error_after_first_read && this.offset > 0 {
            return Poll::Ready(Err(qubit_io::TransferError::from_io(
                std::io::Error::other("injected read error after one byte"),
                qubit_io::TransferProgress::Exact(1),
            )));
        }
        if !this.released.load_seq_cst() && !this.pending_after_first_read {
            *this.read_waker.lock().unwrap() = Some(context.waker().clone());
            if let Some(sender) = this.read_started.take() {
                sender.send(()).expect("test should observe the blocked read");
            }
            return Poll::Pending;
        }
        let length = count.min(this.bytes.len().saturating_sub(this.offset)).min(
            if (this.pending_after_first_read || this.error_after_first_read) && this.offset == 0 {
                1
            } else {
                usize::MAX
            },
        );
        output[index..index + length].copy_from_slice(&this.bytes[this.offset..this.offset + length]);
        this.offset += length;
        Poll::Ready(Ok(length))
    }
}

struct ThreadWake(std::thread::Thread);
impl Wake for ThreadWake {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(ThreadWake(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = Box::pin(future);
    loop {
        match Pin::as_mut(&mut future).poll(&mut cx) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::park(),
        }
    }
}

#[test]
fn test_operation_provider_registration_is_pure() {
    let registry = MimeDetectorRegistry::default();
    let counts = Arc::new([
        Atomic::<usize>::new(0),
        Atomic::<usize>::new(0),
        Atomic::<usize>::new(0),
    ]);
    registry.register(CountedProvider(Arc::clone(&counts))).unwrap();
    let _resolved = registry.resolve().unwrap();
    assert_eq!(registry.provider_ids().len(), 1);
    assert_eq!(counts[0].load_seq_cst(), 0, "factory calls");
    assert_eq!(counts[1].load_seq_cst(), 0, "I/O or model initialization");
    assert_eq!(counts[2].load_seq_cst(), 0, "executor startup");
}

#[test]
fn test_file_provider_rejects_classifier_without_same_object_support() {
    let manager = qubit_operation::OperationManager::new(Default::default()).unwrap();
    let group = manager.group(qubit_operation::GroupOptions { capacity: 2 }).unwrap();
    let services =
        MimeExecutionServices::new(manager, group, Arc::new(FixedMimeExecutionPort::new(1, 2)), 1024).unwrap();
    let detector_registry = MimeDetectorRegistry::builtin();
    let classifier_registry = MediaStreamClassifierRegistry::builtin();
    let error = detector_registry
        .create_async_backend_with_classifier(
            &qubit_spi::ProviderSelection::named("file").unwrap(),
            &MimeConfig::default(),
            &services,
            Some(
                classifier_registry
                    .create_async_backend(
                        &qubit_spi::ProviderSelection::named("ffprobe").unwrap(),
                        &MimeConfig::default(),
                        &services,
                    )
                    .unwrap()
                    .1,
            ),
        )
        .unwrap_err();

    assert!(matches!(
        error,
        MimeError::UnsupportedCapability {
            capability: MimeCapability::SameObjectRefinement
        }
    ));
}

#[derive(Debug)]
struct CountedProvider(Arc<[Atomic<usize>; 3]>);

impl ServiceProvider<qubit_mime::MimeDetectorSpec> for CountedProvider {
    fn create_configured(
        &self,
        _config: &MimeConfig,
    ) -> Result<Arc<dyn qubit_mime::MimeDetector>, ProviderFailure<qubit_mime::MimeError>> {
        self.0[0].seq_cst().fetch_add(1);
        self.0[1].seq_cst().fetch_add(1);
        self.0[2].seq_cst().fetch_add(1);
        Ok(Arc::new(crate::support::DirectBackendDetector::new()))
    }
}

impl ProviderMetadata for CountedProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        provider_descriptor!("counted-provider")
    }
}

#[test]
fn test_operation_provider_sync_only_is_rejected() {
    let provider = SyncPanicProvider;
    let registry = MimeDetectorRegistry::default();
    registry.register(provider).unwrap();
    let manager = qubit_operation::OperationManager::new(Default::default()).unwrap();
    let group = manager.group(qubit_operation::GroupOptions { capacity: 1 }).unwrap();
    let services =
        MimeExecutionServices::new(manager, group, Arc::new(FixedMimeExecutionPort::new(1, 1)), 1024).unwrap();
    let selection = qubit_spi::ProviderSelection::named("sync-panic").unwrap();
    let result = registry.create_async_backend(&selection, &MimeConfig::default(), &services);
    assert!(matches!(result, Err(qubit_mime::MimeError::AsyncUnsupported)));

    let detector = crate::support::DirectBackendDetector::new();
    let result = block_on(detector.guess_from_content_async(b"hello"));
    assert!(matches!(result, Err(qubit_mime::MimeError::AsyncUnsupported)));
}

#[derive(Debug)]
struct AsyncTestProvider(Arc<Atomic<usize>>);

impl ProviderMetadata for AsyncTestProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::new(ProviderId::new("sync-panic").unwrap())
    }
}

impl AsyncMimeDetectorProvider for AsyncTestProvider {
    fn create_async_backend(
        &self,
        _config: &MimeConfig,
        _services: &MimeExecutionServices,
    ) -> Result<Arc<dyn AsyncMimeDetectorBackend>, MimeError> {
        Ok(Arc::new(AsyncTestBackend(Arc::clone(&self.0))) as Arc<dyn AsyncMimeDetectorBackend>)
    }
}

#[derive(Debug)]
struct AsyncTestBackend(Arc<Atomic<usize>>);

#[derive(Debug)]
struct OrderedCandidatesProvider(Vec<MimeCandidate>);

impl ProviderMetadata for OrderedCandidatesProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::new(ProviderId::new("ordered-candidates").unwrap())
    }
}

impl AsyncMimeDetectorProvider for OrderedCandidatesProvider {
    fn create_async_backend(
        &self,
        _config: &MimeConfig,
        _services: &MimeExecutionServices,
    ) -> Result<Arc<dyn AsyncMimeDetectorBackend>, MimeError> {
        Ok(Arc::new(OrderedCandidatesBackend(self.0.clone())))
    }
}

#[derive(Debug)]
struct OrderedCandidatesBackend(Vec<MimeCandidate>);

impl AsyncMimeDetectorBackend for OrderedCandidatesBackend {
    fn content_requirement(&self) -> ContentRequirement {
        ContentRequirement::Prefix(1)
    }

    fn random_access_capability(&self) -> RandomAccessCapability {
        RandomAccessCapability::Unsupported
    }

    fn guess_content_in<'a>(
        &'a self,
        _scope: &'a qubit_operation::OperationScope,
        input: BorrowedMimeInput<'a>,
        _options: &'a MimeOperationOptions,
    ) -> MimeFuture<'a, MimeCandidates> {
        Box::pin(async move {
            let inspected = match input {
                BorrowedMimeInput::Bytes { content, .. } => content.len(),
                _ => panic!("prefix provider should receive bytes"),
            };
            Ok(MimeCandidates {
                candidates: self.0.clone(),
                inspected_extent: InspectedExtent::Prefix(inspected),
                retained_prefix: Vec::new(),
                staging_bytes: 0,
            })
        })
    }
}

#[test]
fn test_operation_provider_uses_candidate_position_for_rank_conflicts_and_ties() {
    let cases = [
        (
            vec![
                MimeCandidate {
                    mime_type: "application/x-first".into(),
                    rank: 9,
                },
                MimeCandidate {
                    mime_type: "application/x-lower-rank".into(),
                    rank: 0,
                },
            ],
            "application/x-first",
        ),
        (
            vec![
                MimeCandidate {
                    mime_type: "application/x-tie-first".into(),
                    rank: 4,
                },
                MimeCandidate {
                    mime_type: "application/x-tie-second".into(),
                    rank: 4,
                },
            ],
            "application/x-tie-first",
        ),
    ];
    for (candidates, expected) in cases {
        let registry = MimeDetectorRegistry::default();
        registry
            .register_async_provider(OrderedCandidatesProvider(candidates))
            .unwrap();
        let manager = qubit_operation::OperationManager::new(Default::default()).unwrap();
        let group = manager.group(qubit_operation::GroupOptions { capacity: 2 }).unwrap();
        let services =
            MimeExecutionServices::new(manager, group, Arc::new(FixedMimeExecutionPort::new(1, 2)), 16).unwrap();
        services.prepare().unwrap();
        let runtime = MimeRuntime::builtin()
            .unwrap()
            .with_execution_services(services.clone())
            .with_async_provider_selection(
                &registry,
                &qubit_spi::ProviderSelection::named("ordered-candidates").unwrap(),
            )
            .unwrap();
        let mut operation = runtime
            .try_submit_detection(
                OwnedMimeInput::bytes(Arc::from(b"x".as_slice()), InputExtent::Complete),
                MimeOperationOptions::default(),
            )
            .unwrap_or_else(|_| panic!("ordered candidate operation should be accepted"));
        match block_on(operation.wait_outcome()).unwrap() {
            qubit_operation::OperationOutcome::Succeeded(report) => {
                assert_eq!(Some(expected), report.mime_type.as_deref());
            }
            other => panic!("ordered candidate operation should succeed: {other:?}"),
        }
        let shutdown = services.shutdown();
        assert!(block_on(shutdown.wait_services_settled()).is_ok());
        assert!(shutdown.stop_services().is_ok());
    }
}

impl AsyncMimeDetectorBackend for AsyncTestBackend {
    fn content_requirement(&self) -> ContentRequirement {
        ContentRequirement::Prefix(4)
    }

    fn random_access_capability(&self) -> RandomAccessCapability {
        RandomAccessCapability::Unsupported
    }

    fn guess_content_in<'a>(
        &'a self,
        _scope: &'a qubit_operation::OperationScope,
        input: BorrowedMimeInput<'a>,
        _options: &'a MimeOperationOptions,
    ) -> MimeFuture<'a, MimeCandidates> {
        Box::pin(async move {
            let inspected = match input {
                BorrowedMimeInput::Bytes { content, .. } => content.len(),
                BorrowedMimeInput::Provider { .. } | BorrowedMimeInput::ManagedProvider { .. } => {
                    panic!("default Prefix backends must receive bounded bytes")
                }
            };
            self.0.seq_cst().fetch_add(1);
            Ok(MimeCandidates {
                candidates: vec![qubit_mime::MimeCandidate {
                    mime_type: "application/x-async".into(),
                    rank: 0,
                }],
                inspected_extent: InspectedExtent::Prefix(inspected),
                retained_prefix: vec![],
                staging_bytes: 0,
            })
        })
    }
}

#[test]
fn test_operation_provider_selected_backend_runs_async_without_sync_factory() {
    let registry = MimeDetectorRegistry::default();
    registry.register(SyncPanicProvider).unwrap();
    let calls = Arc::new(Atomic::<usize>::new(0));
    registry
        .register_async_provider(AsyncTestProvider(Arc::clone(&calls)))
        .unwrap();

    let manager = qubit_operation::OperationManager::new(Default::default()).unwrap();
    let group = manager.group(qubit_operation::GroupOptions { capacity: 4 }).unwrap();
    let services =
        MimeExecutionServices::new(manager, group, Arc::new(FixedMimeExecutionPort::new(1, 4)), 1024).unwrap();
    services.prepare().unwrap();
    let selection = qubit_spi::ProviderSelection::named("sync-panic").unwrap();
    let runtime = MimeRuntime::builtin()
        .unwrap()
        .with_execution_services(services.clone())
        .with_async_provider_selection(&registry, &selection)
        .unwrap();
    let mut operation = runtime
        .try_submit_detection(
            OwnedMimeInput::bytes(Arc::from(&b"data"[..]), InputExtent::Complete),
            MimeOperationOptions::default(),
        )
        .unwrap_or_else(|_| panic!("selected async provider should accept root operation"));
    let outcome = block_on(operation.wait_outcome()).unwrap();
    match outcome {
        qubit_operation::OperationOutcome::Succeeded(report) => {
            assert_eq!(report.mime_type.as_deref(), Some("application/x-async"));
            assert_eq!(report.backend_id, "sync-panic");
        }
        other => panic!("async backend operation failed: {other:?}"),
    }
    assert_eq!(calls.load_seq_cst(), 1);
    let shutdown = services.shutdown();
    assert!(block_on(shutdown.wait_services_settled()).is_ok());
    assert!(shutdown.stop_services().is_ok());
}

#[test]
fn test_operation_provider_sync_child_keeps_repository_backend_after_async_selection() {
    let registry = MimeDetectorRegistry::default();
    registry.register(SyncPanicProvider).unwrap();
    registry
        .register_async_provider(AsyncTestProvider(Arc::new(Atomic::<usize>::new(0))))
        .unwrap();

    let manager = qubit_operation::OperationManager::new(Default::default()).unwrap();
    let group = manager.group(qubit_operation::GroupOptions { capacity: 2 }).unwrap();
    let services = MimeExecutionServices::new(
        manager.clone(),
        group,
        Arc::new(FixedMimeExecutionPort::new(1, 2)),
        1024,
    )
    .unwrap();
    services.prepare().unwrap();
    let runtime = MimeRuntime::builtin()
        .unwrap()
        .with_execution_services(services.clone())
        .with_async_provider_selection(&registry, &qubit_spi::ProviderSelection::named("sync-panic").unwrap())
        .unwrap();

    let child_slot = Arc::new(Mutex::new(None));
    let body_slot = Arc::clone(&child_slot);
    let body_runtime = runtime.clone();
    let mut parent = manager
        .try_submit(Default::default(), move |scope| {
            let child = body_runtime.try_submit_detection_sync_in(
                &scope,
                OwnedMimeInput::bytes(Arc::from(&b"%PDF-1.7"[..]), InputExtent::Complete),
                MimeOperationOptions::default(),
            );
            match child {
                Ok(child) => {
                    *body_slot.lock().unwrap() = Some(child);
                    Ok::<_, MimeError>(true)
                }
                Err(_) => Ok(false),
            }
        })
        .unwrap();
    assert!(matches!(
        parent.wait_outcome().unwrap(),
        qubit_operation::OperationOutcome::Succeeded(true)
    ));
    let mut child = child_slot
        .lock()
        .unwrap()
        .take()
        .expect("sync child should be accepted");
    match child.wait_outcome().unwrap() {
        qubit_operation::OperationOutcome::Succeeded(report) => {
            assert_eq!(report.mime_type.as_deref(), Some("application/pdf"));
            assert_eq!(report.backend_id, "repository");
        }
        other => panic!("sync child should use the runtime repository backend: {other:?}"),
    }

    let shutdown = services.shutdown();
    assert!(block_on(shutdown.wait_services_settled()).is_ok());
    assert!(shutdown.stop_services().is_ok());
}

#[test]
fn test_operation_provider_runtime_keeps_injected_repository() {
    let repository = MimeRepository::from_xml(
        r#"<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="application/x-runtime-only">
    <magic priority="50"><match type="string" value="RUNTIME-ONLY" offset="0"/></magic>
  </mime-type>
</mime-info>"#,
    )
    .expect("custom runtime repository should parse");
    let runtime = MimeRuntime::new(MimeConfig::default(), Arc::new(repository));
    let manager = qubit_operation::OperationManager::new(Default::default()).unwrap();
    let group = manager.group(qubit_operation::GroupOptions { capacity: 4 }).unwrap();
    let services =
        MimeExecutionServices::new(manager, group, Arc::new(FixedMimeExecutionPort::new(1, 4)), 1024).unwrap();
    services.prepare().unwrap();
    let runtime = runtime.with_execution_services(services.clone());
    let mut operation = runtime
        .try_submit_detection(
            OwnedMimeInput::bytes(Arc::from(&b"RUNTIME-ONLY"[..]), InputExtent::Complete),
            MimeOperationOptions::default(),
        )
        .unwrap_or_else(|_| panic!("custom repository operation should be admitted"));
    let outcome = block_on(operation.wait_outcome()).unwrap();
    match outcome {
        qubit_operation::OperationOutcome::Succeeded(report) => {
            assert_eq!(report.mime_type.as_deref(), Some("application/x-runtime-only"));
        }
        other => panic!("runtime should use its injected repository: {other:?}"),
    }
    let shutdown = services.shutdown();
    assert!(block_on(shutdown.wait_services_settled()).is_ok());
    assert!(shutdown.stop_services().is_ok());
}

#[derive(Debug)]
struct RefinementProvider;

impl ProviderMetadata for RefinementProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::new(ProviderId::new("async-refinement").unwrap())
    }
}

impl AsyncMimeDetectorProvider for RefinementProvider {
    fn create_async_backend(
        &self,
        config: &MimeConfig,
        _services: &MimeExecutionServices,
    ) -> Result<Arc<dyn AsyncMimeDetectorBackend>, MimeError> {
        Ok(Arc::new(RefinementBackend::new(config.clone(), None)))
    }

    fn create_async_backend_with_classifier(
        &self,
        config: &MimeConfig,
        _services: &MimeExecutionServices,
        classifier: Option<Arc<dyn AsyncMediaStreamClassifierBackend>>,
    ) -> Result<Arc<dyn AsyncMimeDetectorBackend>, MimeError> {
        Ok(Arc::new(RefinementBackend::new(config.clone(), classifier)))
    }
}

#[derive(Debug)]
struct RefinementBackend {
    core: MimeDetectorCore,
}

impl RefinementBackend {
    fn new(config: MimeConfig, classifier: Option<Arc<dyn AsyncMediaStreamClassifierBackend>>) -> Self {
        let mut core = MimeDetectorCore::new(config);
        core.set_media_stream_classifier(Some(Arc::new(PanicSyncClassifier)));
        core.set_async_media_stream_classifier(classifier);
        Self { core }
    }
}

impl AsyncMimeDetectorBackend for RefinementBackend {
    fn content_requirement(&self) -> ContentRequirement {
        ContentRequirement::Prefix(4)
    }

    fn random_access_capability(&self) -> RandomAccessCapability {
        RandomAccessCapability::Unsupported
    }

    fn guess_content_in<'a>(
        &'a self,
        scope: &'a qubit_operation::OperationScope,
        input: BorrowedMimeInput<'a>,
        options: &'a MimeOperationOptions,
    ) -> MimeFuture<'a, MimeCandidates> {
        Box::pin(async move {
            let filename = match input {
                BorrowedMimeInput::Bytes { filename, .. } => filename,
                BorrowedMimeInput::Provider { path, .. } => path.file_name(),
                BorrowedMimeInput::ManagedProvider { filename, .. } => filename,
            };
            let from_filename = filename
                .filter(|name| name.ends_with(".webm"))
                .map(|_| vec!["video/webm".to_owned()])
                .unwrap_or_default();
            let selected = self
                .core
                .select_result_in(scope, &from_filename, &["video/webm".to_owned()], input, options)
                .await?;
            Ok(MimeCandidates {
                candidates: selected
                    .into_iter()
                    .map(|mime_type| MimeCandidate { mime_type, rank: 0 })
                    .collect(),
                inspected_extent: InspectedExtent::Prefix(4),
                retained_prefix: Vec::new(),
                staging_bytes: 0,
            })
        })
    }
}

#[derive(Debug)]
struct PanicSyncClassifier;

impl MediaStreamClassifier for PanicSyncClassifier {
    fn classify_file(&self, _file: &std::path::Path) -> Result<MediaStreamType, MimeError> {
        panic!("async managed refinement must not call sync classifier")
    }

    fn classify_reader(&self, _reader: &mut dyn std::io::Read) -> Result<MediaStreamType, MimeError> {
        panic!("async managed refinement must not call sync classifier")
    }
}

#[test]
fn test_operation_selected_async_classifier_refines_managed_runtime_without_sync_call() {
    let mut raw_config = qubit_config::Config::new();
    raw_config
        .set(qubit_mime::CONFIG_MIME_ENABLE_PRECISE_DETECTION, true)
        .unwrap();
    raw_config
        .set(qubit_mime::CONFIG_MIME_PRECISE_DETECTION_PATTERNS, "webm")
        .unwrap();
    raw_config
        .set(
            qubit_mime::CONFIG_MIME_AMBIGUOUS_MIME_MAPPING,
            "webm:video/webm,audio/webm",
        )
        .unwrap();
    let config = MimeConfig::from_config(&raw_config).unwrap();

    let detector_registry = MimeDetectorRegistry::default();
    detector_registry.register(SyncPanicProvider).unwrap();
    detector_registry.register_async_provider(RefinementProvider).unwrap();
    let classifier_calls = Arc::new(Atomic::<usize>::new(0));
    let classifier_registry = MediaStreamClassifierRegistry::default();
    classifier_registry
        .register_async_provider(AsyncClassifierProvider(Arc::clone(&classifier_calls)))
        .unwrap();

    let manager = qubit_operation::OperationManager::new(Default::default()).unwrap();
    let group = manager.group(qubit_operation::GroupOptions { capacity: 8 }).unwrap();
    let services =
        MimeExecutionServices::new(manager, group, Arc::new(FixedMimeExecutionPort::new(1, 8)), 1024).unwrap();
    services.prepare().unwrap();

    let runtime =
        MimeRuntime::new(config, Arc::new(MimeRepository::bundled().clone())).with_execution_services(services.clone());
    let detector_selection = qubit_spi::ProviderSelection::named("async-refinement").unwrap();
    let classifier_selection = qubit_spi::ProviderSelection::named("async-classifier").unwrap();
    let selected = runtime
        .clone()
        .with_async_provider_selection_and_classifier(
            &detector_registry,
            &detector_selection,
            &classifier_registry,
            &classifier_selection,
        )
        .unwrap_or_else(|_| panic!("selected providers should build async backend"));

    let mut preferred = selected
        .try_submit_detection(
            OwnedMimeInput::bytes(Arc::from(&b"webm"[..]), InputExtent::Complete).with_filename("sample.webm"),
            MimeOperationOptions {
                policy: MimeDetectionPolicy::PreferFilename,
                ..MimeOperationOptions::default()
            },
        )
        .unwrap_or_else(|_| panic!("preferred runtime should admit operation"));
    assert!(matches!(
        block_on(preferred.wait_outcome()).unwrap(),
        qubit_operation::OperationOutcome::Succeeded(ref report)
            if report.mime_type.as_deref() == Some("video/webm")
    ));
    assert_eq!(classifier_calls.load_seq_cst(), 0);

    let mut refined = selected
        .try_submit_detection(
            OwnedMimeInput::bytes(Arc::from(&b"webm"[..]), InputExtent::Complete).with_filename("sample.webm"),
            MimeOperationOptions::default(),
        )
        .unwrap_or_else(|_| panic!("refining runtime should admit operation"));
    assert!(matches!(
        block_on(refined.wait_outcome()).unwrap(),
        qubit_operation::OperationOutcome::Succeeded(ref report)
            if report.mime_type.as_deref() == Some("audio/webm")
    ));
    assert_eq!(classifier_calls.load_seq_cst(), 1);

    let no_classifier = runtime
        .with_async_provider_selection(&detector_registry, &detector_selection)
        .unwrap_or_else(|_| panic!("runtime without classifier should admit operation"));
    let mut unchanged = no_classifier
        .try_submit_detection(
            OwnedMimeInput::bytes(Arc::from(&b"webm"[..]), InputExtent::Complete).with_filename("sample.webm"),
            MimeOperationOptions::default(),
        )
        .unwrap_or_else(|_| panic!("runtime without classifier should admit operation"));
    assert!(matches!(
        block_on(unchanged.wait_outcome()).unwrap(),
        qubit_operation::OperationOutcome::Succeeded(ref report)
            if report.mime_type.as_deref() == Some("video/webm")
    ));
    assert_eq!(classifier_calls.load_seq_cst(), 1);

    let shutdown = services.shutdown();
    assert!(block_on(shutdown.wait_services_settled()).is_ok());
    assert!(shutdown.stop_services().is_ok());
}

#[derive(Debug)]
struct SyncPanicProvider;

impl ServiceProvider<qubit_mime::MimeDetectorSpec> for SyncPanicProvider {
    fn create_configured(&self, _config: &MimeConfig) -> Result<Arc<dyn MimeDetector>, ProviderFailure<MimeError>> {
        panic!("sync-only async selection called sync factory")
    }
}

impl ProviderMetadata for SyncPanicProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::new(ProviderId::new("sync-panic").unwrap())
    }
}

#[derive(Debug)]
struct AsyncClassifierProvider(Arc<Atomic<usize>>);

impl ProviderMetadata for AsyncClassifierProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::new(ProviderId::new("async-classifier").unwrap())
    }
}

impl AsyncMediaStreamClassifierProvider for AsyncClassifierProvider {
    fn create_async_backend(
        &self,
        _config: &MimeConfig,
        _services: &MimeExecutionServices,
    ) -> Result<Arc<dyn AsyncMediaStreamClassifierBackend>, MimeError> {
        Ok(Arc::new(AsyncTestClassifier(Arc::clone(&self.0))))
    }
}

#[derive(Debug)]
struct AsyncTestClassifier(Arc<Atomic<usize>>);

impl AsyncMediaStreamClassifierBackend for AsyncTestClassifier {
    fn classify_in<'a>(
        &'a self,
        _scope: &'a qubit_operation::OperationScope,
        _input: BorrowedMimeInput<'a>,
        _options: &'a MimeOperationOptions,
    ) -> MimeFuture<'a, MediaStreamType> {
        Box::pin(async move {
            self.0.seq_cst().fetch_add(1);
            Ok(MediaStreamType::AudioOnly)
        })
    }
}

#[test]
fn test_operation_classifier_async_factory_is_selected_and_invoked() {
    let calls = Arc::new(Atomic::<usize>::new(0));
    let registry = MediaStreamClassifierRegistry::default();
    registry
        .register_async_provider(AsyncClassifierProvider(Arc::clone(&calls)))
        .unwrap();
    let manager = qubit_operation::OperationManager::new(Default::default()).unwrap();
    let group = manager.group(qubit_operation::GroupOptions { capacity: 2 }).unwrap();
    let services = MimeExecutionServices::new(
        manager,
        group.clone(),
        Arc::new(FixedMimeExecutionPort::new(1, 2)),
        1024,
    )
    .unwrap();
    let selection = qubit_spi::ProviderSelection::named("async-classifier").unwrap();
    let (_, backend) = registry
        .create_async_backend(&selection, &MimeConfig::default(), &services)
        .unwrap();
    let mut operation = group
        .as_async()
        .try_submit(Default::default(), move |scope| {
            let backend = Arc::clone(&backend);
            async move {
                backend
                    .classify_in(
                        &scope,
                        BorrowedMimeInput::Bytes {
                            content: b"sample",
                            extent: InputExtent::Complete,
                            filename: None,
                        },
                        &MimeOperationOptions::default(),
                    )
                    .await
            }
        })
        .unwrap();
    assert!(matches!(
        block_on(operation.wait_outcome()).unwrap(),
        qubit_operation::OperationOutcome::Succeeded(MediaStreamType::AudioOnly)
    ));
    assert_eq!(calls.load_seq_cst(), 1);
}
