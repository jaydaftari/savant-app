//! Savant's core: the drive on disk, the folder tree AI apps see, who may see what, how data gets
//! in, and the shell-style tools (`ls`, `find`, `cat`, `grep`, `stat`) that read it.
//!
//! The drive is a plain folder (by default `~/Savant`). Its top-level folders are *vaults*
//! (Personal to start with, plus any you add, like Work or Startup); inside each, data is filed
//! as `<service>/<account>/…`. Savant's own bookkeeping lives in a hidden `.savant` folder that no
//! tool ever exposes.

pub mod access;
pub mod activity;
pub mod albums;
pub mod chats;
pub mod config;
pub mod connectors;
pub mod drive;
pub mod error;
pub mod extract;
pub mod faces;
pub mod features;
pub mod format;
pub mod frontmatter;
pub mod ingest;
pub mod links;
pub mod live;
pub mod location;
pub mod manage;
pub mod modes;
mod naming;
pub mod notes;
pub mod pairing;
pub mod persona;
pub mod photo_info;
pub mod photos;
pub mod recall;
pub mod removed;
pub mod search;
pub mod standins;
pub mod state;
pub mod tally;
pub mod tools;
pub mod vpath;
pub mod whole_mac;

pub use access::Access;
pub use config::{
    AiProvider, AiSettings, ClientDef, Config, Connection, CustomModel, GoogleApp, Link, LinkKind, SpotifyApp,
    TelegramApp, VaultDef, WebSettings,
};
pub use drive::Drive;
pub use error::{Error, Result};
pub use vpath::VPath;
