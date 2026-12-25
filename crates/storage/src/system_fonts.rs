//! The interface fonts installed on this computer.

use std::path::PathBuf;

/// San Francisco on macOS. Linux uses a desktop font with similar metrics
/// instead of egui's thin Ubuntu Light, and a fallback font for the arrows
/// and key symbols.
#[derive(Default)]
pub struct SystemFonts {
    pub interface: Option<Vec<u8>>,
    /// The bold face, when it is not a weight of the variable interface font.
    pub bold: Option<Vec<u8>>,
    pub symbols: Option<Vec<u8>>,
}

impl SystemFonts {
    pub fn load() -> Self {
        let (UiFont { regular, bold }, symbols) = if cfg!(target_os = "macos") {
            let regular = Some(PathBuf::from("/System/Library/Fonts/SFNS.ttf"));
            let bold = None;
            (UiFont { regular, bold }, None)
        } else {
            linux_fonts()
        };
        let read = |path: Option<PathBuf>| path.and_then(|path| std::fs::read(path).ok());
        Self {
            interface: read(regular),
            bold: read(bold),
            symbols: read(symbols),
        }
    }
}

/// The files of the interface font.
#[derive(Debug, Default, PartialEq)]
struct UiFont {
    regular: Option<PathBuf>,
    bold: Option<PathBuf>,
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
fn linux_fonts() -> (UiFont, Option<PathBuf>) {
    let fontconfig = |program: &str, args: &[&str]| {
        std::process::Command::new(program)
            .args(args)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let ui_font = fontconfig("fc-list", &["-f", "%{family[0]}\t%{style[0]}\t%{file}\n"])
        .map(|listing| pick_ui_font(&listing))
        .unwrap_or_default();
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

/// Picks the faces of the first installed font of [`LINUX_UI_FONTS`] from
/// `fc-list` lines of family, style and file, separated by tabs. A variable
/// font lists all its weights with one file and gets no separate bold face.
fn pick_ui_font(listing: &str) -> UiFont {
    let faces: Vec<[&str; 3]> = listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            Some([fields.next()?, fields.next()?, fields.next()?])
        })
        .collect();
    let face = |wanted: &str, styles: &[&str]| {
        faces
            .iter()
            .find(|[family, style, _]| *family == wanted && styles.contains(style))
            .map(|[_, _, file]| PathBuf::from(file))
    };
    LINUX_UI_FONTS
        .iter()
        .find_map(|wanted| {
            let regular = face(wanted, &["Regular", "Book"])?;
            let bold = face(wanted, &["Bold"]).filter(|file| *file != regular);
            Some(UiFont {
                regular: Some(regular),
                bold,
            })
        })
        .unwrap_or_default()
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
            UiFont {
                regular: Some(PathBuf::from("/fonts/Cantarell-VF.otf")),
                bold: None,
            }
        );
    }

    #[test]
    fn picks_the_bold_file_of_a_font_with_one_file_per_weight() {
        let listing = "Ubuntu\tBold\t/fonts/Ubuntu-B.ttf\n\
                       Ubuntu\tRegular\t/fonts/Ubuntu-R.ttf\n";
        assert_eq!(
            pick_ui_font(listing),
            UiFont {
                regular: Some(PathBuf::from("/fonts/Ubuntu-R.ttf")),
                bold: Some(PathBuf::from("/fonts/Ubuntu-B.ttf")),
            }
        );
    }

    #[test]
    fn keeps_the_bundled_font_without_a_known_desktop_font() {
        assert_eq!(
            pick_ui_font("DejaVu Sans\tBook\t/fonts/DejaVuSans.ttf\n"),
            UiFont::default()
        );
        assert_eq!(pick_ui_font(""), UiFont::default());
    }
}
