//! Telas de login e do mosaico. Nunca chama o SDK: fala com a thread por comandos.

use crate::layout::{self, Area, Grid, Mode, SLOTS, Streams};
use crate::player::{Engine, Stream};
use crate::sdk::Api;
use crate::session::{self, Credentials};
use crate::store::{self, Config};
use crate::video_window::{self, VideoWindow};
use crate::worker::{self, Command, Event};
use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

const CAPTION: f32 = 18.0;
/// Largura do botão de stream na legenda.
const SWITCH: f32 = 100.0;
const RETRY_TILE: Duration = Duration::from_secs(10);

enum Status {
    Connecting,
    Playing(Engine),
    Failed(String, Instant),
}

/// O quadro precisa de um novo pedido? Mudou o que mostrar, ou falhou há tempo suficiente.
fn needs_start(current: Option<(usize, Stream)>, wanted: Option<(usize, Stream)>, failed_for: Option<Duration>) -> bool {
    current != wanted || (wanted.is_some() && failed_for.is_some_and(|d| d >= RETRY_TILE))
}

struct Link {
    commands: Sender<Command>,
    events: Receiver<Event>,
    done: Receiver<()>,
}

pub struct App {
    api: Arc<Api>,
    windows: Vec<VideoWindow>,
    placed: Vec<Option<(i32, i32, i32, i32)>>,
    link: Option<Link>,

    host: String,
    port: String,
    user: String,
    password: String,
    connecting: bool,
    message: Option<String>,

    /// `Some` = conectado.
    channels: Option<Vec<String>>,
    lost: bool,
    grid: Grid,
    page: usize,
    zoom: Option<usize>,
    /// O que já foi pedido à thread, e como está.
    slots: Vec<Option<(usize, Stream, Status)>>,
    streams: Streams,
}

impl App {
    pub fn new(api: Arc<Api>) -> Self {
        let config = store::load_config(&store::config_path());
        let password = config.as_ref().and_then(|c| store::load_password(&store::target(c)));
        let (host, port, user) = match config {
            Some(c) => (c.host, c.port.to_string(), c.user),
            None => (String::new(), "37777".into(), String::new()),
        };
        Self {
            api,
            windows: Vec::new(),
            placed: vec![None; SLOTS],
            link: None,
            host,
            port,
            user,
            password: password.unwrap_or_default(),
            connecting: false,
            message: None,
            channels: None,
            lost: false,
            grid: Grid::Four,
            page: 0,
            zoom: None,
            slots: (0..SLOTS).map(|_| None).collect(),
            streams: {
                let mut streams = Streams::default();
                streams.modes = store::load_modes(&store::modes_path());
                streams
            },
        }
    }

    /// Cria as janelas de vídeo e a thread do SDK no primeiro quadro, quando já há HWND.
    fn start_link(&mut self, ctx: &egui::Context, frame: &eframe::Frame) -> Result<(), String> {
        let handle = frame.window_handle().map_err(|e| e.to_string())?;
        let RawWindowHandle::Win32(h) = handle.as_raw() else {
            return Err("janela sem HWND".into());
        };
        let windows: Result<Vec<_>, _> = (0..SLOTS).map(|_| VideoWindow::new(h.hwnd.get())).collect();
        self.windows = windows.map_err(|code| format!("falha ao criar janela de vídeo ({code})"))?;
        let hwnds = self.windows.iter().map(|w| w.hwnd).collect();
        let ctx = ctx.clone();
        let (commands, events, done) = worker::spawn(self.api.clone(), hwnds, move || ctx.request_repaint());
        self.link = Some(Link { commands, events, done });
        Ok(())
    }

    fn send(&self, command: Command) {
        if let Some(link) = &self.link {
            let _ = link.commands.send(command);
        }
    }

    fn handle_events(&mut self) {
        let Some(link) = &self.link else { return };
        let events: Vec<Event> = link.events.try_iter().collect();
        for event in events {
            match event {
                Event::Connected { channels } => {
                    self.connecting = false;
                    self.message = self.remember().err();
                    self.password.clear();
                    self.channels = Some(channels);
                    self.streams.forget_failures();
                }
                Event::ConnectFailed(message) => {
                    self.connecting = false;
                    self.message = Some(message);
                }
                Event::Started { slot, channel, stream, engine } => {
                    self.set_status(slot, channel, stream, Status::Playing(engine));
                }
                Event::Failed { slot, channel, stream, message } => {
                    let shown = self.set_status(slot, channel, stream, Status::Failed(message, Instant::now()));
                    if shown && !self.lost {
                        // no automático, o próximo desenho já pede o outro stream
                        self.streams.failed(channel, stream);
                    }
                }
                Event::Disconnected => {
                    self.lost = true;
                    // numa queda todos param; isso não é defeito do stream
                    self.streams.forget_failures();
                    self.slots.iter_mut().flatten().for_each(|(_, _, status)| *status = Status::Connecting);
                }
                Event::Reconnected { channels } => {
                    self.lost = false;
                    if self.zoom.is_some_and(|z| z >= channels.len()) {
                        self.zoom = None;
                    }
                    self.channels = Some(channels);
                    self.streams.forget_failures();
                    // esquece os pedidos para que os quadros visíveis sejam reabertos
                    self.slots.iter_mut().for_each(|s| *s = None);
                }
                Event::ReconnectFailed(message) => {
                    self.channels = None;
                    self.lost = false;
                    self.connecting = false;
                    self.zoom = None;
                    self.page = 0;
                    for slot in 0..SLOTS {
                        self.slots[slot] = None;
                        self.place(slot, None);
                    }
                    self.message = Some(format!("Reconexão interrompida: {message}"));
                }
            }
        }
    }

    /// `false` = o quadro já não mostra esse canal e stream, e o evento é ignorado.
    fn set_status(&mut self, slot: usize, channel: usize, stream: Stream, status: Status) -> bool {
        match self.slots.get_mut(slot) {
            Some(Some((c, s, old))) if *c == channel && *s == stream => {
                *old = status;
                true
            }
            _ => false,
        }
    }

    fn credentials(&self) -> Result<Credentials, String> {
        let c = Credentials {
            host: self.host.trim().to_string(),
            port: self.port.trim().parse().map_err(|_| "Porta: use um número de 1 a 65535".to_string())?,
            user: self.user.trim().to_string(),
            password: self.password.clone(),
        };
        session::validate(&c)?;
        Ok(c)
    }

    /// Só depois do login aceito: senha errada não é guardada.
    fn remember(&self) -> Result<(), String> {
        let c = self.credentials()?;
        let config = Config { host: c.host, port: c.port, user: c.user };
        store::save_config(&store::config_path(), &config)
            .map_err(|e| format!("Conectado, mas a configuração não foi salva: {e}"))?;
        store::save_password(&store::target(&config), &c.password)
            .map_err(|code| format!("Conectado, mas a senha não foi salva (erro {code})"))
    }

    fn login_screen(&mut self, ui: &mut egui::Ui) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("Entrar no NVR");
            let mut submit = false;
            ui.add_enabled_ui(!self.connecting, |ui| {
                egui::Grid::new("login").num_columns(2).show(ui, |ui| {
                    for (label, value, secret) in [
                        ("IP ou domínio", &mut self.host, false),
                        ("Porta", &mut self.port, false),
                        ("Usuário", &mut self.user, false),
                        ("Senha", &mut self.password, true),
                    ] {
                        let id = ui.label(label).id;
                        let field = ui.add(egui::TextEdit::singleline(value).password(secret)).labelled_by(id);
                        submit |= field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        ui.end_row();
                    }
                });
                submit |= ui.button("Entrar").clicked();
            });
            if self.connecting {
                ui.label("Conectando…");
            }
            if let Some(message) = &self.message {
                ui.colored_label(ui.visuals().error_fg_color, message);
            }
            // uma tentativa por clique: nada aqui repete o login sozinho
            if submit && !self.connecting {
                match self.credentials() {
                    Ok(c) => {
                        self.message = None;
                        self.connecting = true;
                        self.send(Command::Connect(c));
                    }
                    Err(message) => self.message = Some(message),
                }
            }
        });
    }

    fn toggle_zoom(&mut self, channel: usize) {
        self.zoom = if self.zoom == Some(channel) { None } else { Some(channel) };
    }

    fn side_panel(&mut self, ui: &mut egui::Ui, channels: &[String]) {
        egui::Panel::left("canais").show(ui, |ui| {
            ui.heading("Canais");
            ui.horizontal(|ui| {
                for grid in Grid::ALL {
                    if ui.selectable_label(self.grid == grid, grid.tiles().to_string()).clicked() {
                        self.grid = grid;
                        self.zoom = None;
                    }
                }
            });
            self.page = layout::clamp_page(self.page, channels.len(), self.grid);
            let pages = layout::page_count(channels.len(), self.grid);
            ui.add_enabled_ui(self.zoom.is_none(), |ui| {
                ui.horizontal(|ui| {
                    if ui.add_enabled(self.page > 0, egui::Button::new("‹ Anterior")).clicked() {
                        self.page -= 1;
                    }
                    ui.label(format!("{}/{pages}", self.page + 1));
                    if ui.add_enabled(self.page + 1 < pages, egui::Button::new("Próxima ›")).clicked() {
                        self.page += 1;
                    }
                });
            });
            if self.zoom.is_some() && ui.button("Voltar ao mosaico").clicked() {
                self.zoom = None;
            }
            if let Some(message) = &self.message {
                ui.colored_label(ui.visuals().error_fg_color, message);
            }
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (i, name) in channels.iter().enumerate() {
                    let item = ui.selectable_label(self.zoom == Some(i), name);
                    // duplo clique com o mouse, Enter pelo teclado
                    let enter = item.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if item.double_clicked() || enter {
                        self.toggle_zoom(i);
                    }
                }
            });
        });
    }

    fn mosaic(&mut self, ui: &mut egui::Ui, channels: &[String]) {
        egui::CentralPanel::default().show(ui, |ui| {
            if self.lost {
                ui.colored_label(ui.visuals().warn_fg_color, "Conexão perdida, reconectando…");
            }
            let area = ui.available_rect_before_wrap();
            let area = Area { x: area.left(), y: area.top(), w: area.width(), h: area.height() };
            let grid = if self.zoom.is_some() { Grid::One } else { self.grid };
            let cells = layout::cells(area, grid);
            let wanted = layout::wanted(channels.len(), self.grid, self.page, self.zoom);
            let ppp = ui.ctx().pixels_per_point();

            for slot in 0..SLOTS {
                let cell = cells.get(slot).map(|c| {
                    egui::Rect::from_min_size(egui::pos2(c.x, c.y), egui::vec2(c.w, c.h)).shrink(2.0)
                });
                // posiciona antes de pedir o stream, para o decodificador nascer no tamanho certo
                let video = cell.zip(wanted[slot]).map(|(cell, _)| {
                    let v = Area {
                        x: cell.left(),
                        y: cell.top() + CAPTION,
                        w: cell.width(),
                        h: (cell.height() - CAPTION).max(1.0),
                    };
                    layout::to_pixels(v, ppp)
                });
                self.place(slot, video);
                self.request(slot, wanted[slot]);
                if let Some((_, _, Status::Failed(_, at))) = &self.slots[slot]
                    && !self.lost
                {
                    // sem isso nada redesenha, e o quadro nunca seria tentado de novo
                    ui.ctx().request_repaint_after(RETRY_TILE.saturating_sub(at.elapsed()));
                }

                let Some(cell) = cell else { continue };
                ui.painter().rect_filled(cell, 0.0, ui.visuals().extreme_bg_color);
                if let Some((channel, stream, status)) = &self.slots[slot] {
                    let choice = match (self.streams.mode(*channel), stream) {
                        (Mode::Auto, Stream::Main) => "Auto: principal",
                        (Mode::Auto, Stream::Sub) => "Auto: extra",
                        (Mode::Main, _) => "Principal",
                        (Mode::Sub, _) => "Extra",
                    };
                    let state = match status {
                        Status::Connecting => "Conectando…",
                        Status::Playing(Engine::Hardware) => "GPU",
                        Status::Playing(Engine::Software) => "CPU",
                        Status::Failed(message, _) => message,
                    };
                    let caption = egui::Rect::from_min_size(cell.min, egui::vec2(cell.width(), CAPTION));
                    let (name_area, switch_area) = caption.split_left_right_at_x(caption.right() - SWITCH);
                    ui.painter_at(name_area).text(
                        caption.left_center() + egui::vec2(4.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        format!("{} — {state}", channels[*channel]),
                        egui::FontId::proportional(13.0),
                        ui.visuals().text_color(),
                    );
                    let channel = *channel;
                    // a janela de vídeo deixa o mouse passar, então o clique chega aqui
                    if ui.interact(cell, ui.scope_id().with(slot), egui::Sense::click()).double_clicked() {
                        self.toggle_zoom(channel);
                        ui.ctx().request_repaint();
                    }
                    // depois do quadro, para o clique ser do botão; fica na legenda porque
                    // um menu suspenso ficaria escondido atrás da janela de vídeo
                    let button = egui::Button::new(egui::RichText::new(choice).size(12.0)).small();
                    if ui.put(switch_area, button).on_hover_text("Trocar: Auto, Principal, Extra").clicked() {
                        self.streams.cycle(channel);
                        if let Err(e) = store::save_modes(&store::modes_path(), &self.streams.modes) {
                            self.message = Some(format!("A escolha de stream não foi salva: {e}"));
                        }
                        ui.ctx().request_repaint();
                    }
                }
            }
        });
    }

    fn place(&mut self, slot: usize, rect: Option<(i32, i32, i32, i32)>) {
        if self.placed[slot] == rect {
            return;
        }
        match rect {
            Some((x, y, w, h)) => self.windows[slot].place(x, y, w, h),
            None => self.windows[slot].hide(),
        }
        self.placed[slot] = rect;
    }

    /// Manda Start/Stop só quando o que o quadro deve mostrar muda, ou para tentar de novo.
    fn request(&mut self, slot: usize, preferred: Option<(usize, Stream)>) {
        let current = self.slots[slot].as_ref().map(|(channel, stream, _)| (*channel, *stream));
        let failed_for = match &self.slots[slot] {
            // durante uma queda, quem reabre os quadros é o Reconnected
            Some((_, _, Status::Failed(_, at))) if !self.lost => Some(at.elapsed()),
            _ => None,
        };
        // falhou e já esperou: recomeça pelo stream preferido
        if let Some((channel, _)) = preferred
            && current.is_some_and(|c| c.0 == channel)
            && failed_for.is_some_and(|d| d >= RETRY_TILE)
        {
            self.streams.retry(channel);
        }
        let wanted = preferred.map(|(channel, stream)| (channel, self.streams.pick(channel, stream)));
        if !needs_start(current, wanted, failed_for) {
            return;
        }
        match wanted {
            Some((channel, stream)) => {
                self.send(Command::Start { slot, channel, stream });
                self.slots[slot] = Some((channel, stream, Status::Connecting));
            }
            None => {
                self.send(Command::Stop { slot });
                self.slots[slot] = None;
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.link.is_none() {
            if let Err(message) = self.start_link(ui.ctx(), frame) {
                egui::CentralPanel::default().show(ui, |ui| ui.label(message));
                return;
            }
        }
        self.handle_events();
        match self.channels.take() {
            None => self.login_screen(ui),
            Some(channels) => {
                self.side_panel(ui, &channels);
                self.mosaic(ui, &channels);
                self.channels = Some(channels);
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.send(Command::Shutdown);
        if let Some(link) = &self.link {
            // ao parar, a dhplay.dll manda mensagens às janelas de vídeo: é preciso atendê-las
            video_window::wait_servicing_messages(&link.done, Duration::from_secs(3));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_tile_is_tried_again_after_a_while() {
        let a = Some((0, Stream::Sub));
        let b = Some((1, Stream::Sub));
        let s = Duration::from_secs;
        assert!(needs_start(None, a, None));
        assert!(needs_start(a, b, None));
        assert!(needs_start(a, None, None));
        assert!(!needs_start(a, a, None)); // tocando
        assert!(!needs_start(a, a, Some(s(9))));
        assert!(needs_start(a, a, Some(s(10))));
        assert!(!needs_start(None, None, None));
    }
}
