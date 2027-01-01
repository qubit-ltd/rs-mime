// =============================================================================
//    Copyright (c) 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Shared media stream classifier helpers.

use std::fs;
use std::io::ErrorKind;
use std::io::Read;
use std::path::Path;

use qubit_io::Output;

use crate::MimeError;
use crate::MimeResult;

/// Validates that a path is a readable local file.
///
/// # Parameters
/// - `path`: Path to validate.
///
/// # Errors
/// Returns [`MimeError::Io`](crate::MimeError::Io) when metadata cannot be read
/// or the file cannot be opened, and
/// [`MimeError::InvalidClassifierInput`](crate::MimeError::InvalidClassifierInput)
/// when the path is not a regular file.
pub(crate) fn validate_readable_file(path: &Path) -> MimeResult<()> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(MimeError::invalid_classifier_input(format!(
            "path is not a regular file: {}",
            path.display()
        )));
    }
    let reader = fs::File::open(path)?;
    drop(reader);
    Ok(())
}

/// Stages a reader into a temporary file and calls `classify`.
///
/// # Type Parameters
/// - `T`: Result type returned by the classifier callback.
///
/// # Parameters
/// - `reader`: Stream whose content should be staged.
/// - `max_staging_size`: Maximum accepted stream size in bytes.
/// - `classify`: Callback receiving the temporary local file path. The path is
///   valid only while the callback runs; the temporary file is cleaned up
///   afterward.
///
/// # Returns
/// The callback result.
///
/// # Errors
/// Returns [`MimeError::Io`](crate::MimeError::Io) when the stream cannot be
/// read or the temporary file cannot be written. Returns
/// [`MimeError::InvalidClassifierInput`](crate::MimeError::InvalidClassifierInput) when the
/// stream exceeds `max_staging_size`, or returns the callback error when
/// classification fails.
pub(crate) fn with_temp_reader<T>(
    reader: &mut dyn Read,
    max_staging_size: u64,
    classify: impl FnOnce(&Path) -> MimeResult<T>,
) -> MimeResult<T> {
    crate::temp_staging::with_temp_file(
        "FileBasedMediaStreamClassifier-",
        |file| copy_to_temp_file(reader, file, max_staging_size),
        classify,
    )
}

/// Copies a reader into a temporary file while enforcing a byte limit.
///
/// # Parameters
/// - `reader`: Source stream.
/// - `writer`: Temporary file writer.
/// - `max_staging_size`: Maximum accepted stream size in bytes.
///
/// # Errors
/// Returns [`MimeError::InvalidClassifierInput`](crate::MimeError::InvalidClassifierInput) when
/// the stream exceeds `max_staging_size`, or
/// [`MimeError::Io`](crate::MimeError::Io) for I/O failures.
fn copy_to_temp_file(
    reader: &mut dyn Read,
    writer: &mut dyn Output<Item = u8>,
    max_staging_size: u64,
) -> MimeResult<()> {
    let mut buffer = [0_u8; 8 * 1024];
    let mut copied = 0_u64;
    loop {
        let remaining = max_staging_size - copied;
        let read_limit = usize::try_from(remaining).unwrap_or(usize::MAX).min(buffer.len());
        if read_limit == 0 {
            let mut probe = [0_u8; 1];
            match reader.read(&mut probe) {
                Ok(0) => return Ok(()),
                Ok(_) => {
                    return Err(MimeError::invalid_classifier_input(format!(
                        "media stream input exceeds staging limit of {max_staging_size} bytes"
                    )));
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            }
        }
        let count = match reader.read(&mut buffer[..read_limit]) {
            Ok(count) => count,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        };
        if count == 0 {
            return Ok(());
        }
        Output::write_fully(writer, &buffer[..count]).map_err(MimeError::Transfer)?;
        copied += count as u64;
    }
}
