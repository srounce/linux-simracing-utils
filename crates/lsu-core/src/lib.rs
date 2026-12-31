//! Core of linux-simracing-utils. Frontends drive it through [`install::run`]
//! and receive every message and question through [`frontend::Frontend`],
//! which also hands the core the [`stop::Stop`] that ends a run.

pub mod action;
pub mod apps;
pub mod bundled;
pub mod cabextract;
pub mod context;
pub mod frontend;
pub mod help;
pub mod hidraw;
pub mod i18n;
pub mod install;
pub mod launchers;
pub mod layout;
pub mod migrate;
pub mod net;
pub mod nix;
pub mod plugins;
pub mod prefix;
pub mod proc;
pub mod run;
pub mod scripts;
pub mod self_update;
pub mod session;
pub mod settings;
pub mod shortcut;
pub mod stop;
pub mod text;
pub mod tools;
pub mod version;
pub mod wine;
pub mod winecarte;
pub mod winetricks;
