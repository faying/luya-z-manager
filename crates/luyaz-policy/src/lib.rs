//! U60 Pro (MU5250) policies.
//!
//! Each policy is a pure function from typed input to typed output, plus the host-side state it
//! needs between calls. The pure part is what a wasm component exports (`wit/<policy>.wit` has the
//! same types); u60d calls the component when one is installed and these functions otherwise, so
//! both builds come from this one crate and are tested against the same cases.
//!
//! The core is the single executor.

pub mod action;
pub mod apn_pick;
pub mod battery_eta;
pub mod charge_hold;
pub mod charge_policy;
pub mod home_exit;
pub mod manual_first;
pub mod reg_recovery;
pub mod roam_guard;
pub mod scenario;
pub mod scheduler;
pub mod sms_forward;
pub mod stall;
pub mod thermal;
