//! A headless test harness for FerricDOS.
//!
//! This is where guest programs get run for a fixed number of frames or
//! cycles so that the resulting state can be compared against what I expect.
//!
//! It is also a command that runs a DOS program from a directory on this
//! computer and reports what it did; see [`session`].

pub mod guest;
pub mod keys;
pub mod moo;
pub mod screen;
pub mod session;
pub mod single_step;
pub mod suite;
pub mod trace;
pub mod wav;
