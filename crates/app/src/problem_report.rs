//! The address of the form for reports of problems.

const FORM: &str = "https://github.com/bespoke-code/ducttape/issues/new?template=problem.yml";

/// The form with the version of the app and the system filled in. It has
/// nothing about the photos, and the user sends it.
pub(crate) fn address(system: &str) -> String {
    let version = encoded(env!("CARGO_PKG_VERSION"));
    format!("{FORM}&version={version}&system={}", encoded(system))
}

/// Percent-encodes everything that can mean something in an address.
fn encoded(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_cannot_change_the_address() {
        assert_eq!(encoded("macOS 26.2 (arm)"), "macOS%2026.2%20%28arm%29");
        assert_eq!(encoded("a&b=c#d é"), "a%26b%3Dc%23d%20%C3%A9");
        assert!(address("x&y").ends_with("&system=x%26y"));
    }
}
