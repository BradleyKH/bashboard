//! sysinfo's constructors return a `Result` whose only failure is `Unsupported`, on platforms
//! Bashboard does not build for; on Windows, macOS, and Linux they always succeed. Unwrapping
//! them here keeps that reasoning in one place.

use sysinfo::{Disks, Networks, System};

const SUPPORTED: &str = "sysinfo supports every platform Bashboard builds for";

pub fn system() -> System {
    System::new().expect(SUPPORTED)
}

pub fn networks() -> Networks {
    Networks::new().expect(SUPPORTED)
}

pub fn disks() -> Disks {
    Disks::new_with_refreshed_list().expect(SUPPORTED)
}
