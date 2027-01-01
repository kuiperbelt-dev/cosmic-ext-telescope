//! Interface parts shared by a family of COSMIC apps.
//!
//! [`device_art`] draws printers and scanners. [`dropped`] reads what was dragged in from another program. [`reveal`] shows a file in the file manager, and [`files_menu`] puts an
//! app's entry into its right-click menu.
//! [`motion`] has the small motions.
//!
//! The crate has no text of its own: every word comes from the app. It builds with the app's own libcosmic, which the
//! app names in its `[workspace.dependencies]`.

pub mod device_art;
pub mod drawer;
pub mod dropped;
pub mod empty;
pub mod feedback;
pub mod files_menu;
pub mod list_head;
pub mod menus;
pub mod motion;
pub mod named;
pub mod reveal;
pub mod search;
pub mod sidebar;
pub use cosmic_ext_new_id as new_id;
