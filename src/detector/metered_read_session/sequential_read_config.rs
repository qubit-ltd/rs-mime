// =============================================================================
//    Copyright (c) 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Configuration for one sequential managed provider read session.

use qubit_operation::OperationContext;

/// Limits and operation state for one sequential provider read session.
pub(crate) struct SequentialReadConfig {
    /// The operation state checked before each provider I/O operation.
    pub(crate) operation_context: OperationContext,
    /// The maximum bytes delivered by this session.
    pub(crate) request_limit: u64,
    /// The maximum bytes delivered by one read.
    pub(crate) payload_limit: usize,
    /// Optional logical prefix limit, independent of read budgets.
    pub(crate) logical_window: Option<usize>,
}
