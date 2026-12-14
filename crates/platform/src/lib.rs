//! Windows and Linux specifics behind one interface.
//!
//! This is the only crate that may contain `unsafe` (OS calls such as MMCSS);
//! each use must stay small and carry a `SAFETY` comment.
#![allow(unsafe_code)]
