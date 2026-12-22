//! The interface fonts installed on this computer.

use std::path::PathBuf;

/// San Francisco on macOS. Linux uses a desktop font with similar metrics
/// instead of egui's thin Ubuntu Light, and a fallback font for the arrows
/// and key symbols.
#[derive(Default)]
pub struct SystemFonts {
    pub interface: Option<Vec<u8>>,
    pub symbols: Option<Vec<u8>>,
}

impl SystemFonts {
    pub fn load() -> Self {
        let (interface, symbols) = if cfg!(target_os = "macos") {
            (Some(PathBuf::from("/System/Library/Fonts/SFNS.ttf")), None)
        } else {
            linux_fonts()
        };
        let read = |path: Option<PathBuf>| path.and_then(|path| std::fs::read(path).ok());
        Self {
            interface: read(interface),
            symbols: read(symbols),
        }
    }
}

/// Desktop fonts close to San Francisco, best match first.
const LINUX_UI_FONTS: [&str; 6] = [
    "Inter",
    "Adwaita Sans",
    "Cantarell",
    "Ubuntu",
    "Noto Sans",
    "Liberation Sans",
];

/// Glyphs the interface draws as text: ▸, ⌃, ⌄, ⌘, ⇧ and ⌥.
const SYMBOL_CHARSET: &str = "25b8 2303 2304 2318 21e7 2325";

/// Asks fontconfig for the interface font and the symbol fallback.
fn linux_fonts() -> (Option<PathBuf>, Option<PathBuf>) {
    let fontconfig = |program: &str, args: &[&str]| {
        std::process::Command::new(program)
            .args(args)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let ui_font = fontconfig("fc-list", &["-f", "%{family[0]}\t%{style[0]}\t%{file}\n"])
        .and_then(|listing| pick_ui_font(&listing));
    let symbol_font = fontconfig(
        "fc-match",
        &[
            "-f",
            "%{file}",
            &format!("sans-serif:charset={SYMBOL_CHARSET}"),
        ],
    )
    .map(|file| PathBuf::from(file.trim()))
    .filter(|path| path.is_file());
    log::debug!("interface font: {ui_font:?}, symbol font: {symbol_font:?}");
    (ui_font, symbol_font)
}

/// Picks the regular face of the first installed font of [`LINUX_UI_FONTS`]
/// from `fc-list` lines of family, style and file, separated by tabs.
fn pick_ui_font(listing: &str) -> Option<PathBuf> {
    let faces: Vec<[&str; 3]> = listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            Some([fields.next()?, fields.next()?, fields.next()?])
        })
        .collect();
    LINUX_UI_FONTS.iter().find_map(|wanted| {
        faces
            .iter()
            .find(|[family, style, _]| family == wanted && matches!(*style, "Regular" | "Book"))
            .map(|[_, _, file]| PathBuf::from(file))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_regular_face_of_the_preferred_font() {
        let listing = "DejaVu Sans\tBook\t/fonts/DejaVuSans.ttf\n\
                       Cantarell\tBold\t/fonts/Cantarell-VF.otf\n\
                       Ubuntu\tLight\t/fonts/Ubuntu-L.ttf\n\
                       Ubuntu\tRegular\t/fonts/Ubuntu-R.ttf\n\
                       Cantarell\tRegular\t/fonts/Cantarell-VF.otf\n";
        assert_eq!(
            pick_ui_font(listing),
            Some(PathBuf::from("/fonts/Cantarell-VF.otf"))
        );
    }

    #[test]
    fn keeps_the_bundled_font_without_a_known_desktop_font() {
        assert_eq!(
            pick_ui_font("DejaVu Sans\tBook\t/fonts/DejaVuSans.ttf\n"),
            None
        );
        assert_eq!(pick_ui_font(""), None);
    }
}
