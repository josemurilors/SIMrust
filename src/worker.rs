//! Thread das câmeras: login, players e reconexão.

use crate::audio::{self, Speaker};
use crate::nvr::{self, Credentials, Kind};
use crate::player::{Engine, Player, Report, Stream};
use crate::render::Gpu;
use crate::rtsp::{self, End};
use crate::video_window;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ptr::null;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};
use windows_sys::Win32::Graphics::Gdi::InvalidateRect;

const RETRY_EVERY: Duration = Duration::from_secs(10);
/// Depois do login, quanto o primeiro stream tem para ser recusado antes de abrirmos os demais.
const PROBE: Duration = Duration::from_secs(3);
/// Quantas câmeras são consultadas sobre som ao mesmo tempo (o NVR pode demorar a responder).
const SOUND_CHECKS: usize = 3;
/// Quanto tempo fora de foco até o vídeo parar: trocar de janela e voltar não reconecta.
const PAUSE_AFTER: Duration = Duration::from_secs(15);
/// G.711 das câmeras.
const SOUND_RATE: u32 = 8000;

pub enum Command {
    Connect(Credentials),
    /// `preview`: mostrar o extra no quadro até o principal chegar.
    Start { slot: usize, channel: usize, stream: Stream, preview: bool },
    Stop { slot: usize },
    /// Tocar o som deste canal; `None` desliga. Começa desligado.
    Listen(Option<usize>),
    /// Parar o vídeo quando a janela fica fora de foco (começa ligado).
    AutoPause(bool),
    Shutdown,
}

pub enum Event {
    Connected { channels: Vec<String> },
    ConnectFailed(String),
    Started { slot: usize, channel: usize, stream: Stream, engine: Engine },
    Failed { slot: usize, channel: usize, stream: Stream, message: String },
    /// O extra desta câmera não respondeu.
    NoSub { channel: usize },
    /// A câmera envia som: mostrar o botão.
    HasAudio { channel: usize },
    /// O vídeo parou porque a janela está fora de foco; volta sozinho.
    Paused,
    AudioFailed(String),
    Disconnected,
    Reconnected { channels: Vec<String> },
    /// A reconexão desistiu ou a senha deixou de valer: é preciso entrar de novo.
    ReconnectFailed(String),
}

/// Só falha de rede é repetida: senha recusada nunca, para não bloquear a conta no NVR.
pub fn should_retry(kind: Kind) -> bool {
    kind == Kind::Network
}

/// Quando tentar o login de novo depois de uma queda.
#[derive(Default)]
struct Reconnect {
    next: Option<Instant>,
}

impl Reconnect {
    fn lost(&mut self, now: Instant) {
        self.next = Some(now + RETRY_EVERY);
    }

    fn due(&self, now: Instant) -> bool {
        self.next.is_some_and(|at| now >= at)
    }

    /// `false` = desistiu.
    fn failed(&mut self, kind: Kind, now: Instant) -> bool {
        self.next = should_retry(kind).then(|| now + RETRY_EVERY);
        self.next.is_some()
    }

    fn done(&mut self) {
        self.next = None;
    }
}

fn slot_of(command: &Command) -> Option<usize> {
    match command {
        Command::Start { slot, .. } | Command::Stop { slot } => Some(*slot),
        _ => None,
    }
}

/// Se os pedidos se acumularam enquanto a thread estava ocupada, só o último de cada quadro interessa.
fn coalesce(pending: &mut VecDeque<Command>) {
    for command in std::mem::take(pending) {
        match &command {
            Command::Shutdown => {
                pending.clear();
                pending.push_back(command);
                return;
            }
            Command::Connect(_) => pending.retain(|c| slot_of(c).is_none() && !matches!(c, Command::Listen(_))),
            Command::Listen(_) => pending.retain(|c| !matches!(c, Command::Listen(_))),
            Command::AutoPause(_) => pending.retain(|c| !matches!(c, Command::AutoPause(_))),
            Command::Start { .. } | Command::Stop { .. } => {
                let slot = slot_of(&command);
                pending.retain(|c| slot_of(c) != slot);
            }
        }
        pending.push_back(command);
    }
}

/// Devolve o canal de comandos, o de eventos e um aviso de que a thread terminou.
pub fn spawn(
    windows: Vec<isize>,
    wake: impl Fn() + Send + Sync + 'static,
) -> (Sender<Command>, Receiver<Event>, Receiver<()>) {
    let first = windows.first().copied().unwrap_or(0);
    spawn_watching(windows, wake, move || video_window::away(first), PAUSE_AFTER)
}

fn spawn_watching(
    windows: Vec<isize>,
    wake: impl Fn() + Send + Sync + 'static,
    away: impl Fn() -> bool + Send + 'static,
    pause_after: Duration,
) -> (Sender<Command>, Receiver<Event>, Receiver<()>) {
    let (command_tx, command_rx) = channel();
    let (event_tx, event_rx) = channel();
    let (done_tx, done_rx) = channel();
    std::thread::spawn(move || {
        let emit = |event| {
            let _ = event_tx.send(event);
            wake();
        };
        run(windows, command_rx, emit, away, pause_after);
        let _ = done_tx.send(());
    });
    (command_tx, event_rx, done_rx)
}

struct Tile {
    _player: Player,
    channel: usize,
    stream: Stream,
    /// Distingue o aviso deste player do de um anterior no mesmo quadro.
    id: u64,
    /// O pedido pediu o extra enquanto carrega (para refazê-lo depois de uma pausa).
    with_preview: bool,
    /// O extra desenhando na mesma janela enquanto o principal não chega.
    preview: Option<(Player, u64)>,
    preview_due: bool,
}

/// Há quanto tempo a janela está fora de foco.
#[derive(Default)]
struct Idle {
    since: Option<Instant>,
}

impl Idle {
    /// `true` = pausar.
    fn update(&mut self, away: bool, now: Instant, after: Duration) -> bool {
        if !away {
            self.since = None;
            return false;
        }
        now.duration_since(*self.since.get_or_insert(now)) >= after
    }
}

enum Sound {
    Checked(usize, Result<bool, End>),
    Stopped(u64, End),
}

/// Quais câmeras têm som, e a que está tocando.
struct Audio {
    reports: (Sender<Sound>, Receiver<Sound>),
    /// Já consultadas neste login.
    known: HashSet<usize>,
    queue: VecDeque<usize>,
    checks: Vec<(usize, tokio::task::JoinHandle<()>)>,
    playing: Option<(u64, tokio::task::JoinHandle<()>)>,
}

impl Audio {
    fn stop(&mut self) {
        if let Some((_, task)) = self.playing.take() {
            task.abort();
        }
    }

    fn cancel(&mut self) {
        self.stop();
        self.checks.drain(..).for_each(|(_, task)| task.abort());
        self.queue.clear();
    }
}

struct Session {
    credentials: Arc<Credentials>,
    channels: usize,
}

struct Worker<E> {
    windows: Vec<isize>,
    emit: E,
    runtime: tokio::runtime::Runtime,
    gpu: Option<Arc<Gpu>>,
    session: Option<Session>,
    reconnect: Reconnect,
    tiles: HashMap<usize, Tile>,
    reports: (Sender<(usize, u64, Report)>, Receiver<(usize, u64, Report)>),
    next_id: u64,
    /// Um stream já passou pelo login: os demais podem abrir sem esperar.
    trusted: bool,
    probe: Option<Instant>,
    /// Pedidos segurados até o primeiro stream não ser recusado.
    waiting: Vec<(usize, usize, Stream, bool)>,
    checked: Option<Instant>,
    audio: Audio,
    /// Parado por falta de foco: os pedidos ficam em `waiting`.
    paused: bool,
}

impl<E: Fn(Event)> Worker<E> {
    /// Fecha todos os streams e apaga os quadros.
    fn close_all(&mut self) {
        self.tiles.clear();
        self.waiting.clear();
        self.audio.cancel();
        self.windows.iter().for_each(|&hwnd| clear(hwnd));
        self.trusted = false;
        self.probe = None;
    }

    fn close(&mut self, slot: usize) {
        self.tiles.remove(&slot);
        self.waiting.retain(|w| w.0 != slot);
        if let Some(&hwnd) = self.windows.get(slot) {
            clear(hwnd);
        }
    }

    fn connect(&mut self, credentials: Credentials) {
        self.close_all();
        self.audio.known.clear();
        self.session = None;
        self.reconnect.done();
        match nvr::login(&credentials) {
            Ok(names) => {
                self.session = Some(Session { credentials: Arc::new(credentials), channels: names.len() });
                (self.emit)(Event::Connected { channels: names });
            }
            Err(error) => (self.emit)(Event::ConnectFailed(error.message)),
        }
    }

    /// A senha deixou de valer: para tudo e não a usa de novo.
    fn give_up(&mut self, message: String) {
        self.close_all();
        self.session = None;
        self.reconnect.done();
        (self.emit)(Event::ReconnectFailed(message));
    }

    fn start(&mut self, slot: usize, channel: usize, stream: Stream, preview: bool) {
        self.close(slot);
        let failed = |message: &str| Event::Failed { slot, channel, stream, message: message.into() };
        let Some(session) = &self.session else { return (self.emit)(failed("sem conexão")) };
        let Some(&hwnd) = self.windows.get(slot) else { return (self.emit)(failed("quadro inexistente")) };
        if channel >= session.channels {
            return (self.emit)(failed("canal inexistente"));
        }
        if !self.audio.known.contains(&channel)
            && !self.audio.queue.contains(&channel)
            && !self.audio.checks.iter().any(|c| c.0 == channel)
        {
            self.audio.queue.push_back(channel);
        }
        if self.paused || (!self.trusted && self.probe.is_some()) {
            return self.waiting.push((slot, channel, stream, preview));
        }
        if self.gpu.as_ref().is_none_or(|g| g.lost()) {
            match Gpu::new() {
                Ok(gpu) => self.gpu = Some(Arc::new(gpu)),
                Err(message) => return (self.emit)(failed(&message)),
            }
        }
        let Some((player, id)) = self.open(slot, channel, stream, hwnd) else { return };
        self.tiles.insert(slot, Tile { _player: player, channel, stream, id, with_preview: preview, preview: None, preview_due: preview });
        if self.trusted {
            self.add_previews();
        } else {
            self.probe = Some(Instant::now());
        }
    }

    fn open(&mut self, slot: usize, channel: usize, stream: Stream, hwnd: isize) -> Option<(Player, u64)> {
        let (session, gpu) = (self.session.as_ref()?, self.gpu.clone()?);
        self.next_id += 1;
        let (id, reports) = (self.next_id, self.reports.0.clone());
        let player = Player::start(
            self.runtime.handle(),
            gpu,
            session.credentials.clone(),
            channel,
            stream,
            hwnd,
            move |report| {
                let _ = reports.send((slot, id, report));
            },
        );
        Some((player, id))
    }

    /// Só depois do primeiro stream: antes disso há uma única tentativa com a senha.
    fn add_previews(&mut self) {
        let due: Vec<(usize, usize)> = self
            .tiles
            .iter_mut()
            .filter_map(|(&slot, tile)| std::mem::take(&mut tile.preview_due).then_some((slot, tile.channel)))
            .collect();
        for (slot, channel) in due {
            let Some(&hwnd) = self.windows.get(slot) else { continue };
            let preview = self.open(slot, channel, Stream::Sub, hwnd);
            if let Some(tile) = self.tiles.get_mut(&slot) {
                tile.preview = preview;
            }
        }
    }

    fn trust(&mut self) {
        self.trusted = true;
        self.add_previews();
        for (slot, channel, stream, preview) in std::mem::take(&mut self.waiting) {
            self.start(slot, channel, stream, preview);
        }
    }

    /// Para o vídeo e guarda o que estava aberto; o som continua. Ao voltar, a senha passa de
    /// novo por um único stream antes dos demais.
    fn set_paused(&mut self, paused: bool) {
        if paused == self.paused {
            return;
        }
        self.paused = paused;
        if paused {
            for (slot, tile) in std::mem::take(&mut self.tiles) {
                self.waiting.push((slot, tile.channel, tile.stream, tile.with_preview));
                if let Some(&hwnd) = self.windows.get(slot) {
                    clear(hwnd);
                }
            }
            self.trusted = false;
            self.probe = None;
            (self.emit)(Event::Paused);
        } else {
            let mut waiting = std::mem::take(&mut self.waiting);
            waiting.sort_by_key(|w| w.0);
            for (slot, channel, stream, preview) in waiting {
                self.start(slot, channel, stream, preview);
            }
        }
    }

    fn listen(&mut self, channel: Option<usize>) {
        self.audio.stop();
        let (Some(channel), Some(session)) = (channel, &self.session) else { return };
        self.next_id += 1;
        let (id, reports, credentials) = (self.next_id, self.audio.reports.0.clone(), session.credentials.clone());
        let task = self.runtime.spawn(async move {
            let failed = reports.clone();
            let mut speaker: Option<Speaker> = None;
            let mut broken = false;
            let mut play = move |law, data: &[u8]| {
                if broken {
                    return;
                }
                let samples = data.iter().map(|&b| audio::sample(law, b)).collect();
                let result = match &mut speaker {
                    Some(speaker) => speaker.play(samples),
                    None => Speaker::new(SOUND_RATE).and_then(|new| speaker.insert(new).play(samples)),
                };
                if let Err(message) = result {
                    broken = true;
                    let _ = failed.send(Sound::Stopped(id, End::Unsupported(message)));
                }
            };
            let end = rtsp::listen(&credentials, channel, &mut play).await;
            let _ = reports.send(Sound::Stopped(id, end));
        });
        self.audio.playing = Some((id, task));
    }

    /// Recebe as respostas sobre som e faz as próximas consultas.
    fn sound(&mut self) {
        while let Ok(report) = self.audio.reports.1.try_recv() {
            match report {
                Sound::Checked(_, Err(End::Refused)) => return self.give_up("Usuário ou senha recusados".into()),
                Sound::Checked(channel, result) => {
                    // resposta de uma consulta cancelada é ignorada
                    let Some(at) = self.audio.checks.iter().position(|c| c.0 == channel) else { continue };
                    self.audio.checks.remove(at);
                    self.audio.known.insert(channel);
                    if result == Ok(true) {
                        (self.emit)(Event::HasAudio { channel });
                    }
                }
                Sound::Stopped(id, end) => {
                    if self.audio.playing.as_ref().is_none_or(|p| p.0 != id) {
                        continue;
                    }
                    self.audio.stop();
                    let message = match end {
                        End::Refused => return self.give_up("Usuário ou senha recusados".into()),
                        End::NoAnswer => "sem resposta".to_string(),
                        End::Network(message) | End::Unsupported(message) => message,
                    };
                    (self.emit)(Event::AudioFailed(message));
                }
            }
        }
        // só depois do primeiro stream aceito: antes disso há uma única tentativa com a senha
        let Some(session) = self.session.as_ref().filter(|_| self.trusted) else { return };
        while self.audio.checks.len() < SOUND_CHECKS {
            let Some(channel) = self.audio.queue.pop_front() else { break };
            let (reports, credentials) = (self.audio.reports.0.clone(), session.credentials.clone());
            let task = self.runtime.spawn(async move {
                let result = rtsp::has_audio(&credentials, channel).await;
                let _ = reports.send(Sound::Checked(channel, result));
            });
            self.audio.checks.push((channel, task));
        }
    }

    /// Aviso do extra mostrado enquanto o principal não chega: não muda o estado do quadro.
    fn preview_report(&mut self, slot: usize, report: Report) {
        let Some(tile) = self.tiles.get_mut(&slot) else { return };
        let channel = tile.channel;
        match report {
            Report::Playing(_) => {}
            Report::Ended(End::Refused) => return self.give_up("Usuário ou senha recusados".into()),
            Report::Ended(end) => {
                tile.preview = None; // sem apagar a janela: o principal pode estar chegando
                if end == End::NoAnswer {
                    (self.emit)(Event::NoSub { channel });
                }
            }
        }
        self.trust();
    }

    fn report(&mut self, slot: usize, id: u64, report: Report) {
        if self.tiles.get(&slot).is_some_and(|t| t.preview.as_ref().is_some_and(|p| p.1 == id)) {
            return self.preview_report(slot, report);
        }
        let Some(tile) = self.tiles.get_mut(&slot).filter(|t| t.id == id) else { return };
        if matches!(report, Report::Playing(_)) {
            // o principal assumiu a janela
            tile.preview = None;
            tile.preview_due = false;
        }
        let (channel, stream) = (tile.channel, tile.stream);
        let message = match report {
            Report::Playing(engine) => {
                (self.emit)(Event::Started { slot, channel, stream, engine });
                return self.trust();
            }
            Report::Ended(End::Refused) => return self.give_up("Usuário ou senha recusados".into()),
            Report::Ended(End::NoAnswer) => {
                if stream == Stream::Sub {
                    (self.emit)(Event::NoSub { channel });
                }
                "sem imagem".to_string()
            }
            Report::Ended(End::Unsupported(message)) => message,
            Report::Ended(End::Network(message)) => {
                if self.check_network() {
                    return;
                }
                message
            }
        };
        self.close(slot);
        (self.emit)(Event::Failed { slot, channel, stream, message });
        self.trust();
    }

    /// Um stream caiu: o NVR ainda responde? `true` se a queda foi tratada aqui.
    fn check_network(&mut self) -> bool {
        let Some(session) = &self.session else { return true };
        // shortcut: no máximo uma conferência a cada 10 s, mesmo com muitos quadros caindo juntos
        if self.checked.is_some_and(|at| at.elapsed() < RETRY_EVERY) {
            return false;
        }
        self.checked = Some(Instant::now());
        match nvr::login(&session.credentials) {
            Ok(_) => false,
            Err(error) if error.kind == Kind::Refused => {
                self.give_up(error.message);
                true
            }
            Err(_) => {
                self.close_all();
                self.reconnect.lost(Instant::now());
                (self.emit)(Event::Disconnected);
                true
            }
        }
    }

    fn try_reconnect(&mut self) {
        let Some(session) = &self.session else { return self.reconnect.done() };
        match nvr::login(&session.credentials) {
            Ok(names) => {
                self.reconnect.done();
                self.checked = None;
                if let Some(session) = &mut self.session {
                    session.channels = names.len();
                }
                (self.emit)(Event::Reconnected { channels: names });
            }
            Err(error) => {
                if !self.reconnect.failed(error.kind, Instant::now()) {
                    self.give_up(error.message);
                }
            }
        }
    }
}

fn run(
    windows: Vec<isize>,
    commands: Receiver<Command>,
    emit: impl Fn(Event),
    away: impl Fn() -> bool,
    pause_after: Duration,
) {
    let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => return emit(Event::ConnectFailed(format!("falha ao iniciar a rede: {e}"))),
    };
    let mut worker = Worker {
        windows,
        emit,
        runtime,
        gpu: None,
        session: None,
        reconnect: Reconnect::default(),
        tiles: HashMap::new(),
        reports: channel(),
        next_id: 0,
        trusted: false,
        probe: None,
        waiting: Vec::new(),
        checked: None,
        audio: Audio {
            reports: channel(),
            known: HashSet::new(),
            queue: VecDeque::new(),
            checks: Vec::new(),
            playing: None,
        },
        paused: false,
    };
    let mut auto_pause = true;
    let mut idle = Idle::default();
    let mut pending = VecDeque::new();

    loop {
        if pending.is_empty() {
            match commands.recv_timeout(Duration::from_millis(100)) {
                Ok(command) => pending.push_back(command),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        pending.extend(commands.try_iter());
        coalesce(&mut pending);

        match pending.pop_front() {
            Some(Command::Connect(credentials)) => worker.connect(credentials),
            Some(Command::Start { slot, channel, stream, preview }) => worker.start(slot, channel, stream, preview),
            Some(Command::Stop { slot }) => worker.close(slot),
            Some(Command::Listen(channel)) => worker.listen(channel),
            Some(Command::AutoPause(on)) => auto_pause = on,
            Some(Command::Shutdown) => break,
            None => {}
        }

        while let Ok((slot, id, report)) = worker.reports.1.try_recv() {
            worker.report(slot, id, report);
        }
        let pause = idle.update(auto_pause && away(), Instant::now(), pause_after);
        worker.set_paused(pause);
        worker.sound();
        if !worker.trusted && worker.probe.is_some_and(|at| at.elapsed() >= PROBE) {
            worker.trust();
        }
        if worker.reconnect.due(Instant::now()) {
            worker.try_reconnect();
        }
    }

    worker.close_all();
    worker.runtime.shutdown_timeout(Duration::from_millis(500));
}

/// Apaga o último quadro, para a imagem de uma câmera não ficar sob o nome de outra.
fn clear(hwnd: isize) {
    unsafe { InvalidateRect(hwnd as _, null(), 1) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nvr::fake as web;
    use crate::rtsp::fake as nvr_rtsp;

    fn credentials(web_port: u16, rtsp_port: u16) -> Credentials {
        Credentials { host: "127.0.0.1".into(), rtsp_port, web_port, user: "teste".into(), password: "senha falsa".into() }
    }

    fn accepting_web() -> u16 {
        let names = "table.ChannelTitle[0].Name=A\r\ntable.ChannelTitle[1].Name=B\r\n";
        web::web(vec![web::challenge(), web::reply("200 OK", "", names)]).0
    }

    fn connected(rtsp_port: u16) -> (Sender<Command>, Receiver<Event>, Receiver<()>) {
        let (tx, rx, done) = spawn(vec![0, 0], || {});
        tx.send(Command::Connect(credentials(accepting_web(), rtsp_port))).unwrap();
        assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(Event::Connected { .. })));
        (tx, rx, done)
    }

    #[test]
    fn reconnect_never_repeats_a_rejected_login() {
        let t = Instant::now();
        let s = Duration::from_secs;
        let mut r = Reconnect::default();
        assert!(!r.due(t));
        r.lost(t);
        assert!(!r.due(t) && r.due(t + s(10)));
        assert!(r.failed(Kind::Network, t + s(10))); // sem rede: continua tentando
        assert!(!r.due(t + s(19)) && r.due(t + s(20)));
        assert!(!r.failed(Kind::Refused, t + s(20))); // senha recusada: para de vez
        assert!(!r.due(t + s(600)));
        assert!(should_retry(Kind::Network) && !should_retry(Kind::Refused) && !should_retry(Kind::Other));
    }

    #[test]
    fn only_the_latest_order_for_each_slot_is_kept() {
        let start = |slot, channel| Command::Start { slot, channel, stream: Stream::Sub, preview: false };
        let mut q: VecDeque<Command> =
            [start(0, 1), start(1, 2), start(0, 3), Command::Stop { slot: 1 }].into_iter().collect();
        coalesce(&mut q);
        assert!(matches!(q[0], Command::Start { slot: 0, channel: 3, .. }));
        assert!(matches!(q[1], Command::Stop { slot: 1 }));
        assert_eq!(q.len(), 2);

        q.push_back(Command::Shutdown);
        coalesce(&mut q);
        assert!(q.len() == 1 && matches!(q[0], Command::Shutdown));
    }

    #[test]
    fn start_without_login_fails_instead_of_connecting() {
        let (tx, rx, done) = spawn(vec![0], || {});
        tx.send(Command::Start { slot: 0, channel: 0, stream: Stream::Sub, preview: false }).unwrap();
        assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(Event::Failed { slot: 0, .. })));
        tx.send(Command::Start { slot: 9, channel: 0, stream: Stream::Sub, preview: false }).unwrap();
        assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(Event::Failed { slot: 9, .. })));
        tx.send(Command::Shutdown).unwrap();
        done.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn a_refused_stream_stops_everything() {
        let (rtsp_port, requests) = nvr_rtsp::rtsp(nvr_rtsp::Mode::Refuses);
        let (tx, rx, done) = connected(rtsp_port);
        for slot in 0..2 {
            tx.send(Command::Start { slot, channel: slot, stream: Stream::Sub, preview: false }).unwrap();
        }
        assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(Event::ReconnectFailed(_))));
        std::thread::sleep(Duration::from_secs(4)); // passa do prazo que segura o segundo quadro
        assert_eq!(nvr_rtsp::authenticated(&requests), 1);
        tx.send(Command::Shutdown).unwrap();
        done.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn stopping_while_still_connecting_returns_at_once() {
        let (rtsp_port, _) = nvr_rtsp::rtsp(nvr_rtsp::Mode::Silent);
        let (tx, _rx, done) = connected(rtsp_port);
        tx.send(Command::Start { slot: 0, channel: 0, stream: Stream::Main, preview: false }).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let start = Instant::now();
        tx.send(Command::Stop { slot: 0 }).unwrap();
        tx.send(Command::Shutdown).unwrap();
        done.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    /// Janelas ocultas de verdade, para o desenho funcionar.
    fn hidden_windows() -> Vec<isize> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_POPUP};
        let class: Vec<u16> = "STATIC ".encode_utf16().collect();
        let none = std::ptr::null_mut();
        (0..2)
            .map(|_| unsafe { CreateWindowExW(0, class.as_ptr(), null(), WS_POPUP, 0, 0, 320, 240, none, none, none, null()) } as isize)
            .collect()
    }

    /// Espera um evento atendendo as mensagens que quem desenha manda às janelas.
    fn wait_for(rx: &Receiver<Event>, secs: u64, mut found: impl FnMut(&Event) -> bool) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(secs) {
            let mut message: MSG = unsafe { std::mem::zeroed() };
            unsafe { PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE) };
            if rx.recv_timeout(Duration::from_millis(10)).is_ok_and(|e| found(&e)) {
                return true;
            }
        }
        false
    }

    #[test]
    fn the_sub_stream_shows_while_the_main_loads_and_is_closed_after() {
        let (rtsp_port, requests) = nvr_rtsp::rtsp(nvr_rtsp::Mode::MainLate);
        let (tx, rx, done) = spawn(hidden_windows(), || {});
        tx.send(Command::Connect(credentials(accepting_web(), rtsp_port))).unwrap();
        assert!(wait_for(&rx, 5, |e| matches!(e, Event::Connected { .. })));
        // um primeiro stream já aceito, para o seguinte abrir os dois de uma vez
        tx.send(Command::Start { slot: 1, channel: 1, stream: Stream::Sub, preview: false }).unwrap();
        assert!(wait_for(&rx, 5, |e| matches!(e, Event::Started { slot: 1, .. })));
        tx.send(Command::Start { slot: 0, channel: 0, stream: Stream::Main, preview: true }).unwrap();
        assert!(wait_for(&rx, 5, |e| matches!(e, Event::Started { slot: 0, stream: Stream::Main, .. })));
        let seen = |what: &str| requests.lock().unwrap().iter().any(|r| r.contains(what));
        assert!(seen("channel=1&subtype=1"), "o extra não foi pedido");
        // a biblioteca só fecha a conexão depois de uns 5 s esperando a resposta ao TEARDOWN, que o falso não lê
        let since = Instant::now();
        while !seen("FECHOU extra=true") {
            assert!(since.elapsed() < Duration::from_secs(15), "o extra continuou aberto");
            std::thread::sleep(Duration::from_millis(50));
        }
        tx.send(Command::Shutdown).unwrap();
        assert!(crate::video_window::wait_servicing_messages(&done, Duration::from_secs(5)));
    }

    #[test]
    fn the_sound_is_found_and_played_only_when_asked() {
        let (rtsp_port, requests) = nvr_rtsp::rtsp(nvr_rtsp::Mode::Audio);
        let (tx, rx, done) = spawn(hidden_windows(), || {});
        tx.send(Command::Connect(credentials(accepting_web(), rtsp_port))).unwrap();
        tx.send(Command::Start { slot: 0, channel: 0, stream: Stream::Sub, preview: false }).unwrap();
        assert!(wait_for(&rx, 10, |e| matches!(e, Event::HasAudio { channel: 0 })));
        let asked = || requests.lock().unwrap().iter().any(|r| r.starts_with("SETUP") && r.contains("trackID=1"));
        assert!(!asked(), "o som não pode começar sozinho");
        tx.send(Command::Listen(Some(0))).unwrap();
        let since = Instant::now();
        while !asked() {
            assert!(since.elapsed() < Duration::from_secs(5), "o som não foi pedido");
            std::thread::sleep(Duration::from_millis(50));
        }
        tx.send(Command::Listen(None)).unwrap();
        tx.send(Command::Shutdown).unwrap();
        assert!(crate::video_window::wait_servicing_messages(&done, Duration::from_secs(5)));
    }

    #[test]
    fn out_of_focus_pauses_only_after_a_while() {
        let t = Instant::now();
        let s = Duration::from_secs;
        let mut idle = Idle::default();
        assert!(!idle.update(true, t, s(15)));
        assert!(!idle.update(true, t + s(14), s(15)));
        assert!(idle.update(true, t + s(15), s(15)));
        assert!(!idle.update(false, t + s(16), s(15))); // voltou: retoma na hora
        assert!(!idle.update(true, t + s(17), s(15))); // e a contagem recomeça
    }

    #[test]
    fn video_stops_while_away_and_comes_back() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (rtsp_port, requests) = nvr_rtsp::rtsp(nvr_rtsp::Mode::Plays);
        let away = Arc::new(AtomicBool::new(false));
        let seen = away.clone();
        let (tx, rx, done) =
            spawn_watching(hidden_windows(), || {}, move || seen.load(Ordering::Relaxed), Duration::from_millis(300));
        tx.send(Command::Connect(credentials(accepting_web(), rtsp_port))).unwrap();
        tx.send(Command::Start { slot: 0, channel: 0, stream: Stream::Sub, preview: false }).unwrap();
        assert!(wait_for(&rx, 10, |e| matches!(e, Event::Started { slot: 0, .. })));
        away.store(true, Ordering::Relaxed);
        assert!(wait_for(&rx, 5, |e| matches!(e, Event::Paused)));
        let closed = || requests.lock().unwrap().iter().any(|r| r.starts_with("FECHOU"));
        let since = Instant::now();
        while !closed() {
            assert!(since.elapsed() < Duration::from_secs(15), "o stream continuou aberto");
            std::thread::sleep(Duration::from_millis(50));
        }
        // desligar a pausa traz o vídeo de volta mesmo fora de foco
        tx.send(Command::AutoPause(false)).unwrap();
        assert!(wait_for(&rx, 10, |e| matches!(e, Event::Started { slot: 0, .. })));
        tx.send(Command::Shutdown).unwrap();
        assert!(crate::video_window::wait_servicing_messages(&done, Duration::from_secs(5)));
    }

    #[test]
    fn a_sub_stream_that_does_not_answer_is_reported() {
        let (rtsp_port, _) = nvr_rtsp::rtsp(nvr_rtsp::Mode::Silent);
        let (tx, rx, done) = connected(rtsp_port);
        tx.send(Command::Start { slot: 0, channel: 1, stream: Stream::Sub, preview: false }).unwrap();
        assert!(wait_for(&rx, 20, |e| matches!(e, Event::NoSub { channel: 1 })));
        tx.send(Command::Shutdown).unwrap();
        done.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}
