//! entity-store: the map of all the user's files.
//! The files are the truth; the index is a throwaway SQLite map rebuilt by rescanning.
pub mod db;
pub mod depth;
pub mod detect;
#[cfg(feature = "fuse")]
pub mod fuse;
pub mod lens;
pub mod query;
pub mod scan;
pub mod watch;

pub use db::Index;
