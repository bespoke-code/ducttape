//! Appearance modelled on macOS: 13 pt system text, 22 pt controls, rounded
//! corners, the system accent blue, and light and dark palettes that follow
//! the system setting.

use std::path::PathBuf;

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Theme};

pub(crate) fn apply(ctx: &egui::Context) {
    install_system_font(ctx);
    // Command-plus and Command-minus zoom the photo, not the whole interface.
    ctx.options_mut(|options| options.zoom_with_keyboard = false);
    ctx.set_theme(egui::ThemePreference::System);
    ctx.style_mut_of(Theme::Light, |style| configure(style, &Palette::LIGHT));
    ctx.style_mut_of(Theme::Dark, |style| configure(style, &Palette::DARK));
}

/// Colors of the mockup, per appearance.
pub(crate) struct Palette {
    dark: bool,
    pub(crate) window: Color32,
    pub(crate) toolbar: Color32,
    pub(crate) sidebar: Color32,
    pub(crate) inspector: Color32,
    pub(crate) canvas: Color32,
    pub(crate) hud: Color32,
    pub(crate) group: Color32,
    pub(crate) field: Color32,
    pub(crate) control: Color32,
    pub(crate) control_hover: Color32,
    pub(crate) control_active: Color32,
    pub(crate) segment: Color32,
    pub(crate) separator: Color32,
    pub(crate) text: Color32,
    pub(crate) secondary: Color32,
    pub(crate) tertiary: Color32,
    pub(crate) selection: Color32,
}

/// The system accent color, for prominent buttons and selected glyphs.
pub(crate) const ACCENT: Color32 = Color32::from_rgb(10, 132, 255);

const fn white(alpha: u8) -> Color32 {
    Color32::from_rgba_premultiplied(alpha, alpha, alpha, alpha)
}

const fn black(alpha: u8) -> Color32 {
    Color32::from_rgba_premultiplied(0, 0, 0, alpha)
}

/// The accent color with `alpha`, premultiplied.
const fn accent(alpha: u16) -> Color32 {
    Color32::from_rgba_premultiplied(
        (10 * alpha / 255) as u8,
        (132 * alpha / 255) as u8,
        (255 * alpha / 255) as u8,
        alpha as u8,
    )
}

impl Palette {
    const LIGHT: Self = Self {
        dark: false,
        window: Color32::from_rgb(236, 236, 236),
        toolbar: Color32::from_rgb(244, 244, 245),
        sidebar: Color32::from_rgb(232, 232, 234),
        inspector: Color32::from_rgb(246, 246, 246),
        canvas: Color32::from_rgb(217, 217, 219),
        hud: Color32::from_rgba_premultiplied(195, 195, 197, 199),
        group: black(13),
        field: Color32::WHITE,
        control: black(15),
        control_hover: black(26),
        control_active: black(38),
        segment: Color32::WHITE,
        separator: black(26),
        text: Color32::from_rgb(29, 29, 31),
        secondary: Color32::from_rgb(110, 110, 115),
        tertiary: Color32::from_rgb(174, 174, 178),
        selection: accent(46),
    };

    const DARK: Self = Self {
        dark: true,
        window: Color32::from_rgb(30, 30, 30),
        toolbar: Color32::from_rgb(42, 42, 44),
        sidebar: Color32::from_rgb(44, 44, 46),
        inspector: Color32::from_rgb(38, 38, 40),
        canvas: Color32::from_rgb(20, 20, 20),
        hud: Color32::from_rgba_premultiplied(22, 22, 23, 184),
        group: white(18),
        field: white(15),
        control: white(26),
        control_hover: white(41),
        control_active: white(56),
        segment: Color32::from_rgb(99, 99, 102),
        separator: white(23),
        text: Color32::from_rgb(242, 242, 247),
        secondary: Color32::from_rgb(152, 152, 157),
        tertiary: Color32::from_rgb(99, 99, 102),
        selection: accent(82),
    };
}

pub(crate) fn palette(visuals: &egui::Visuals) -> &'static Palette {
    if visuals.dark_mode {
        &Palette::DARK
    } else {
        &Palette::LIGHT
    }
}

fn configure(style: &mut egui::Style, palette: &Palette) {
    style.text_styles = [
        (
            TextStyle::Small,
            FontId::new(11.0, FontFamily::Proportional),
        ),
        (TextStyle::Body, FontId::new(13.0, FontFamily::Proportional)),
        (
            TextStyle::Button,
            FontId::new(13.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Heading,
            FontId::new(15.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Monospace,
            FontId::new(12.0, FontFamily::Monospace),
        ),
    ]
    .into();

    let spacing = &mut style.spacing;
    spacing.item_spacing = egui::vec2(8.0, 6.0);
    spacing.button_padding = egui::vec2(10.0, 4.0);
    spacing.interact_size = egui::vec2(24.0, 24.0);
    spacing.window_margin = egui::Margin::same(14);
    spacing.menu_margin = egui::Margin::same(5);
    spacing.slider_width = 150.0;
    spacing.slider_rail_height = 4.0;
    spacing.combo_width = 140.0;
    spacing.icon_width = 14.0;
    spacing.icon_width_inner = 8.0;

    let visuals = &mut style.visuals;
    *visuals = if palette.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.window_fill = palette.inspector;
    visuals.panel_fill = palette.window;
    visuals.extreme_bg_color = palette.field;
    visuals.text_edit_bg_color = Some(palette.field);
    visuals.faint_bg_color = palette.group;
    visuals.code_bg_color = palette.field;
    visuals.override_text_color = None;
    visuals.hyperlink_color = ACCENT;
    visuals.selection.bg_fill = palette.selection;
    visuals.selection.stroke = Stroke::new(1.0, palette.text);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.window_stroke = Stroke::new(1.0, palette.separator);
    visuals.window_shadow = egui::Shadow {
        offset: [0, 20],
        blur: 60,
        spread: 0,
        color: Color32::from_black_alpha(if palette.dark { 140 } else { 46 }),
    };
    visuals.popup_shadow = egui::Shadow {
        offset: [0, 6],
        blur: 20,
        spread: 0,
        color: Color32::from_black_alpha(64),
    };
    visuals.slider_trailing_fill = true;
    visuals.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.5 };
    visuals.striped = false;
    visuals.indent_has_left_vline = false;
    visuals.collapsing_header_frame = false;

    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_fill = palette.window;
    widgets.noninteractive.weak_bg_fill = palette.window;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette.separator);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, palette.text);
    widgets.noninteractive.corner_radius = CornerRadius::same(6);
    for (state, fill) in [
        (&mut widgets.inactive, palette.control),
        (&mut widgets.hovered, palette.control_hover),
        (&mut widgets.active, palette.control_active),
        (&mut widgets.open, palette.control_active),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::NONE;
        state.fg_stroke = Stroke::new(1.0, palette.text);
        state.corner_radius = CornerRadius::same(6);
        state.expansion = 0.0;
    }
    // The slider rail uses the inactive fill; the thumb is white as on macOS.
    widgets.inactive.bg_fill = palette.control;
    visuals.weak_text_color = Some(palette.secondary);
}

/// Uses San Francisco, the macOS system font, when it is installed. Linux
/// uses a desktop font with similar metrics instead of egui's thin Ubuntu
/// Light, and a fallback font for the arrows and key symbols.
fn install_system_font(ctx: &egui::Context) {
    let (ui_font, symbol_font) = if cfg!(target_os = "macos") {
        (Some(PathBuf::from("/System/Library/Fonts/SFNS.ttf")), None)
    } else {
        linux_fonts()
    };
    let mut fonts = egui::FontDefinitions::default();
    let mut changed = false;
    if let Some(bytes) = ui_font.and_then(|path| std::fs::read(path).ok()) {
        fonts.font_data.insert(
            "system".to_owned(),
            egui::FontData::from_owned(bytes).into(),
        );
        if let Some(family) = fonts.families.get_mut(&FontFamily::Proportional) {
            family.insert(0, "system".to_owned());
        }
        changed = true;
    }
    if let Some(bytes) = symbol_font.and_then(|path| std::fs::read(path).ok()) {
        fonts.font_data.insert(
            "symbols".to_owned(),
            egui::FontData::from_owned(bytes).into(),
        );
        for family in fonts.families.values_mut() {
            family.push("symbols".to_owned());
        }
        changed = true;
    }
    if changed {
        ctx.set_fonts(fonts);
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
