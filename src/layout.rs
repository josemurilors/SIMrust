//! Contas do mosaico.

use crate::player::Stream;
use std::collections::HashMap;
use std::ops::Range;

/// Número de janelas de vídeo: o maior mosaico.
pub const SLOTS: usize = 16;

/// O que cada janela deve estar tocando. `zoom` é o canal ampliado, se houver.
pub fn wanted(channels: usize, grid: Grid, page: usize, zoom: Option<usize>) -> Vec<Option<(usize, Stream)>> {
    let mut slots = vec![None; SLOTS];
    match zoom {
        Some(channel) => slots[0] = Some((channel, Stream::Main)),
        None => {
            for (slot, channel) in page_channels(page, channels, grid).enumerate() {
                slots[slot] = Some((channel, Stream::Sub));
            }
        }
    }
    slots
}

/// Escolha de stream de uma câmera, como no SIM Next.
#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Auto,
    Main,
    Sub,
}

/// Escolha por câmera e, no automático, qual stream falhou.
#[derive(Default)]
pub struct Streams {
    pub modes: Vec<Mode>,
    failed: HashMap<usize, Stream>,
}

impl Streams {
    pub fn mode(&self, channel: usize) -> Mode {
        self.modes.get(channel).copied().unwrap_or(Mode::Auto)
    }

    /// `preferred` é o que o mosaico pediria: extra, ou principal quando ampliado.
    pub fn pick(&self, channel: usize, preferred: Stream) -> Stream {
        match self.mode(channel) {
            Mode::Main => Stream::Main,
            Mode::Sub => Stream::Sub,
            Mode::Auto if self.failed.get(&channel) != Some(&preferred) => preferred,
            Mode::Auto if preferred == Stream::Main => Stream::Sub,
            Mode::Auto => Stream::Main,
        }
    }

    /// Guarda só a primeira falha: se os dois falharem, não fica alternando sem pausa.
    pub fn failed(&mut self, channel: usize, stream: Stream) {
        self.failed.entry(channel).or_insert(stream);
    }

    pub fn retry(&mut self, channel: usize) {
        self.failed.remove(&channel);
    }

    pub fn forget_failures(&mut self) {
        self.failed.clear();
    }

    /// Automático → Principal → Extra.
    pub fn cycle(&mut self, channel: usize) {
        let next = match self.mode(channel) {
            Mode::Auto => Mode::Main,
            Mode::Main => Mode::Sub,
            Mode::Sub => Mode::Auto,
        };
        if self.modes.len() <= channel {
            self.modes.resize(channel + 1, Mode::Auto);
        }
        self.modes[channel] = next;
        self.retry(channel);
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Grid {
    One,
    Four,
    Nine,
    Sixteen,
}

impl Grid {
    pub const ALL: [Grid; 4] = [Grid::One, Grid::Four, Grid::Nine, Grid::Sixteen];

    fn side(self) -> usize {
        match self {
            Grid::One => 1,
            Grid::Four => 2,
            Grid::Nine => 3,
            Grid::Sixteen => 4,
        }
    }

    pub fn tiles(self) -> usize {
        self.side() * self.side()
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub fn page_count(channels: usize, grid: Grid) -> usize {
    channels.div_ceil(grid.tiles()).max(1)
}

pub fn clamp_page(page: usize, channels: usize, grid: Grid) -> usize {
    page.min(page_count(channels, grid) - 1)
}

pub fn page_channels(page: usize, channels: usize, grid: Grid) -> Range<usize> {
    let start = (page * grid.tiles()).min(channels);
    start..(start + grid.tiles()).min(channels)
}

/// Quadros em ordem de leitura.
pub fn cells(area: Area, grid: Grid) -> Vec<Area> {
    let side = grid.side();
    let (w, h) = (area.w / side as f32, area.h / side as f32);
    (0..grid.tiles())
        .map(|i| Area { x: area.x + (i % side) as f32 * w, y: area.y + (i / side) as f32 * h, w, h })
        .collect()
}

/// Pontos do egui para pixels físicos. Arredonda as bordas, não o tamanho, para não sobrar fresta.
pub fn to_pixels(a: Area, pixels_per_point: f32) -> (i32, i32, i32, i32) {
    let px = |v: f32| (v * pixels_per_point).round() as i32;
    let (left, top) = (px(a.x), px(a.y));
    (left, top, px(a.x + a.w) - left, px(a.y + a.h) - top)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paging_covers_every_channel_and_clamps() {
        assert_eq!(page_count(0, Grid::Four), 1);
        assert_eq!(page_count(16, Grid::Four), 4);
        assert_eq!(page_count(17, Grid::Four), 5);
        assert_eq!(page_channels(4, 17, Grid::Four), 16..17);
        assert_eq!(page_channels(0, 0, Grid::Four), 0..0);
        assert_eq!(clamp_page(4, 17, Grid::Sixteen), 1);
    }

    #[test]
    fn cells_fill_the_area_in_reading_order() {
        let c = cells(Area { x: 10.0, y: 20.0, w: 200.0, h: 100.0 }, Grid::Four);
        assert_eq!(c.len(), 4);
        assert_eq!(c[1], Area { x: 110.0, y: 20.0, w: 100.0, h: 50.0 });
        assert_eq!(c[2], Area { x: 10.0, y: 70.0, w: 100.0, h: 50.0 });
    }

    #[test]
    fn only_visible_channels_get_a_stream() {
        let page = wanted(6, Grid::Four, 1, None);
        assert_eq!(page.len(), SLOTS);
        assert!(page[0] == Some((4, Stream::Sub)) && page[1] == Some((5, Stream::Sub)));
        assert!(page[2..].iter().all(Option::is_none));

        // ampliado: só o quadro 0, no stream principal
        let zoom = wanted(6, Grid::Four, 1, Some(2));
        assert!(zoom[0] == Some((2, Stream::Main)));
        assert!(zoom[1..].iter().all(Option::is_none));

        assert!(wanted(0, Grid::Sixteen, 0, None).iter().all(Option::is_none));
    }

    #[test]
    fn automatic_mode_falls_back_to_the_other_stream_and_back() {
        use Stream::{Main, Sub};
        let mut s = Streams::default();
        assert!(s.mode(3) == Mode::Auto && s.pick(3, Sub) == Sub && s.pick(3, Main) == Main);
        s.failed(3, Sub);
        assert!(s.pick(3, Sub) == Main);
        // ampliado, o preferido já é o que funciona
        assert!(s.pick(3, Main) == Main);
        s.failed(3, Main); // o outro também falhou: fica nele até a nova tentativa
        assert!(s.pick(3, Sub) == Main);
        s.retry(3);
        assert!(s.pick(3, Sub) == Sub);
        s.failed(3, Sub);
        assert!(s.pick(4, Sub) == Sub); // outra câmera não muda
        s.forget_failures();
        assert!(s.pick(3, Sub) == Sub);
    }

    #[test]
    fn a_forced_stream_ignores_failures() {
        use Stream::{Main, Sub};
        let mut s = Streams::default();
        s.failed(2, Sub);
        s.cycle(2);
        assert!(s.mode(2) == Mode::Main && s.pick(2, Sub) == Main);
        s.failed(2, Main);
        assert!(s.pick(2, Sub) == Main);
        s.cycle(2);
        assert!(s.mode(2) == Mode::Sub && s.pick(2, Main) == Sub);
        s.cycle(2);
        // voltar ao automático esquece as falhas antigas
        assert!(s.mode(2) == Mode::Auto && s.pick(2, Sub) == Sub);
        assert!(s.mode(0) == Mode::Auto);
    }

    #[test]
    fn pixels_follow_windows_scaling() {
        let a = Area { x: 100.0, y: 40.0, w: 300.0, h: 200.0 };
        assert_eq!(to_pixels(a, 1.0), (100, 40, 300, 200));
        assert_eq!(to_pixels(a, 1.5), (150, 60, 450, 300));
        // quadros vizinhos não podem deixar fresta nem sobrepor
        let l = to_pixels(Area { x: 0.0, y: 0.0, w: 33.3, h: 10.0 }, 1.25);
        let r = to_pixels(Area { x: 33.3, y: 0.0, w: 33.3, h: 10.0 }, 1.25);
        assert_eq!(l.0 + l.2, r.0);
    }
}
