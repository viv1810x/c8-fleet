// Fleet Agent without a console window (Windows): the copy that runs in the background after sign-in.
// It is the same program as fleet-agent; only the way Windows starts it differs.
#![cfg_attr(windows, windows_subsystem = "windows")]
include!("main.rs");
