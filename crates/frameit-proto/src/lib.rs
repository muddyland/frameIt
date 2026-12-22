//! The agent <-> server protocol (Contract 1 in dev-projects/frameit#1).
//!
//! One crate shared by both sides so the message and method types can't drift.
//! Empty until #3: it exists now so the workspace, the cross build and the
//! image layout are complete from the first MR.
#![forbid(unsafe_code)]
