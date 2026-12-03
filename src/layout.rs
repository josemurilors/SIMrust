//! Contas do mosaico.

use crate::player::Stream;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// Número de janelas de vídeo: o maior mosaico.
pub const SLOTS: usize = 36;

/// O que cada janela deve estar tocando. `visible` são as câmeras habilitadas; `zoom`, a ampliada, se houver.
///
/// O mosaico continua conectado enquanto uma câmera está ampliada (voltar é na hora); o principal dela
/// usa o quadro à parte `SLOTS`, a não ser que o mosaico já esteja tocando o mesmo stream.
pub fn wanted(visible: &[usize], grid: Grid, page: usize, zoom: Option<usize>, streams: &Streams) -> Vec<Option<(usize, Stream)>> {
    let mut slots = vec![None; SLOTS + 1];
    for (slot, &channel) in visible[page_channels(page, visible.len(), grid)].iter().enumerate() {
        slots[slot] = Some((channel, Stream::Sub));
    }
    if let Some(channel) = zoom {
        let on_page = slots.iter().flatten().any(|&(c, _)| c == channel);
        if !(on_page && streams.pick(channel, Stream::Main) == streams.pick(channel, Stream::Sub)) {
            slots[SLOTS] = Some((channel, Stream::Main));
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
    /// Câmeras cujo extra não respondeu.
    no_sub: HashSet<usize>,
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
            Mode::Auto if self.no_sub.contains(&channel) => Stream::Main,
            Mode::Auto if self.failed.get(&channel) != Some(&preferred) => preferred,
            Mode::Auto if preferred == Stream::Main => Stream::Sub,
            Mode::Auto => Stream::Main,
        }
    }

    /// Vale até fechar o programa.
    pub fn no_sub(&mut self, channel: usize) {
        self.no_sub.insert(channel);
    }

    /// `true`: mostrar o extra enquanto o principal não chega.
    pub fn preview(&self, channel: usize, wanted: Stream) -> bool {
        wanted == Stream::Main && !self.no_sub.contains(&channel)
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
    TwentyFive,
    ThirtySix,
}

impl Grid {
    pub const ALL: [Grid; 6] = [Grid::One, Grid::Four, Grid::Nine, Grid::Sixteen, Grid::TwentyFive, Grid::ThirtySix];

    fn side(self) -> usize {
        match self {
            Grid::One => 1,
            Grid::Four => 2,
            Grid::Nine => 3,
            Grid::Sixteen => 4,
            Grid::TwentyFive => 5,
            Grid::ThirtySix => 6,
        }
    }

    pub fn tiles(self) -> usize {
        self.side() * self.side()
    }
}

/// Zoom na imagem de um quadro: aproximação e canto superior esquerdo do trecho visível (frações da imagem).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    pub zoom: f32,
    x: f32,
    y: f32,
}

impl Default for View {
    fn default() -> View {
        View { zoom: 1.0, x: 0.0, y: 0.0 }
    }
}

impl View {
    fn clamped(zoom: f32, x: f32, y: f32) -> View {
        let max = 1.0 - 1.0 / zoom;
        View { zoom, x: x.clamp(0.0, max), y: y.clamp(0.0, max) }
    }

    /// Multiplica a aproximação (de 1x a 8x) mantendo parado o ponto sob o cursor (`px`, `py`: 0 a 1 no quadro).
    pub fn zoom_at(self, px: f32, py: f32, factor: f32) -> View {
        let zoom = (self.zoom * factor).clamp(1.0, 8.0);
        let (u, v) = (self.x + px / self.zoom, self.y + py / self.zoom);
        View::clamped(zoom, u - px / zoom, v - py / zoom)
    }

    /// Arrasta a imagem; `dx`, `dy` são frações do quadro.
    pub fn pan(self, dx: f32, dy: f32) -> View {
        View::clamped(self.zoom, self.x - dx / self.zoom, self.y - dy / self.zoom)
    }

    /// Trecho visível em pixels: esquerda, topo, direita, base.
    pub fn source(self, width: u32, height: u32) -> (i32, i32, i32, i32) {
        let px = |v: f32, size: u32| (v * size as f32).round() as i32;
        let side = 1.0 / self.zoom;
        (px(self.x, width), px(self.y, height), px(self.x + side, width), px(self.y + side, height))
    }

    /// Cabe num inteiro, para a interface deixar na janela de vídeo e quem desenha ler.
    pub fn pack(self) -> isize {
        let part = |v: f32| (v * 65535.0).round() as u64;
        (((self.zoom * 1000.0).round() as u64) | part(self.x) << 16 | part(self.y) << 32) as isize
    }

    /// Zero (janela sem nada guardado) é a imagem inteira.
    pub fn unpack(packed: isize) -> View {
        let bits = packed as u64;
        let zoom = (bits & 0xFFFF) as f32 / 1000.0;
        if zoom < 1.0 {
            return View::default();
        }
        let part = |shift: u32| ((bits >> shift) & 0xFFFF) as f32 / 65535.0;
        View::clamped(zoom.min(8.0), part(16), part(32))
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
        let six = [0, 1, 2, 3, 4, 5];
        let none = Streams::default();
        let page = wanted(&six, Grid::Four, 1, None, &none);
        assert_eq!(page.len(), SLOTS + 1);
        assert!(page[0] == Some((4, Stream::Sub)) && page[1] == Some((5, Stream::Sub)));
        assert!(page[2..].iter().all(Option::is_none));

        // ampliado: o mosaico continua conectado e o principal usa um quadro à parte
        for channel in [4, 2] {
            let zoom = wanted(&six, Grid::Four, 1, Some(channel), &none);
            assert!(zoom[..SLOTS] == page[..SLOTS]);
            assert!(zoom[SLOTS] == Some((channel, Stream::Main)));
        }
        // se o mosaico já toca o mesmo que a ampliação pediria, não há segunda conexão
        let mut only_main = Streams::default();
        only_main.no_sub(4);
        assert!(wanted(&six, Grid::Four, 1, Some(4), &only_main)[SLOTS].is_none());
        // fora da página, precisa da conexão
        assert!(wanted(&six, Grid::Four, 0, Some(4), &only_main)[SLOTS].is_some());

        assert!(wanted(&[], Grid::Sixteen, 0, None, &none).iter().all(Option::is_none));

        // câmeras desabilitadas ficam fora e as outras ocupam os quadros em sequência
        let some = wanted(&[1, 4, 5], Grid::Four, 0, None, &none);
        assert!(some[0] == Some((1, Stream::Sub)) && some[1] == Some((4, Stream::Sub)) && some[2] == Some((5, Stream::Sub)));
        assert!(some[3].is_none());
    }

    #[test]
    fn the_biggest_grid_shows_the_32_cameras_at_once() {
        assert_eq!(Grid::ALL.map(Grid::tiles), [1, 4, 9, 16, 25, 36]);
        let all: Vec<usize> = (0..32).collect();
        let slots = wanted(&all, Grid::ThirtySix, 0, None, &Streams::default());
        assert_eq!((slots.len(), slots.iter().flatten().count()), (37, 32));
        assert!(slots[31] == Some((31, Stream::Sub)) && slots[32].is_none());
        assert_eq!(page_count(32, Grid::TwentyFive), 2);
        assert_eq!(cells(Area { x: 0.0, y: 0.0, w: 600.0, h: 600.0 }, Grid::ThirtySix)[7], Area { x: 100.0, y: 100.0, w: 100.0, h: 100.0 });
    }

    #[test]
    fn image_zoom_keeps_the_point_under_the_cursor_and_stays_inside() {
        let whole = View::default();
        assert_eq!(whole.source(320, 240), (0, 0, 320, 240));
        // aproximar no meio mostra o meio
        assert_eq!(whole.zoom_at(0.5, 0.5, 2.0).source(320, 240), (80, 60, 240, 180));
        // no canto, o canto continua no lugar
        assert_eq!(whole.zoom_at(1.0, 1.0, 2.0).source(320, 240), (160, 120, 320, 240));
        // limite de 8x; afastar volta à imagem inteira
        let near = whole.zoom_at(0.5, 0.5, 100.0);
        assert_eq!(near.zoom, 8.0);
        assert_eq!(near.zoom_at(0.1, 0.9, 0.001), whole);
        // arrastar para a direita mostra o que está à esquerda, sem sair da imagem
        let moved = whole.zoom_at(0.5, 0.5, 2.0).pan(0.1, 0.0);
        assert_eq!(moved.source(320, 240), (64, 60, 224, 180));
        assert_eq!(moved.pan(10.0, 10.0).source(320, 240), (0, 0, 160, 120));
        // vai e volta pela janela de vídeo
        let packed = View::unpack(moved.pack());
        assert_eq!(packed.source(1920, 1080), moved.source(1920, 1080));
        assert_eq!(View::unpack(0), whole);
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
    fn a_camera_without_sub_stream_uses_main_in_auto_and_gets_no_preview() {
        let mut s = Streams::default();
        assert!(s.pick(0, Stream::Sub) == Stream::Sub && s.preview(0, Stream::Main));
        s.no_sub(0);
        s.forget_failures(); // uma reconexão não esquece isto
        assert!(s.pick(0, Stream::Sub) == Stream::Main && !s.preview(0, Stream::Main));
        s.failed(0, Stream::Main);
        assert!(s.pick(0, Stream::Main) == Stream::Main); // não volta ao extra que não existe
        assert!(!s.preview(1, Stream::Sub));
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
