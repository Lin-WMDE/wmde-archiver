// SPDX-License-Identifier: GPL-3.0-only

//! The part of libarchive's C interface this program uses, declared by hand.
//!
//! The interface has been stable across the whole 3.x series, and the program needs a few
//! dozen calls; a generated binding would pull clang into every build for the same lines.
//! Types follow `archive.h` on 64-bit Linux: `la_int64_t` is `int64_t`, `la_ssize_t` is
//! `ssize_t`, `__LA_MODE_T` is `mode_t` and `time_t` is 64 bits.

#![allow(non_camel_case_types)]

use libc::{c_char, c_int, c_long, c_uint, c_void, mode_t, size_t, ssize_t, time_t};

/// `struct archive`, opaque.
#[repr(C)]
pub struct archive {
    _private: [u8; 0],
}

/// `struct archive_entry`, opaque.
#[repr(C)]
pub struct archive_entry {
    _private: [u8; 0],
}

pub const ARCHIVE_EOF: c_int = 1;
pub const ARCHIVE_OK: c_int = 0;
pub const ARCHIVE_RETRY: c_int = -10;
pub const ARCHIVE_WARN: c_int = -20;
pub const ARCHIVE_FAILED: c_int = -25;
pub const ARCHIVE_FATAL: c_int = -30;

pub const ARCHIVE_FORMAT_BASE_MASK: c_int = 0x00ff_0000;
pub const ARCHIVE_FORMAT_TAR: c_int = 0x0003_0000;
pub const ARCHIVE_FORMAT_ZIP: c_int = 0x0005_0000;
pub const ARCHIVE_FORMAT_RAW: c_int = 0x0009_0000;

/// `archive_filter_code` values.
pub const ARCHIVE_FILTER_NONE: c_int = 0;
pub const ARCHIVE_FILTER_GZIP: c_int = 1;
pub const ARCHIVE_FILTER_BZIP2: c_int = 2;
pub const ARCHIVE_FILTER_XZ: c_int = 6;
pub const ARCHIVE_FILTER_ZSTD: c_int = 14;

pub const AE_IFMT: mode_t = 0o170_000;
pub const AE_IFREG: mode_t = 0o100_000;
pub const AE_IFLNK: mode_t = 0o120_000;
pub const AE_IFDIR: mode_t = 0o040_000;

#[link(name = "archive")]
unsafe extern "C" {
    pub fn archive_read_new() -> *mut archive;
    pub fn archive_read_free(a: *mut archive) -> c_int;
    pub fn archive_read_support_filter_all(a: *mut archive) -> c_int;
    pub fn archive_read_support_format_all(a: *mut archive) -> c_int;
    pub fn archive_read_support_format_raw(a: *mut archive) -> c_int;
    pub fn archive_read_set_options(a: *mut archive, opts: *const c_char) -> c_int;
    pub fn archive_read_add_passphrase(a: *mut archive, passphrase: *const c_char) -> c_int;
    pub fn archive_read_open_filename(
        a: *mut archive,
        filename: *const c_char,
        block_size: size_t,
    ) -> c_int;
    pub fn archive_read_next_header(a: *mut archive, entry: *mut *mut archive_entry) -> c_int;
    pub fn archive_read_data(a: *mut archive, buff: *mut c_void, size: size_t) -> ssize_t;
    pub fn archive_read_data_block(
        a: *mut archive,
        buff: *mut *const c_void,
        size: *mut size_t,
        offset: *mut i64,
    ) -> c_int;
    pub fn archive_read_data_skip(a: *mut archive) -> c_int;
    pub fn archive_read_has_encrypted_entries(a: *mut archive) -> c_int;

    pub fn archive_write_new() -> *mut archive;
    pub fn archive_write_free(a: *mut archive) -> c_int;
    pub fn archive_write_set_format_zip(a: *mut archive) -> c_int;
    pub fn archive_write_set_format_pax_restricted(a: *mut archive) -> c_int;
    pub fn archive_write_add_filter_none(a: *mut archive) -> c_int;
    pub fn archive_write_add_filter_gzip(a: *mut archive) -> c_int;
    pub fn archive_write_add_filter_bzip2(a: *mut archive) -> c_int;
    pub fn archive_write_add_filter_xz(a: *mut archive) -> c_int;
    pub fn archive_write_add_filter_zstd(a: *mut archive) -> c_int;
    pub fn archive_write_set_options(a: *mut archive, opts: *const c_char) -> c_int;
    pub fn archive_write_set_passphrase(a: *mut archive, passphrase: *const c_char) -> c_int;
    pub fn archive_write_open_filename(a: *mut archive, filename: *const c_char) -> c_int;
    pub fn archive_write_header(a: *mut archive, entry: *mut archive_entry) -> c_int;
    pub fn archive_write_data(a: *mut archive, buff: *const c_void, size: size_t) -> ssize_t;
    pub fn archive_write_finish_entry(a: *mut archive) -> c_int;
    pub fn archive_write_close(a: *mut archive) -> c_int;

    pub fn archive_filter_count(a: *mut archive) -> c_int;
    pub fn archive_filter_code(a: *mut archive, n: c_int) -> c_int;
    pub fn archive_filter_bytes(a: *mut archive, n: c_int) -> i64;
    pub fn archive_errno(a: *mut archive) -> c_int;
    pub fn archive_error_string(a: *mut archive) -> *const c_char;
    pub fn archive_format(a: *mut archive) -> c_int;
    pub fn archive_format_name(a: *mut archive) -> *const c_char;

    pub fn archive_entry_new() -> *mut archive_entry;
    pub fn archive_entry_free(entry: *mut archive_entry);
    pub fn archive_entry_clear(entry: *mut archive_entry) -> *mut archive_entry;
    pub fn archive_entry_pathname(entry: *mut archive_entry) -> *const c_char;
    pub fn archive_entry_filetype(entry: *mut archive_entry) -> mode_t;
    pub fn archive_entry_perm(entry: *mut archive_entry) -> mode_t;
    pub fn archive_entry_size(entry: *mut archive_entry) -> i64;
    pub fn archive_entry_size_is_set(entry: *mut archive_entry) -> c_int;
    pub fn archive_entry_mtime(entry: *mut archive_entry) -> time_t;
    pub fn archive_entry_mtime_nsec(entry: *mut archive_entry) -> c_long;
    pub fn archive_entry_mtime_is_set(entry: *mut archive_entry) -> c_int;
    pub fn archive_entry_symlink(entry: *mut archive_entry) -> *const c_char;
    pub fn archive_entry_hardlink(entry: *mut archive_entry) -> *const c_char;
    pub fn archive_entry_is_encrypted(entry: *mut archive_entry) -> c_int;
    pub fn archive_entry_copy_pathname(entry: *mut archive_entry, name: *const c_char);
    pub fn archive_entry_copy_symlink(entry: *mut archive_entry, target: *const c_char);
    pub fn archive_entry_copy_hardlink(entry: *mut archive_entry, target: *const c_char);
    pub fn archive_entry_set_filetype(entry: *mut archive_entry, kind: c_uint);
    pub fn archive_entry_set_perm(entry: *mut archive_entry, perm: mode_t);
    pub fn archive_entry_set_size(entry: *mut archive_entry, size: i64);
    pub fn archive_entry_set_mtime(entry: *mut archive_entry, sec: time_t, nsec: c_long);
}
