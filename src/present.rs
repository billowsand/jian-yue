//! 全屏幻灯片播放的几何、模式和位图缓存。
//!
//! 播放时只画一页，舞台就是整个视口。两种铺法对应两种出图策略：
//! - 平铺：等比缩放到完整可见，四周留黑边；
//! - 拉伸：各向异性铺满屏幕（比例会失真），PDF/OFD 直接在目标像素网格上出图，
//!   字仍然清晰，不是把一张位图拉大。

use std::collections::BTreeMap;

use eframe::egui::{self, Color32, Rect, RichText, Stroke, Vec2};

/// 与渲染器的像素上限保持一致。
const MAX_RASTER_PIXELS: u64 = 16_000_000;
/// 窗口拖动时不要每 1px 都重渲。
const RASTER_BUCKET: u32 = 32;
/// 当前页加前后各一页；再远就淘汰。
const MAX_CACHE: usize = 3;
/// 指针/键盘停止后多久收起控制条。
pub const CONTROLS_HIDE_AFTER: f64 = 2.5;
/// 开场提示停留时间。
pub const HINT_SECONDS: f64 = 4.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fit {
    /// 等比缩放到能完整放下，四周留黑边。
    Tile,
    /// 双向拉伸铺满屏幕，比例会失真。
    Stretch,
}

impl Fit {
    pub fn next(self) -> Self {
        match self {
            Fit::Tile => Fit::Stretch,
            Fit::Stretch => Fit::Tile,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Fit::Tile => "平铺",
            Fit::Stretch => "拉伸",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Fit::Tile => "等比缩放到完整可见，四周留黑边 (S)",
            Fit::Stretch => "拉伸铺满屏幕，比例会失真 (S)",
        }
    }
}

/// 一页位图的身份：页码、出图像素和旋转。任何一个变了就得重渲。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SlideKey {
    pub page: usize,
    pub width: u32,
    pub height: u32,
    pub rotation: u32,
    pub generation: u64,
}

pub struct Entry {
    pub key: SlideKey,
    pub texture: Option<egui::TextureHandle>,
    pub error: Option<String>,
}

pub struct Presentation {
    pub page: usize,
    pub fit: Fit,
    /// 进入播放时冻结的阅读旋转；播放期间不改。
    pub rotation: u32,
    /// 退出播放时恢复的全屏状态。
    pub restore_fullscreen: bool,
    pub cache: BTreeMap<usize, Entry>,
    pub pending: BTreeMap<usize, SlideKey>,
    pub last_activity: f64,
    pub opened_at: f64,
}

impl Presentation {
    pub fn new(page: usize, rotation: u32, restore_fullscreen: bool, now: f64) -> Self {
        Self {
            page,
            fit: Fit::Tile,
            rotation,
            restore_fullscreen,
            cache: BTreeMap::new(),
            pending: BTreeMap::new(),
            last_activity: now,
            opened_at: now,
        }
    }

    pub fn go(&mut self, page: usize, total: usize) -> bool {
        if total == 0 {
            return false;
        }
        let page = page.min(total - 1);
        if page == self.page {
            return false;
        }
        self.page = page;
        // 旧尺寸/旧页的请求还在队列里，别再等它们。
        self.pending.clear();
        true
    }

    pub fn step(&mut self, delta: isize, total: usize) -> bool {
        let next = self.page as isize + delta;
        if next < 0 {
            return false;
        }
        self.go(next as usize, total)
    }

    pub fn cycle_fit(&mut self) {
        self.fit = self.fit.next();
        self.pending.clear();
    }

    pub fn note_activity(&mut self, now: f64) {
        self.last_activity = now;
    }

    pub fn controls_visible(&self, now: f64) -> bool {
        now - self.last_activity <= CONTROLS_HIDE_AFTER || now - self.opened_at <= HINT_SECONDS
    }

    pub fn trim(&mut self) {
        while self.cache.len() > MAX_CACHE {
            let remove = self
                .cache
                .keys()
                .copied()
                .filter(|page| *page != self.page)
                .max_by_key(|page| page.abs_diff(self.page));
            if let Some(remove) = remove {
                self.cache.remove(&remove);
            } else {
                break;
            }
        }
    }
}

/// 当前页在舞台上的位置和应请求的位图尺寸。
pub struct Layout {
    pub rect: Rect,
    pub key: SlideKey,
}

/// `page_mm` 是已经按阅读旋转交换过宽高的页面尺寸。
pub fn layout(
    stage: Rect,
    page_mm: Vec2,
    fit: Fit,
    rotation: u32,
    pixels_per_point: f32,
    page: usize,
    generation: u64,
) -> Layout {
    let points_per_mm = 96. / 25.4;
    let (w, h) = (page_mm.x.max(1.), page_mm.y.max(1.));
    let rect = match fit {
        Fit::Tile => {
            let scale = (stage.width() / (w * points_per_mm))
                .min(stage.height() / (h * points_per_mm))
                .max(0.001);
            Rect::from_center_size(
                stage.center(),
                Vec2::new(w * points_per_mm * scale, h * points_per_mm * scale),
            )
        }
        Fit::Stretch => stage,
    };
    let (width, height) = raster_size(rect.size() * pixels_per_point.max(0.1));
    Layout {
        rect,
        key: SlideKey {
            page,
            width,
            height,
            rotation,
            generation,
        },
    }
}

fn raster_size(size: Vec2) -> (u32, u32) {
    let width = bucket(size.x);
    let height = bucket(size.y);
    let mut factor = 1.0f64;
    let pixels = u64::from(width) * u64::from(height);
    if pixels > MAX_RASTER_PIXELS {
        factor = factor.min((MAX_RASTER_PIXELS as f64 / pixels as f64).sqrt());
    }
    if width > 16384 {
        factor = factor.min(16384.0 / f64::from(width));
    }
    if height > 16384 {
        factor = factor.min(16384.0 / f64::from(height));
    }
    (
        (f64::from(width) * factor).floor().max(1.) as u32,
        (f64::from(height) * factor).floor().max(1.) as u32,
    )
}

fn bucket(value: f32) -> u32 {
    let value = value.max(1.).ceil() as u32;
    value.div_ceil(RASTER_BUCKET) * RASTER_BUCKET
}

/// 底部控制条。播放器只画一页，没有侧栏/工具栏。
pub fn control_bar(
    ui: &mut egui::Ui,
    page: usize,
    total: usize,
    fit: Fit,
    fullscreen: bool,
    hint: bool,
) -> ControlAction {
    let mut action = ControlAction::None;
    egui::Frame::new()
        .fill(Color32::from_black_alpha(234))
        .stroke(Stroke::new(1.0_f32, Color32::from_white_alpha(46)))
        .corner_radius(10.)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let button = |ui: &mut egui::Ui, text: &str| {
                    ui.add(
                        egui::Button::new(RichText::new(text).color(Color32::WHITE).size(13.))
                            .fill(Color32::from_white_alpha(20))
                            .stroke(Stroke::new(1.0_f32, Color32::from_white_alpha(58)))
                            .min_size(Vec2::new(0., 26.)),
                    )
                };
                if button(ui, "‹").on_hover_text("上一页 (←)").clicked() {
                    action = ControlAction::Step(-1);
                }
                ui.label(
                    RichText::new(format!("{} / {}", page + 1, total))
                        .color(Color32::WHITE)
                        .size(13.),
                );
                if button(ui, "›").on_hover_text("下一页 (→)").clicked() {
                    action = ControlAction::Step(1);
                }
                ui.add_space(10.);
                if button(ui, &format!("{} (S)", fit.label()))
                    .on_hover_text(fit.hint())
                    .clicked()
                {
                    action = ControlAction::CycleFit;
                }
                if button(
                    ui,
                    if fullscreen {
                        "退出全屏 (F)"
                    } else {
                        "全屏 (F)"
                    },
                )
                .clicked()
                {
                    action = ControlAction::ToggleFullscreen;
                }
                if button(ui, "结束 (Esc)").clicked() {
                    action = ControlAction::Exit;
                }
            });
            if hint {
                ui.add_space(2.);
                ui.label(
                    RichText::new(
                        "→ / 空格 下一页 · ← 上一页 · S 切换平铺/拉伸 · F 全屏 · Esc 退出",
                    )
                    .color(Color32::from_gray(190))
                    .size(11.),
                );
            }
        });
    action
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ControlAction {
    None,
    Step(isize),
    CycleFit,
    ToggleFullscreen,
    Exit,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(w: f32, h: f32) -> Vec2 {
        Vec2::new(w, h)
    }

    #[test]
    fn tile_keeps_aspect_and_centers_the_page() {
        let stage = Rect::from_min_size(egui::Pos2::ZERO, size(2000., 1000.));
        let layout = layout(stage, size(160., 90.), Fit::Tile, 0, 1., 2, 7);
        assert!((layout.rect.width() - 1777.78).abs() < 0.1);
        assert!((layout.rect.height() - 1000.).abs() < 0.1);
        assert!((layout.rect.center().x - 1000.).abs() < 0.01);
        assert_eq!(layout.key.page, 2);
        assert_eq!(layout.key.generation, 7);
    }

    #[test]
    fn stretch_uses_the_whole_stage_and_anisotropic_pixels() {
        let stage = Rect::from_min_size(egui::Pos2::ZERO, size(2000., 1000.));
        let layout = layout(stage, size(160., 90.), Fit::Stretch, 0, 1., 0, 1);
        assert_eq!(layout.rect, stage);
        assert_eq!((layout.key.width, layout.key.height), (2016, 1024));
    }

    #[test]
    fn portrait_page_is_bounded_by_the_pixel_budget() {
        let stage = Rect::from_min_size(egui::Pos2::ZERO, size(3840., 2160.));
        let layout = layout(stage, size(210., 297.), Fit::Stretch, 0, 1., 0, 1);
        assert_eq!(layout.rect, stage);
        assert!(u64::from(layout.key.width) * u64::from(layout.key.height) <= MAX_RASTER_PIXELS);
        assert_eq!(layout.key.width, 3840);
        assert!(layout.key.height < 2160 + RASTER_BUCKET);
    }

    #[test]
    fn mode_and_navigation_stay_in_range() {
        let mut show = Presentation::new(0, 0, false, 0.);
        assert!(!show.step(-1, 3));
        assert!(show.step(1, 3));
        assert_eq!(show.page, 1);
        assert!(show.step(1, 3));
        assert!(!show.step(1, 3));
        show.go(99, 3);
        assert_eq!(show.page, 2);
        assert_eq!(Fit::Tile.next(), Fit::Stretch);
        assert_eq!(Fit::Stretch.next(), Fit::Tile);
    }

    #[test]
    fn cache_keeps_current_and_neighbours() {
        let mut show = Presentation::new(1, 0, false, 0.);
        for page in 0..6 {
            show.cache.insert(
                page,
                Entry {
                    key: SlideKey {
                        page,
                        width: 100,
                        height: 100,
                        rotation: 0,
                        generation: 1,
                    },
                    texture: None,
                    error: None,
                },
            );
        }
        show.trim();
        assert!(show.cache.contains_key(&1));
        assert_eq!(show.cache.len(), MAX_CACHE);
    }
}
