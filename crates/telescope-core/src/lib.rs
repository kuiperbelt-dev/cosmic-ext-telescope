//! The list of computers, finding them, what they offer, passwords and trusted certificates.
//!
//! No window, no words for the person: results are enums that the app puts into words. Calls block, so
//! the app makes them off its interface thread.

pub mod address;
pub mod computers;
pub mod nearby;
pub mod pictures;
pub mod probe;
pub mod secrets;
pub mod store;
pub mod wake;

pub use address::{Address, AddressError, Protocol};
pub use computers::{Computer, Computers, Id, Kind, Settings, Trust, Way};
pub use store::Store;
