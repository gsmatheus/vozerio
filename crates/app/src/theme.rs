//! Cores, letras e ícones do sistema visual (Figma, "Sistema").

use eframe::egui::{
    self, Align, Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Galley, Image, Pos2, Rect,
    Stroke, TextFormat, Ui,
    epaint::text::{LayoutJob, TextWrapping, VariationCoords},
    pos2, vec2,
};
use std::sync::Arc;
use vozerio_protocol::ServerColor;

/// Tamanho em que as telas foram desenhadas. A janela inteira escala a partir dele.
pub const DESIGN: egui::Vec2 = vec2(1280.0, 800.0);
pub const TOP_BAR: f32 = 52.0;

pub const INK: Color32 = Color32::from_rgb(0x25, 0x14, 0x2E);
pub const INK_SOFT: Color32 = Color32::from_rgb(0x65, 0x56, 0x6D);
pub const PAPER: Color32 = Color32::WHITE;
pub const LINE: Color32 = Color32::from_rgb(0xD9, 0xD3, 0xDE);
/// Só aparece quando a identidade do servidor mudou.
pub const PEPPER: Color32 = Color32::from_rgb(0xB3, 0x26, 0x1E);

pub fn color(color: ServerColor) -> Color32 {
    match color {
        ServerColor::Goiaba => Color32::from_rgb(0xFF, 0x95, 0x85),
        ServerColor::Maracuja => Color32::from_rgb(0xFF, 0xC9, 0x4A),
        ServerColor::Erva => Color32::from_rgb(0x93, 0xD6, 0xA4),
        ServerColor::Ceu => Color32::from_rgb(0x9F, 0xC9, 0xFF),
        ServerColor::Ipe => Color32::from_rgb(0xDD, 0xBB, 0xFF),
    }
}

pub fn color_name(color: ServerColor) -> &'static str {
    match color {
        ServerColor::Goiaba => "Goiaba",
        ServerColor::Maracuja => "Maracujá",
        ServerColor::Erva => "Erva",
        ServerColor::Ceu => "Céu",
        ServerColor::Ipe => "Ipê",
    }
}

/// Estilo de texto: tamanho, peso, altura da linha e espaço entre letras (em relação ao tamanho).
#[derive(Clone, Copy)]
pub struct Type {
    pub size: f32,
    weight: f32,
    line: f32,
    spacing: f32,
}

pub const GIANT: Type = Type { size: 112.0, weight: 700.0, line: 0.96, spacing: -0.04 };
pub const TITLE: Type = Type { size: 64.0, weight: 700.0, line: 1.0, spacing: -0.03 };
pub const SUBTITLE: Type = Type { size: 36.0, weight: 600.0, line: 1.1, spacing: -0.02 };
pub const GROUP: Type = Type { size: 26.0, weight: 600.0, line: 1.2, spacing: -0.01 };
pub const BODY: Type = Type { size: 18.0, weight: 500.0, line: 1.4, spacing: 0.0 };
pub const BODY_STRONG: Type = Type { weight: 600.0, ..BODY };
pub const BRAND: Type = Type { weight: 700.0, ..BODY };
pub const SMALL: Type = Type { size: 15.0, ..BODY };

impl Type {
    pub fn line_height(self) -> f32 {
        self.size * self.line
    }

    pub fn job(self, text: &str, color: Color32, max_width: f32, max_rows: usize) -> LayoutJob {
        let format = TextFormat {
            font_id: FontId::proportional(self.size),
            extra_letter_spacing: self.size * self.spacing,
            line_height: Some(self.line_height()),
            color,
            coords: VariationCoords::new([(b"wght", self.weight)]),
            valign: Align::Center,
            ..Default::default()
        };
        let mut job = LayoutJob::single_section(text.to_owned(), format);
        job.wrap = TextWrapping { max_width, max_rows, break_anywhere: max_rows == 1, ..Default::default() };
        job
    }

    pub fn layout(self, ui: &Ui, text: &str, color: Color32, max_width: f32, max_rows: usize) -> Arc<Galley> {
        ui.painter().layout_job(self.job(text, color, max_width, max_rows))
    }

    pub fn width(self, ui: &Ui, text: &str) -> f32 {
        self.layout(ui, text, INK, f32::INFINITY, 1).size().x
    }

    /// Escreve em uma ou mais linhas, cortando com reticências o que passar de `max_rows`.
    pub fn paint_in(self, ui: &Ui, pos: Pos2, text: &str, color: Color32, width: f32, max_rows: usize) -> Rect {
        let galley = self.layout(ui, text, color, width, max_rows);
        let rect = Rect::from_min_size(pos, galley.size());
        ui.painter().galley(pos, galley, color);
        rect
    }

    pub fn paint(self, ui: &Ui, pos: Pos2, text: &str, color: Color32) -> Rect {
        self.paint_in(ui, pos, text, color, f32::INFINITY, usize::MAX)
    }

    /// Escreve uma linha centralizada em `x`, com o topo em `y`.
    pub fn paint_centered(self, ui: &Ui, x: f32, y: f32, text: &str, color: Color32, width: f32) -> Rect {
        let galley = self.layout(ui, text, color, width, 1);
        let rect = Rect::from_min_size(pos2(x - galley.size().x / 2.0, y), galley.size());
        ui.painter().galley(rect.min, galley, color);
        rect
    }

    /// Diminui a letra até o texto caber em `rows` linhas sem quebrar palavras.
    pub fn fitting(self, ui: &Ui, text: &str, width: f32, rows: usize) -> Self {
        let mut t = self;
        while t.size > 40.0 {
            let widest = text.split_whitespace().map(|w| t.width(ui, w)).fold(0.0, f32::max);
            if widest <= width && t.layout(ui, text, INK, width, usize::MAX).rows.len() <= rows {
                break;
            }
            t.size -= 8.0;
        }
        t
    }
}

macro_rules! icons {
    ($($name:ident = $file:literal),* $(,)?) => {
        #[derive(Clone, Copy, PartialEq)]
        pub enum Icon { $($name),* }

        impl Icon {
            const ALL: &[(Self, &'static str, &'static str)] =
                &[$((Self::$name, concat!("bytes://", $file), include_str!(concat!("../assets/icones/", $file)))),*];
        }
    };
}

icons! {
    Minimize = "minimizar.svg",
    Maximize = "maximizar.svg",
    Close = "fechar.svg",
    Settings = "ajustes.svg",
    Arrow = "seta.svg",
    Back = "voltar.svg",
    Mic = "mic.svg",
    MicOff = "mic-fechado.svg",
    Headphones = "fone.svg",
    Down = "abaixo.svg",
}

impl Icon {
    pub fn paint(self, ui: &Ui, center: Pos2, size: f32, color: Color32) {
        let (_, uri, _) = Self::ALL[self as usize];
        let rect = Rect::from_center_size(center, vec2(size, size));
        Image::from_uri(uri).tint(color).fit_to_exact_size(rect.size()).paint_at(ui, rect);
    }
}

pub fn install(ctx: &Context) {
    egui_extras::install_image_loaders(ctx);
    for (_, uri, svg) in Icon::ALL {
        // Traço branco, para receber qualquer cor ao desenhar.
        let svg = svg.replace("#25142E", "white").replace("#FF9585", "white");
        ctx.include_bytes(*uri, svg.into_bytes());
    }

    // As fontes padrão ficam de reserva para os caracteres que faltarem.
    let mut fonts = FontDefinitions::default();
    let radio = FontData::from_static(include_bytes!("../assets/fonte/RadioCanadaBig.ttf"));
    fonts.font_data.insert("radio".into(), Arc::new(radio));
    fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "radio".into());
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::Theme::Light);
    // A janela já escala sozinha.
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.all_styles_mut(|style| {
        style.interaction.selectable_labels = false;
        // As faixas de cor vão até a borda, sem esfumado na rolagem.
        style.spacing.scroll.fade.strength = 0.0;
        let v = &mut style.visuals;
        v.panel_fill = PAPER;
        v.selection.bg_fill = INK.gamma_multiply(0.22);
        v.selection.stroke = Stroke::new(1.0, INK);
        // Os campos desenham o próprio cursor.
        v.text_cursor.stroke = Stroke::NONE;
    });
}
