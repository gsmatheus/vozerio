//! Cores, letras e ícones da proposta 3 do Figma, no claro e no escuro.

use eframe::egui::{
    self, Align, Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Galley, Id, Image, Pos2, Rect,
    Stroke, TextFormat, Theme, ThemePreference, Ui,
    epaint::text::{LayoutJob, TextWrapping},
    pos2, vec2,
};
use std::sync::Arc;

/// Tamanho em que as telas foram desenhadas.
pub const DESIGN: egui::Vec2 = vec2(960.0, 640.0);
/// A menor janela em que tudo ainda cabe.
pub const SMALLEST: egui::Vec2 = vec2(400.0, 600.0);
/// Altura da barra da janela.
pub const BAR: f32 = 48.0;

#[derive(Clone, Copy)]
pub struct Palette {
    /// Texto e botões cheios ("tinta").
    pub ink: Color32,
    pub soft: Color32,
    pub paper: Color32,
    /// Fundo de campos, botões leves e da lista na tela cheia.
    pub ground: Color32,
    pub line: Color32,
}

pub const LIGHT: Palette = Palette {
    ink: Color32::from_rgb(0x1B, 0x1E, 0x24),
    soft: Color32::from_rgb(0x65, 0x6B, 0x76),
    paper: Color32::WHITE,
    ground: Color32::from_rgb(0xF3, 0xF4, 0xF6),
    line: Color32::from_rgb(0xDC, 0xDF, 0xE4),
};

pub const DARK: Palette = Palette {
    ink: Color32::from_rgb(0xEC, 0xEE, 0xF2),
    soft: Color32::from_rgb(0xA3, 0xAA, 0xB6),
    paper: Color32::from_rgb(0x15, 0x18, 0x1E),
    ground: Color32::from_rgb(0x23, 0x27, 0x2F),
    line: Color32::from_rgb(0x39, 0x40, 0x4B),
};

/// Cor de cada uma das nove formas, na ordem dos contornos. Iguais no claro e no escuro.
pub const VOICES: [Color32; 9] = [
    Color32::from_rgb(0x6C, 0x9D, 0xFF), // azul
    Color32::from_rgb(0xFF, 0x8A, 0x70), // coral
    Color32::from_rgb(0xFF, 0xC8, 0x45), // amarelo
    Color32::from_rgb(0x58, 0xC2, 0x93), // verde
    Color32::from_rgb(0xFF, 0x93, 0xC3), // rosa
    Color32::from_rgb(0xA7, 0x8B, 0xFA), // lilás
    Color32::from_rgb(0xFF, 0xA1, 0x4A), // laranja
    Color32::from_rgb(0x54, 0xC5, 0xD9), // ciano
    Color32::from_rgb(0xA6, 0xC9, 0x3C), // lima
];

/// Azul dos controles (sensibilidade e chave).
pub const BLUE: Color32 = VOICES[0];

/// As cores de agora. A troca entre claro e escuro passa suave por todas elas.
pub fn pal(ctx: &Context) -> Palette {
    let t = ctx.animate_bool_with_time(Id::unique("tema"), ctx.theme() == Theme::Dark, 0.18);
    let mix = |a: Color32, b: Color32| a.lerp_to_gamma(b, t);
    Palette {
        ink: mix(LIGHT.ink, DARK.ink),
        soft: mix(LIGHT.soft, DARK.soft),
        paper: mix(LIGHT.paper, DARK.paper),
        ground: mix(LIGHT.ground, DARK.ground),
        line: mix(LIGHT.line, DARK.line),
    }
}

/// Estilo de texto: tamanho, altura da linha e espaço entre letras (em relação ao tamanho).
#[derive(Clone, Copy)]
pub struct Type {
    pub size: f32,
    line: f32,
    spacing: f32,
}

pub const TITLE: Type = Type { size: 32.0, line: 1.2, spacing: -0.02 };
pub const HEAD: Type = Type { size: 20.0, line: 1.4, spacing: -0.005 };
pub const BODY: Type = Type { size: 16.0, line: 1.5, spacing: 0.0 };
pub const SMALL: Type = Type { size: 14.0, line: 1.4, spacing: 0.0 };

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
        self.layout(ui, text, Color32::BLACK, f32::INFINITY, 1).size().x
    }

    /// Uma linha com o canto de cima em `pos`, cortada com reticências se passar de `width`.
    pub fn paint(self, ui: &Ui, pos: Pos2, text: &str, color: Color32, width: f32) -> Rect {
        let galley = self.layout(ui, text, color, width, 1);
        let rect = Rect::from_min_size(pos, galley.size());
        ui.painter().galley(pos, galley, color);
        rect
    }

    /// Uma linha que termina em `right`.
    pub fn paint_right(self, ui: &Ui, right: f32, y: f32, text: &str, color: Color32, width: f32) -> Rect {
        let galley = self.layout(ui, text, color, width, 1);
        let rect = Rect::from_min_size(pos2(right - galley.size().x, y), galley.size());
        ui.painter().galley(rect.min, galley, color);
        rect
    }

    /// Uma linha centralizada em `x`, com o topo em `y`.
    pub fn paint_centered(self, ui: &Ui, x: f32, y: f32, text: &str, color: Color32, width: f32) -> Rect {
        let galley = self.layout(ui, text, color, width, 1);
        let rect = Rect::from_min_size(pos2(x - galley.size().x / 2.0, y), galley.size());
        ui.painter().galley(rect.min, galley, color);
        rect
    }

    /// Várias linhas centralizadas em `x`. Devolve o que ocupou.
    pub fn paint_block(self, ui: &Ui, x: f32, y: f32, text: &str, color: Color32, width: f32) -> Rect {
        let mut job = self.job(text, color, width, 6);
        job.halign = Align::Center;
        let galley = ui.painter().layout_job(job);
        let rect = Rect::from_min_size(pos2(x - galley.size().x / 2.0, y), galley.size());
        ui.painter().galley(pos2(x, y), galley, color);
        rect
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
    Arrow = "seta.svg",
    Back = "voltar.svg",
    Down = "abaixo.svg",
    Mini = "mini.svg",
}

impl Icon {
    pub fn paint(self, ui: &Ui, center: Pos2, size: f32, color: Color32) {
        let (_, uri, _) = Self::ALL[self as usize];
        let rect = Rect::from_center_size(center, vec2(size, size));
        Image::from_uri(uri).tint(color).fit_to_exact_size(rect.size()).paint_at(ui, rect);
    }
}

pub fn install(ctx: &Context, dark: Option<bool>) {
    egui_extras::install_image_loaders(ctx);
    for (_, uri, svg) in Icon::ALL {
        // Traço branco, para receber qualquer cor ao desenhar.
        let svg = svg.replace("#25142E", "white").replace("#FF9585", "white");
        ctx.include_bytes(*uri, svg.into_bytes());
    }

    // As fontes padrão ficam de reserva para os caracteres que faltarem.
    let mut fonts = FontDefinitions::default();
    let font = FontData::from_static(include_bytes!("../assets/fonte/WixMadeforDisplay.ttf"));
    fonts.font_data.insert("wix".into(), Arc::new(font));
    fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "wix".into());
    ctx.set_fonts(fonts);

    ctx.options_mut(|o| {
        o.zoom_with_keyboard = false;
        o.fallback_theme = Theme::Light;
    });
    set_dark(ctx, dark);
    follow_desktop(ctx);
    ctx.all_styles_mut(|style| {
        style.interaction.selectable_labels = false;
        style.spacing.scroll.fade.strength = 0.0;
        // Os campos desenham o próprio cursor.
        style.visuals.text_cursor.stroke = Stroke::NONE;
    });
    for (theme, p) in [(Theme::Light, LIGHT), (Theme::Dark, DARK)] {
        ctx.style_mut_of(theme, |style| {
            style.visuals.panel_fill = p.paper;
            style.visuals.selection.bg_fill = BLUE.gamma_multiply(0.35);
            style.visuals.selection.stroke = Stroke::new(1.0, p.ink);
        });
    }
}

/// `None` acompanha o computador.
pub fn set_dark(ctx: &Context, dark: Option<bool>) {
    ctx.set_theme(match dark {
        Some(true) => ThemePreference::Dark,
        Some(false) => ThemePreference::Light,
        None => ThemePreference::System,
    });
}

/// No Linux o sistema de janelas não diz se o computador está no escuro; o portal do desktop diz.
fn follow_desktop(ctx: &Context) {
    if !cfg!(target_os = "linux") {
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let answer = std::process::Command::new("gdbus")
            .args(["call", "--session", "--timeout", "3", "--dest", "org.freedesktop.portal.Desktop"])
            .args(["--object-path", "/org/freedesktop/portal/desktop"])
            .args(["--method", "org.freedesktop.portal.Settings.Read"])
            .args(["org.freedesktop.appearance", "color-scheme"])
            .output();
        // A resposta é "(<<uint32 1>>,)", e 1 quer dizer escuro.
        if answer.is_ok_and(|a| String::from_utf8_lossy(&a.stdout).contains("uint32 1")) {
            ctx.options_mut(|o| o.fallback_theme = Theme::Dark);
            ctx.request_repaint();
        }
    });
}
