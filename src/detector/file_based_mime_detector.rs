// =============================================================================
//    Copyright (c) 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! File-backed MIME detector helpers.

use std::fmt::Debug;
use std::path::Path;

use qubit_io::Output;

use crate::MimeDetectorCore;
use crate::MimeError;
use crate::MimeResult;
use crate::StreamBasedMimeDetector;

/// Core implementation contract for detectors that only inspect local files.
///
/// # Examples
///
/// ```
/// use qubit_mime::FileBasedMimeDetector;
/// use qubit_mime::FileCommandMimeDetector;
///
/// let detector = FileCommandMimeDetector::new();
/// let candidates = detector.guess_from_filename("document.pdf");
/// assert!(!candidates.is_empty());
/// ```
pub trait FileBasedMimeDetector: Debug + Send + Sync {
    /// Returns the shared core for common detector configuration and
    /// candidate merge/refinement behavior.
    ///
    /// # Returns
    /// Shared detector configuration and merge/refinement behavior.
    #[must_use]
    fn core(&self) -> &MimeDetectorCore;

    /// Gets the maximum number of bytes needed for content inspection.
    ///
    /// # Returns
    /// Content prefix length to stage for byte and reader inputs.
    #[must_use]
    fn max_test_bytes(&self) -> usize;

    /// Guesses MIME type names from a filename.
    ///
    /// # Parameters
    /// - `filename`: File path or basename.
    ///
    /// # Returns
    /// Candidate MIME type names ordered by backend confidence.
    #[must_use]
    fn guess_from_filename(&self, filename: &str) -> Vec<String>;

    /// Guesses MIME type names from an already extracted native basename.
    ///
    /// The default keeps existing implementations compatible by forwarding
    /// to the filename hook. Implementations backed by path-aware filename
    /// rules can override this method to preserve separator characters that
    /// are part of a native basename.
    ///
    /// # Parameters
    /// - `basename`: Native basename with path separators already removed.
    ///
    /// # Returns
    /// Candidate MIME type names ordered by backend confidence.
    #[must_use]
    fn guess_from_filename_basename(&self, basename: &str) -> Vec<String> {
        self.guess_from_filename(basename)
    }

    /// Guesses MIME type names from one local file.
    ///
    /// # Parameters
    /// - `file`: Local file path readable by the backend.
    ///
    /// # Returns
    /// Candidate MIME type names ordered by backend confidence.
    ///
    /// # Errors
    /// Returns an error when local-file inspection fails.
    fn guess_from_local_file(&self, file: &Path) -> MimeResult<Vec<String>>;
}

impl<T> StreamBasedMimeDetector for T
where
    T: FileBasedMimeDetector,
{
    /// File-backed detectors expose synchronous local-file hooks only.
    ///
    /// # Returns
    /// `false`, because this blanket implementation has no async content hook.
    #[inline]
    fn supports_async_content_detection(&self) -> bool {
        false
    }

    /// Gets the shared detector core.
    #[inline]
    fn core(&self) -> &MimeDetectorCore {
        FileBasedMimeDetector::core(self)
    }

    /// Gets the maximum content prefix length needed by this detector.
    #[inline]
    fn max_test_bytes(&self) -> usize {
        FileBasedMimeDetector::max_test_bytes(self)
    }

    /// Guesses MIME type names from filename rules.
    ///
    /// # Parameters
    /// - `filename`: File path or basename to match.
    #[inline]
    fn guess_from_filename(&self, filename: &str) -> Vec<String> {
        FileBasedMimeDetector::guess_from_filename(self, filename)
    }

    /// Forwards native basename matching to the file-based detector.
    ///
    /// # Parameters
    /// - `basename`: Native basename with path separators already removed.
    #[inline]
    fn guess_from_filename_basename(&self, basename: &str) -> Vec<String> {
        FileBasedMimeDetector::guess_from_filename_basename(self, basename)
    }

    /// Stages content to a temporary local file before inspection.
    ///
    /// # Parameters
    /// - `content`: Content bytes staged for file-based inspection.
    ///
    /// # Returns
    /// MIME candidates produced by inspecting the staged content.
    ///
    /// # Errors
    /// Returns an error if staging fails or local-file inspection fails.
    fn guess_from_content_bytes(&self, content: &[u8]) -> MimeResult<Vec<String>> {
        with_temp_file(content, |path| FileBasedMimeDetector::guess_from_local_file(self, path))
    }

    /// Delegates local-file inspection to the file-based hook.
    ///
    /// # Parameters
    /// - `file`: Local file path passed to the file-based detector.
    ///
    /// # Returns
    /// Candidates returned by the file-based detector and an empty byte buffer,
    /// since this implementation has no additional source bytes to provide.
    ///
    /// # Errors
    /// Propagates errors returned by the file-based detector.
    fn guess_from_file_stream(&self, file: &Path) -> MimeResult<(Vec<String>, Vec<u8>)> {
        Ok((FileBasedMimeDetector::guess_from_local_file(self, file)?, Vec::new()))
    }
}

/// Stages content into a temporary file for file-based detectors.
///
/// # Type Parameters
/// - `T`: Value returned by the detector callback.
///
/// # Parameters
/// - `content`: Content bytes to stage.
/// - `detect`: Callback receiving the temporary path.
///
/// # Returns
/// The callback result.
///
/// # Errors
/// Returns [`MimeError::Io`](crate::MimeError::Io) when the temporary file
/// cannot be written, or propagates the MIME error returned by `detect`.
pub(crate) fn with_temp_file<T>(content: &[u8], detect: impl FnOnce(&Path) -> MimeResult<T>) -> MimeResult<T> {
    crate::temp_staging::with_temp_file(
        "MimeDetectorTemp-",
        |file| Output::write_fully(file, content).map_err(MimeError::Transfer),
        detect,
    )
}
