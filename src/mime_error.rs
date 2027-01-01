// =============================================================================
//    Copyright (c) 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Error type used by MIME database parsing and detection.

use qubit_command::CommandError;
use qubit_config::ConfigError;
use qubit_fs::FsError;
use qubit_io::TransferError;
use qubit_local_files::LocalFileError;
use qubit_operation::AdmissionError;
use qubit_operation::ChildFailureSummary;
use qubit_operation::ExecutionFailure;
use qubit_operation::GroupBindingError;
use qubit_operation::ObservationError;
use qubit_operation::PanicSummary;
use qubit_operation::ResourceManageErrorKind;
use qubit_operation::StopReport;
use roxmltree::Error as XmlError;
use thiserror::Error;

mod mime_capability;
pub use mime_capability::MimeCapability;

/// Error type for MIME repository parsing and I/O backed detection.
///
/// # Examples
///
/// ```
/// use qubit_mime::MimeError;
/// let error = MimeError::EmptyMagicMatchers;
/// assert!(error.to_string().contains("magic"));
/// ```
#[must_use]
#[derive(Debug, Error)]
pub enum MimeError {
    /// A synchronous-only backend was selected for an asynchronous request.
    #[error("selected MIME backend does not support asynchronous execution")]
    AsyncUnsupported,
    /// An asynchronous provider selection could not be resolved.
    #[error("{0}")]
    ProviderSelection(
        /// Human-readable selection diagnostic retaining unknown selectors.
        String,
    ),
    /// Managed asynchronous execution requires explicitly configured services.
    #[error("MIME execution services are required for this operation")]
    ExecutionServicesRequired,
    /// A MIME operation could not bind to its configured operation group.
    #[error("failed to bind MIME operation group: {0}")]
    GroupBinding(
        /// Binding failure from the shared operation group.
        #[source]
        GroupBindingError,
    ),
    /// A MIME command child was rejected by the shared operation manager.
    #[error("MIME command operation was rejected: {0}")]
    OperationAdmission(
        /// Admission failure returned by the shared operation manager.
        #[source]
        Box<AdmissionError>,
    ),
    /// A managed command could not enter the configured bounded worker queue.
    #[error("MIME command worker queue is busy")]
    CommandQueueBusy,
    /// A MIME command child stopped before producing a result.
    #[error("MIME command operation stopped: {0:?}")]
    OperationStopped(
        /// Stop reason and acceptance state for the child operation.
        Box<StopReport>,
    ),
    /// A MIME command child panicked while executing.
    #[error("MIME command operation panicked: {0:?}")]
    OperationPanicked(
        /// Panic details reported by the operation executor.
        Box<PanicSummary>,
    ),
    /// The shared executor failed to run a MIME command child.
    #[error("MIME command operation could not execute: {0:?}")]
    OperationExecutionFailed(
        /// Execution failure reported by the shared executor.
        Box<ExecutionFailure>,
    ),
    /// An admitted MIME child could not commit its reserved parent read-tree
    /// anchor.
    #[error("failed to commit parent read-budget binding after admission: {0:?}")]
    ReadBudgetBinding(
        /// Resource-scope failure raised when the admitted body commits.
        ResourceManageErrorKind,
    ),
    /// A required MIME command child failed.
    #[error("required MIME command child failed: {0:?}")]
    ChildOperationFailed(
        /// Summary of a required child operation failure.
        Box<ChildFailureSummary>,
    ),
    /// MIME shutdown observation is not ready for the requested stage.
    #[error("MIME operation shutdown is still pending")]
    OperationShutdownPending,
    /// An operation group could not complete its requested shutdown.
    #[error("MIME operation group shutdown failed: {0}")]
    OperationShutdown(
        /// Observation error returned during group shutdown.
        #[source]
        ObservationError,
    ),
    /// A cumulative or per-request operation budget is invalid.
    #[error("invalid MIME operation budget")]
    InvalidOperationBudget,
    /// Input does not provide the extent required by the selected backend.
    #[error("MIME input range is insufficient: required {required} bytes, available {available}")]
    InputRange {
        /// Minimum number of bytes required by the selected backend.
        required: usize,
        /// Number of bytes available from the input.
        available: usize,
    },
    /// Input changed while the operation was inspecting the opened object.
    #[error("MIME input changed during inspection")]
    InputChanged,
    /// The requested backend capability is not supported.
    #[error("MIME backend does not support capability: {capability:?}")]
    UnsupportedCapability {
        /// Capability required by the attempted operation.
        capability: MimeCapability,
    },
    /// An input or staging budget was exceeded.
    #[error("MIME {kind} budget exceeded: requested {requested}, limit {limit}")]
    BudgetExceeded {
        /// Budget category that was exceeded.
        kind: &'static str,
        /// Amount requested by the operation.
        requested: u64,
        /// Maximum amount allowed by the budget.
        limit: u64,
    },
    /// The detector requires the complete resource rather than a prefix.
    #[error("complete content is required for MIME detection")]
    CompleteContentRequired,
    /// A MIME name is not a valid `type/subtype` token.
    #[error("invalid MIME name '{name}': {reason}")]
    InvalidMimeName {
        /// Invalid MIME name.
        name: String,
        /// Validation detail.
        reason: String,
    },

    /// A magic priority exceeds the shared MIME-info maximum.
    #[error("invalid MIME magic priority: {priority}")]
    InvalidMagicPriority {
        /// Invalid priority.
        priority: u16,
    },

    /// A magic rule has no root matchers.
    #[error("MIME magic rule requires at least one matcher")]
    EmptyMagicMatchers,

    /// A canonical MIME name or alias is declared more than once.
    #[error("duplicate canonical MIME name or alias: {name}")]
    DuplicateMimeName {
        /// Duplicate name.
        name: String,
    },

    /// A configuration value is syntactically valid but violates a MIME rule.
    #[error("invalid MIME configuration value '{key}': {value} ({reason})")]
    InvalidConfigurationValue {
        /// Configuration key.
        key: &'static str,
        /// Invalid value.
        value: String,
        /// Validation detail.
        reason: String,
    },

    /// A glob weight was outside the freedesktop MIME range `0..=100`.
    #[error("invalid MIME glob weight: {weight}")]
    InvalidGlobWeight {
        /// Invalid glob weight.
        weight: u16,
    },

    /// A magic matcher definition is internally inconsistent.
    #[error("invalid MIME magic matcher: {reason}")]
    InvalidMagicMatcher {
        /// Human-readable validation failure.
        reason: String,
    },

    /// An XML attribute is missing or malformed.
    #[error("invalid XML attribute '{attribute}' on <{element}>: '{value}' ({reason})")]
    InvalidXmlAttribute {
        /// Element carrying the invalid attribute.
        element: String,
        /// Invalid attribute name.
        attribute: String,
        /// Invalid attribute value.
        value: String,
        /// Human-readable validation failure.
        reason: String,
    },

    /// An XML element is missing required content or has invalid children.
    #[error("invalid XML element <{element}>: {reason}")]
    InvalidXmlElement {
        /// Invalid element name.
        element: String,
        /// Human-readable validation failure.
        reason: String,
    },

    /// A detector or classifier input cannot be processed.
    #[error("invalid MIME classifier input: {reason}")]
    InvalidClassifierInput {
        /// Human-readable validation failure.
        reason: String,
    },

    /// A detector read path would allocate a buffer above the configured limit.
    #[error(
        "MIME detector buffer allocation exceeds configured limit: requested {requested} bytes, limit {limit} bytes"
    )]
    BufferLimitExceeded {
        /// Requested byte buffer size.
        requested: usize,
        /// Configured maximum byte buffer size.
        limit: usize,
    },

    /// A detector read path could not reserve its requested buffer capacity.
    #[error("MIME detector could not allocate a {requested}-byte buffer: {source}")]
    BufferAllocationFailed {
        /// Requested buffer capacity.
        requested: usize,
        /// Allocation failure reported by `Vec::try_reserve_exact`.
        #[source]
        source: std::collections::TryReserveError,
    },

    /// A detector provider name or alias is already registered.
    #[error("duplicate MIME detector name or alias: {name}")]
    DuplicateDetectorName {
        /// Duplicate provider name or alias.
        name: String,
    },

    /// A detector provider name or alias is empty.
    #[error("MIME detector name must not be empty")]
    EmptyDetectorName,

    /// A detector provider name or alias is malformed.
    #[error("invalid MIME detector name '{name}': {reason}")]
    InvalidDetectorName {
        /// Invalid provider name.
        name: String,
        /// Human-readable validation failure.
        reason: String,
    },

    /// A detector provider could not be found.
    #[error("unknown MIME detector: {name}")]
    UnknownDetector {
        /// Requested provider name or alias.
        name: String,
    },

    /// A detector provider exists but is not available in this environment.
    #[error("MIME detector '{name}' is unavailable: {reason}")]
    DetectorUnavailable {
        /// Requested provider name or alias.
        name: String,
        /// Human-readable unavailability reason.
        reason: String,
    },

    /// No configured detector provider could be created.
    #[error("no available MIME detector: {reason}")]
    NoAvailableDetector {
        /// Human-readable failure summary.
        reason: String,
    },

    /// A detector backend failed with an implementation-specific error.
    #[error("MIME detector backend '{backend}' failed: {reason}")]
    DetectorBackend {
        /// Backend identifier.
        backend: String,
        /// Human-readable failure reason.
        reason: String,
    },

    /// A media stream classifier provider name or alias is already registered.
    #[error("duplicate media stream classifier name or alias: {name}")]
    DuplicateClassifierName {
        /// Duplicate provider name or alias.
        name: String,
    },

    /// A media stream classifier provider name or alias is empty.
    #[error("media stream classifier name must not be empty")]
    EmptyClassifierName,

    /// A media stream classifier provider name or alias is malformed.
    #[error("invalid media stream classifier name '{name}': {reason}")]
    InvalidClassifierName {
        /// Invalid provider name.
        name: String,
        /// Human-readable validation failure.
        reason: String,
    },

    /// A media stream classifier provider could not be found.
    #[error("unknown media stream classifier: {name}")]
    UnknownClassifier {
        /// Requested provider name or alias.
        name: String,
    },

    /// A media stream classifier provider exists but is not available in this
    /// environment.
    #[error("media stream classifier '{name}' is unavailable: {reason}")]
    ClassifierUnavailable {
        /// Requested provider name or alias.
        name: String,
        /// Human-readable unavailability reason.
        reason: String,
    },

    /// No configured media stream classifier provider could be created.
    #[error("no available media stream classifier: {reason}")]
    NoAvailableClassifier {
        /// Human-readable failure summary.
        reason: String,
    },

    /// A media stream classifier backend failed with an implementation-specific
    /// error.
    #[error("media stream classifier backend '{backend}' failed: {reason}")]
    ClassifierBackend {
        /// Backend identifier.
        backend: String,
        /// Human-readable failure reason.
        reason: String,
    },

    /// The XML document could not be parsed.
    #[error("failed to parse MIME XML: {0}")]
    Xml(
        /// The XML parser error that prevented the document from loading.
        #[from]
        XmlError,
    ),

    /// Detection from a path or reader failed due to I/O.
    #[error("I/O error while detecting MIME type: {0}")]
    Io(
        /// The underlying I/O error.
        #[from]
        std::io::Error,
    ),

    /// A stream transfer failed and its confirmed progress must be retained.
    #[error("stream transfer error: {0}")]
    Transfer(
        /// Structured transfer failure, including confirmed byte progress.
        #[from]
        TransferError,
    ),

    /// Staging or backend inspection failed and temporary cleanup also failed.
    ///
    /// The primary error retains its original variant and is the source-chain
    /// entry. The independent cleanup error exposes its resource path and
    /// cause.
    #[error("{primary}; temporary-file cleanup failed: {cleanup}")]
    TemporaryCleanup {
        /// Original staging or inspection error.
        #[source]
        primary: Box<MimeError>,
        /// Structured cleanup failure, including the residual resource path.
        cleanup: Box<LocalFileError>,
    },

    /// Detection through a provider-neutral filesystem resource failed.
    #[error("filesystem error while detecting MIME type: {0}")]
    FileSystem(
        /// The underlying filesystem error.
        #[from]
        FsError,
    ),

    /// Detection using an external command failed.
    #[error("command error while detecting MIME type: {0}")]
    Command(
        /// The underlying command error.
        #[from]
        CommandError,
    ),

    /// Loading MIME configuration failed.
    #[error("configuration error while loading MIME settings: {0}")]
    Config(
        /// The underlying configuration error.
        #[from]
        ConfigError,
    ),
}

impl MimeError {
    /// Builds a detector backend error.
    ///
    /// # Parameters
    /// - `backend`: Detector backend identifier.
    /// - `reason`: Why the backend failed.
    ///
    /// # Returns
    /// A [`MimeError::DetectorBackend`](crate::MimeError::DetectorBackend)
    /// value.
    pub fn detector_backend(backend: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::DetectorBackend {
            backend: backend.into(),
            reason: reason.into(),
        }
    }

    /// Builds an invalid XML attribute error.
    ///
    /// # Parameters
    /// - `element`: Element carrying the attribute.
    /// - `attribute`: Attribute name.
    /// - `value`: Attribute value.
    /// - `reason`: Why the value is invalid.
    ///
    /// # Returns
    /// A [`MimeError::InvalidXmlAttribute`](crate::MimeError::InvalidXmlAttribute)
    /// value.
    pub(crate) fn invalid_attr(element: &str, attribute: &str, value: &str, reason: impl Into<String>) -> Self {
        Self::InvalidXmlAttribute {
            element: element.to_owned(),
            attribute: attribute.to_owned(),
            value: value.to_owned(),
            reason: reason.into(),
        }
    }

    /// Builds an invalid XML element error.
    ///
    /// # Parameters
    /// - `element`: Invalid element name.
    /// - `reason`: Why the element is invalid.
    ///
    /// # Returns
    /// A [`MimeError::InvalidXmlElement`](crate::MimeError::InvalidXmlElement)
    /// value.
    pub(crate) fn invalid_element(element: &str, reason: impl Into<String>) -> Self {
        Self::InvalidXmlElement {
            element: element.to_owned(),
            reason: reason.into(),
        }
    }

    /// Builds an invalid magic matcher error.
    ///
    /// # Parameters
    /// - `reason`: Why the matcher is invalid.
    ///
    /// # Returns
    /// A [`MimeError::InvalidMagicMatcher`](crate::MimeError::InvalidMagicMatcher)
    /// value.
    pub(crate) fn invalid_matcher(reason: impl Into<String>) -> Self {
        Self::InvalidMagicMatcher { reason: reason.into() }
    }

    /// Builds an invalid classifier input error.
    ///
    /// # Parameters
    /// - `reason`: Why the input cannot be classified.
    ///
    /// # Returns
    /// A [`MimeError::InvalidClassifierInput`](crate::MimeError::InvalidClassifierInput) value.
    pub(crate) fn invalid_classifier_input(reason: impl Into<String>) -> Self {
        Self::InvalidClassifierInput { reason: reason.into() }
    }
}
