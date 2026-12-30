//! A headless test harness for FerricDOS.
//!
//! This is where guest programs get run for a fixed number of frames or
//! cycles so that the resulting state can be compared against what I expect.

pub mod guest;
pub mod keys;
pub mod moo;
pub mod screen;
pub mod single_step;
pub mod trace;
