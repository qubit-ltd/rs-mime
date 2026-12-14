// =============================================================================
//    Copyright (c) 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
/// A ranked MIME candidate.
///
/// Candidates are consumed in the order of their containing vector. Runtime
/// selection does not sort candidates by this rank; backends must order them
/// by rank and choose their own order for ties. The first candidate wins.
///
/// # Examples
///
/// ```
/// use qubit_mime::MimeCandidate;
///
/// let candidate = MimeCandidate {
///     mime_type: "text/plain".to_owned(),
///     rank: 10,
/// };
/// assert_eq!(candidate.mime_type, "text/plain");
/// assert_eq!(candidate.rank, 10);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MimeCandidate {
    /// Canonical MIME type represented by this candidate.
    pub mime_type: String,
    /// Backend-defined rank, conventionally with lower values having higher
    /// priority. Runtime selection does not compare ranks.
    pub rank: u32,
}
