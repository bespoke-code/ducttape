//! Appearance modelled on macOS: 13 pt system text, 22 pt controls, rounded
//! corners, the system accent blue, and light and dark palettes that follow
//! the system setting.

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Theme};

pub(crate) fn apply(ctx: &egui::Context, fonts: Fonts) {
    install_fonts(ctx, fonts);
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
    visuals.menu_corner_radius = CornerRadius::same(10);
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

/// Menu items with room around their text in the highlight.
pub(crate) fn menu(style: &mut egui::Style) {
    egui::containers::menu::menu_style(style);
    style.spacing.button_padding = egui::vec2(8.0, 2.0);
}

/// Font files that replace the bundled ones.
#[derive(Default)]
pub struct Fonts {
    /// The font of the interface.
    pub interface: Option<Vec<u8>>,
    /// Its bold face, if that is a separate file.
    pub bold: Option<Vec<u8>>,
    /// A fallback for the arrows and key symbols.
    pub symbols: Option<Vec<u8>>,
}

/// The font family of bold text. `RichText::strong` changes only the color.
pub(crate) fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

fn install_fonts(ctx: &egui::Context, files: Fonts) {
    let mut fonts = egui::FontDefinitions::default();
    let mut bold_chain = fonts.families[&FontFamily::Proportional].clone();
    if let Some(bytes) = files.interface {
        let regular = egui::FontData::from_owned(bytes);
        // Without a bold file, the interface font is variable.
        let mut bold = files
            .bold
            .map_or_else(|| regular.clone(), egui::FontData::from_owned);
        bold.tweak.coords.push(b"wght", 700.0);
        fonts.font_data.insert("system".to_owned(), regular.into());
        fonts
            .font_data
            .insert("system-bold".to_owned(), bold.into());
        if let Some(family) = fonts.families.get_mut(&FontFamily::Proportional) {
            family.insert(0, "system".to_owned());
        }
        bold_chain.insert(0, "system-bold".to_owned());
    }
    fonts.families.insert(bold(), bold_chain);
    if let Some(bytes) = files.symbols {
        fonts.font_data.insert(
            "symbols".to_owned(),
            egui::FontData::from_owned(bytes).into(),
        );
        for family in fonts.families.values_mut() {
            family.push("symbols".to_owned());
        }
    }
    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bold_text_uses_the_bold_weight_of_a_variable_interface_font() {
        let bundled = egui::FontDefinitions::default();
        let name = &bundled.families[&FontFamily::Proportional][0];
        let fonts = Fonts {
            interface: Some(bundled.font_data[name].bytes().to_vec()),
            ..Fonts::default()
        };
        let ctx = egui::Context::default();
        apply(&ctx, fonts);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();

        let installed = ctx.fonts(|fonts| fonts.definitions().clone());
        let face = |family: &FontFamily| &installed.font_data[&installed.families[family][0]];
        let weight = egui::epaint::text::VariationCoords::new([(b"wght", 700.0)]);
        assert_eq!(face(&bold()).tweak.coords, weight);
        assert_ne!(face(&FontFamily::Proportional).tweak.coords, weight);
    }
}
