//! The pinned module is compiled from shell/src/embedded.rs by
//! shell/embedded/Cargo.toml. See shell/README.md for both build paths.
//! NSH f850a2cf uses Registry::ui_set and set_ui_sets before run_app.
//! The registration source is shared to keep this reference in sync.

#[path = "shell/src/embedded.rs"]
mod embedded;
