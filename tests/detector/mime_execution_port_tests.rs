// =============================================================================
//    Copyright (c) 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

//! The execution port preserves dispatch ownership across lifecycle changes.

use std::sync::Arc;

use qubit_atomic::Atomic;
use qubit_mime::MimeError;
use qubit_mime::MimeExecutionPort;

#[derive(Debug)]
struct RejectingPort;

impl MimeExecutionPort for RejectingPort {
    fn prepare(&self) -> Result<(), MimeError> {
        Ok(())
    }

    fn shutdown(&self) -> Result<(), MimeError> {
        Ok(())
    }
}

#[derive(Debug)]
struct AcceptingPort {
    prepared: Atomic<bool>,
    stopped: Atomic<bool>,
}

impl MimeExecutionPort for AcceptingPort {
    fn prepare(&self) -> Result<(), MimeError> {
        self.prepared.store_seq_cst(true);
        Ok(())
    }

    fn try_dispatch(&self, job: Box<dyn FnOnce() + Send + 'static>) -> Result<(), Box<dyn FnOnce() + Send + 'static>> {
        if !self.prepared.load_seq_cst() || self.stopped.load_seq_cst() {
            return Err(job);
        }
        job();
        Ok(())
    }

    fn shutdown(&self) -> Result<(), MimeError> {
        self.stopped.store_seq_cst(true);
        Ok(())
    }
}

#[test]
fn test_execution_port_accepts_jobs_only_during_prepared_lifecycle() {
    let port = AcceptingPort {
        prepared: Atomic::<bool>::new(false),
        stopped: Atomic::<bool>::new(false),
    };
    let calls = Arc::new(Atomic::<bool>::new(false));
    let first = Arc::clone(&calls);
    let rejected = port
        .try_dispatch(Box::new(move || first.store_seq_cst(true)))
        .unwrap_err();
    assert!(!calls.load_seq_cst());
    port.prepare().unwrap();
    let accepted = Arc::clone(&calls);
    assert!(
        port.try_dispatch(Box::new(move || accepted.store_seq_cst(true)))
            .is_ok()
    );
    assert!(calls.load_seq_cst());
    port.shutdown().unwrap();
    let after_stop = Arc::clone(&calls);
    assert!(
        port.try_dispatch(Box::new(move || after_stop.store_seq_cst(false)))
            .is_err()
    );
    rejected();
    assert!(calls.load_seq_cst(), "rejected job remains caller-owned");
}

#[test]
fn test_default_dispatch_rejection_returns_unconsumed_job() {
    RejectingPort.prepare().unwrap();
    let called = Arc::new(Atomic::<bool>::new(false));
    let job_called = Arc::clone(&called);
    let job = Box::new(move || job_called.store_seq_cst(true));
    let returned = RejectingPort
        .try_dispatch(job)
        .expect_err("default port does not accept work");
    assert!(!called.load_seq_cst());
    returned();
    assert!(called.load_seq_cst());
    RejectingPort.shutdown().unwrap();
}
