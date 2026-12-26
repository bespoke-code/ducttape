//! Opens a page in the browser of the user.

use std::process::Command;

pub fn open_page(address: &str) {
    let opener = if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else {
        "xdg-open"
    };
    match Command::new(opener).arg(address).spawn() {
        // On Linux it can run as long as the browser does.
        Ok(mut opener) => {
            std::thread::spawn(move || match opener.wait() {
                Ok(status) if status.success() => {}
                result => log::warn!("the browser did not open: {result:?}"),
            });
        }
        Err(error) => log::warn!("cannot open {address}: {error}"),
    }
}
