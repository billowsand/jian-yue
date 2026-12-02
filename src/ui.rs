use eframe::egui::{self, Color32, Stroke, Vec2};
use std::cell::Cell;

/// 子菜单统一高度；阅读工具和文字按钮都按这个高度绘制。
pub const ITEM_HEIGHT: f32 = 38.0;
/// 子菜单条基准高度；出现横向滚动条时由面板自动增高。
pub const SUBMENU_HEIGHT: f32 = 50.0;

/// 简阅的自定义配色。egui 的 Visuals 负责标准控件，这里负责图标、卡片、
/// 画布和自定义绘制的颜色；两套值都按同一套语义定义。
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub ink: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub line: Color32,
    pub panel: Color32,
    pub canvas: Color32,
    pub card: Color32,
    pub control: Color32,
    pub hover: Color32,
    pub selected: Color32,
    pub tint: Color32,
    pub disabled: Color32,
    pub danger: Color32,
    pub warning: Color32,
    pub shadow: Color32,
    pub paper: Color32,
}

impl Palette {
    pub const LIGHT: Self = Self {
        ink: Color32::from_rgb(48, 58, 76),
        muted: Color32::from_rgb(122, 133, 151),
        accent: Color32::from_rgb(24, 142, 216),
        line: Color32::from_rgb(225, 230, 237),
        panel: Color32::from_rgb(248, 250, 252),
        canvas: Color32::from_rgb(243, 245, 248),
        card: Color32::WHITE,
        control: Color32::from_rgb(244, 247, 250),
        hover: Color32::from_rgb(242, 246, 250),
        selected: Color32::from_rgb(230, 243, 253),
        tint: Color32::from_rgb(228, 241, 252),
        disabled: Color32::from_rgb(190, 198, 208),
        danger: Color32::from_rgb(185, 58, 58),
        warning: Color32::from_rgb(157, 109, 35),
        shadow: Color32::from_rgba_premultiplied(0, 0, 0, 18),
        paper: Color32::WHITE,
    };

    pub const DARK: Self = Self {
        ink: Color32::from_rgb(228, 232, 238),
        muted: Color32::from_rgb(154, 164, 177),
        accent: Color32::from_rgb(77, 171, 224),
        line: Color32::from_rgb(58, 66, 78),
        panel: Color32::from_rgb(30, 34, 40),
        canvas: Color32::from_rgb(19, 22, 26),
        card: Color32::from_rgb(38, 43, 50),
        control: Color32::from_rgb(43, 49, 57),
        hover: Color32::from_rgb(48, 55, 65),
        selected: Color32::from_rgb(37, 60, 80),
        tint: Color32::from_rgb(30, 50, 68),
        disabled: Color32::from_rgb(92, 101, 113),
        danger: Color32::from_rgb(226, 118, 118),
        warning: Color32::from_rgb(218, 170, 90),
        shadow: Color32::from_rgba_premultiplied(0, 0, 0, 110),
        paper: Color32::WHITE,
    };

    pub const fn for_theme(theme: egui::Theme) -> Self {
        match theme {
            egui::Theme::Light => Self::LIGHT,
            egui::Theme::Dark => Self::DARK,
        }
    }
}

thread_local! {
    static ACTIVE_PALETTE: Cell<Palette> = const { Cell::new(Palette::LIGHT) };
}

pub fn set_palette(palette: Palette) {
    ACTIVE_PALETTE.with(|active| active.set(palette));
}

pub fn palette() -> Palette {
    ACTIVE_PALETTE.with(Cell::get)
}

pub fn muted() -> Color32 {
    palette().muted
}

pub fn accent() -> Color32 {
    palette().accent
}

pub fn line() -> Color32 {
    palette().line
}

/// 同时安装浅色和深色两套 egui 样式；之后由 `Context::theme` 自动选取。
/// 自定义调色板由应用在主题变化时通过 `set_palette` 更新。
pub fn install_styles(ctx: &egui::Context) {
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        let p = Palette::for_theme(theme);
        let mut visuals = theme.default_visuals();
        visuals.override_text_color = Some(p.ink);
        visuals.weak_text_color = Some(p.muted);
        visuals.panel_fill = p.panel;
        visuals.window_fill = p.card;
        visuals.faint_bg_color = p.card;
        visuals.extreme_bg_color = p.canvas;
        visuals.text_edit_bg_color = Some(p.canvas);
        visuals.code_bg_color = p.canvas;
        visuals.hyperlink_color = p.accent;
        visuals.warn_fg_color = p.warning;
        visuals.error_fg_color = p.danger;
        visuals.window_stroke = Stroke::new(1., p.line);
        visuals.selection.bg_fill = p.selected;
        visuals.selection.stroke = Stroke::new(1., p.accent);
        visuals.widgets.noninteractive.bg_fill = p.panel;
        visuals.widgets.noninteractive.weak_bg_fill = p.panel;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1., p.line);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1., p.ink);
        visuals.widgets.inactive.bg_fill = p.control;
        visuals.widgets.inactive.weak_bg_fill = p.control;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1., p.line);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1., p.ink);
        visuals.widgets.hovered.bg_fill = p.hover;
        visuals.widgets.hovered.weak_bg_fill = p.hover;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1., p.accent);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1., p.ink);
        visuals.widgets.active.bg_fill = p.selected;
        visuals.widgets.active.weak_bg_fill = p.selected;
        visuals.widgets.active.bg_stroke = Stroke::new(1., p.accent);
        visuals.widgets.active.fg_stroke = Stroke::new(1., p.ink);
        visuals.widgets.open = visuals.widgets.active;

        ctx.set_visuals_of(theme, visuals);
        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = Vec2::new(8., 7.);
            style.spacing.button_padding = Vec2::new(11., 6.);
            style
                .text_styles
                .insert(egui::TextStyle::Body, egui::FontId::proportional(13.));
            style
                .text_styles
                .insert(egui::TextStyle::Button, egui::FontId::proportional(13.));
        });
    }
}
#[derive(Clone, Copy)]
pub enum Icon {
    Open,
    Print,
    Single,
    Search,
    Outline,
    Image,
    Attach,
    Check,
    Info,
}
pub fn icon(painter: &egui::Painter, rect: egui::Rect, kind: Icon, color: Color32) {
    let center = rect.center();
    let point = |x: f32, y: f32| center + Vec2::new(x, y);
    let stroke = Stroke::new(1.35, color);
    let line = |a: (f32, f32), b: (f32, f32)| {
        painter.line_segment([point(a.0, a.1), point(b.0, b.1)], stroke);
    };
    let path = |ps: &[(f32, f32)]| {
        painter.add(egui::Shape::line(
            ps.iter().map(|p| point(p.0, p.1)).collect(),
            stroke,
        ));
    };
    let box_at = |x: f32, y: f32, w: f32, h: f32| {
        painter.rect_stroke(
            egui::Rect::from_min_size(point(x, y), Vec2::new(w, h)),
            1.,
            stroke,
            egui::StrokeKind::Inside,
        );
    };
    match kind {
        Icon::Open => {
            path(&[
                (-9., 7.),
                (-9., -6.),
                (-3., -6.),
                (-1., -3.),
                (9., -3.),
                (7., 7.),
                (-9., 7.),
            ]);
        }
        Icon::Print => {
            box_at(-9., -4., 18., 11.);
            box_at(-6., -10., 12., 7.);
            painter.rect_filled(
                egui::Rect::from_min_max(point(-6., 2.), point(6., 10.)),
                0.,
                Color32::WHITE,
            );
            box_at(-6., 2., 12., 8.);
            line((-3., 5.), (3., 5.));
        }
        Icon::Single => {
            box_at(-7., -10., 14., 20.);
            for y in [-4., 0., 4.] {
                line((-3., y), (3., y));
            }
        }
        Icon::Search => {
            painter.circle_stroke(point(-2., -2.), 6.5, stroke);
            line((3., 3.), (9., 9.));
        }
        Icon::Outline => {
            for y in [-6., 0., 6.] {
                line((-3., y), (9., y));
                painter.circle_filled(point(-8., y), 1., color);
            }
        }
        Icon::Image => {
            box_at(-10., -8., 20., 16.);
            path(&[(-8., 6.), (-2., -1.), (2., 3.), (6., -2.), (9., 4.)]);
            painter.circle_stroke(point(-5., -4.), 1.5, stroke);
        }
        Icon::Attach => {
            path(&[
                (7., 0.),
                (0., 7.),
                (-5., 7.),
                (-8., 4.),
                (-8., 0.),
                (1., -9.),
                (5., -9.),
                (8., -6.),
                (8., -2.),
                (-1., 7.),
            ]);
            path(&[(4., -5.), (-4., 3.), (-3., 5.), (-1., 5.), (5., -1.)]);
        }
        Icon::Check => {
            path(&[(-8., 0.), (-2., 6.), (9., -7.)]);
        }
        Icon::Info => {
            painter.circle_stroke(center, 9., stroke);
            line((0., -1.), (0., 5.));
            painter.circle_filled(point(0., -5.), 1., color);
        }
    }
}
/// 子菜单图标按钮：只显示开源图标字体字形，动作名称放在 tooltip 中。
pub fn icon_button(
    ui: &mut egui::Ui,
    glyph: &str,
    tooltip: &str,
    selected: bool,
    enabled: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(ITEM_HEIGHT), egui::Sense::click());
    let p = palette();
    if selected || response.hovered() {
        ui.painter().rect_filled(
            rect.shrink(2.),
            5.,
            if selected { p.selected } else { p.hover },
        );
    }
    let color = if !enabled {
        p.disabled
    } else if selected {
        p.accent
    } else {
        p.ink
    };
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        glyph,
        egui::FontId::proportional(21.),
        color,
    );
    if !enabled {
        response.on_disabled_hover_text(format!("{tooltip}（当前不可用）"))
    } else {
        response.on_hover_text(tooltip)
    }
}

pub fn rail(ui: &mut egui::Ui, kind: Icon, label: &str, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(36., 38.), egui::Sense::click());
    let p = palette();
    if selected {
        ui.painter().rect_filled(rect.shrink(3.), 5., p.selected);
    }
    if response.hovered() {
        ui.painter().rect_filled(rect.shrink(3.), 5., p.hover);
    }
    icon(
        ui.painter(),
        egui::Rect::from_center_size(rect.center(), Vec2::splat(20.)),
        kind,
        if selected { p.accent } else { p.muted },
    );
    response.on_hover_text(label)
}
pub fn divider(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(9., 26.), egui::Sense::hover());
    ui.painter().line_segment(
        [rect.center_top(), rect.center_bottom()],
        Stroke::new(1., line()),
    );
}
