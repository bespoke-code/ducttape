//! The name and version of the operating system, for reports of problems.

/// Such as `macOS 26.2 (aarch64)` or `Ubuntu 24.04.3 LTS (x86_64)`.
pub fn system_name() -> String {
    let read = |path| std::fs::read_to_string(path).unwrap_or_default();
    let name = if cfg!(target_os = "macos") {
        macos_name(&read("/System/Library/CoreServices/SystemVersion.plist"))
    } else {
        linux_name(&read("/etc/os-release"))
    };
    let name = name.unwrap_or_else(|| std::env::consts::OS.to_owned());
    format!("{name} ({})", std::env::consts::ARCH)
}

fn macos_name(plist: &str) -> Option<String> {
    let (_, rest) = plist.split_once("<key>ProductVersion</key>")?;
    let (_, rest) = rest.split_once("<string>")?;
    let (version, _) = rest.split_once("</string>")?;
    Some(format!("macOS {version}"))
}

fn linux_name(os_release: &str) -> Option<String> {
    let name = os_release
        .lines()
        .find_map(|line| line.strip_prefix("PRETTY_NAME="))?;
    Some(name.trim_matches(['"', '\'']).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_system_tells_its_name_and_version() {
        let plist = "<dict>\n\t<key>ProductName</key>\n\t<string>macOS</string>\n\
                     \t<key>ProductVersion</key>\n\t<string>26.2</string>\n</dict>";
        assert_eq!(macos_name(plist).as_deref(), Some("macOS 26.2"));
        assert_eq!(macos_name(""), None);
        let release = "NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04.3 LTS\"\nID=ubuntu\n";
        assert_eq!(linux_name(release).as_deref(), Some("Ubuntu 24.04.3 LTS"));
        assert_eq!(
            linux_name("PRETTY_NAME=Omarchy").as_deref(),
            Some("Omarchy")
        );
        assert_eq!(linux_name("NAME=x"), None);
    }

    #[test]
    fn this_system_has_a_version() {
        let name = system_name();
        assert!(
            name.contains(|letter: char| letter.is_ascii_digit()),
            "{name}"
        );
    }
}
