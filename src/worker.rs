//! Única thread que fala com o SDK: login e players.

use crate::player::{Engine, Player, Stream};
use crate::sdk::*;
use crate::session::{self, Credentials, Session};
use std::collections::{HashMap, VecDeque};
use std::ptr::null;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};
use windows_sys::Win32::Graphics::Gdi::InvalidateRect;

const RETRY_EVERY: Duration = Duration::from_secs(10);
const STALL_AFTER: Duration = Duration::from_secs(10);

pub enum Command {
    Connect(Credentials),
    Start { slot: usize, channel: usize, stream: Stream },
    Stop { slot: usize },
    Shutdown,
}

pub enum Event {
    Connected { channels: Vec<String> },
    ConnectFailed(String),
    Started { slot: usize, channel: usize, stream: Stream, engine: Engine },
    Failed { slot: usize, channel: usize, stream: Stream, message: String },
    Disconnected,
    Reconnected { channels: Vec<String> },
    /// A reconexão desistiu: é preciso entrar de novo.
    ReconnectFailed(String),
}

pub fn engines_to_try() -> [(Engine, i32, i32); 2] {
    [
        (Engine::Hardware, DECODE_HW_D3D11, RENDER_D3D11),
        (Engine::Software, DECODE_SW, RENDER_NOTSET),
    ]
}

/// Só falha de rede é repetida: senha recusada nunca, para não bloquear a conta no NVR.
pub fn should_retry(error: i32) -> bool {
    matches!(error, 3 | 9)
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
    fn failed(&mut self, error: i32, now: Instant) -> bool {
        self.next = should_retry(error).then(|| now + RETRY_EVERY);
        self.next.is_some()
    }

    fn done(&mut self) {
        self.next = None;
    }
}

/// Um stream está parado quando o contador de dados não muda por `STALL_AFTER`.
struct Watch {
    count: u32,
    since: Instant,
}

impl Watch {
    fn new(count: u32, now: Instant) -> Self {
        Watch { count, since: now }
    }

    fn stalled(&mut self, count: u32, now: Instant) -> bool {
        if count != self.count {
            *self = Watch::new(count, now);
        }
        now.duration_since(self.since) >= STALL_AFTER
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
            Command::Connect(_) => pending.retain(|c| slot_of(c).is_none()),
            Command::Start { .. } | Command::Stop { .. } => {
                let slot = slot_of(&command);
                pending.retain(|c| slot_of(c) != slot);
            }
        }
        pending.push_back(command);
    }
}

// A função chamada pelo SDK só marca a queda; a thread a lê.
static LOST: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_disconnect(_login: isize, _ip: *const u8, _port: i32, _user: usize) {
    LOST.store(true, Ordering::SeqCst);
}

/// Devolve o canal de comandos, o de eventos e um aviso de que a thread terminou.
pub fn spawn(
    api: Arc<Api>,
    windows: Vec<isize>,
    wake: impl Fn() + Send + Sync + 'static,
) -> (Sender<Command>, Receiver<Event>, Receiver<()>) {
    let (command_tx, command_rx) = channel();
    let (event_tx, event_rx) = channel();
    let (done_tx, done_rx) = channel();
    std::thread::spawn(move || {
        run(api, windows, command_rx, |event| {
            let _ = event_tx.send(event);
            wake();
        });
        let _ = done_tx.send(());
    });
    (command_tx, event_rx, done_rx)
}

fn run(api: Arc<Api>, windows: Vec<isize>, commands: Receiver<Command>, emit: impl Fn(Event)) {
    // sem CLIENT_SetAutoReconnect: o SDK repetiria uma senha já trocada até bloquear a conta
    unsafe { (api.CLIENT_InitEx)(on_disconnect, 0, null()) };
    let mut session: Option<Session> = None;
    // só na memória, para refazer o login depois de uma queda
    let mut credentials: Option<Credentials> = None;
    let mut reconnect = Reconnect::default();
    let mut players: HashMap<usize, (Player, usize, Stream, Watch)> = HashMap::new();
    let mut pending = VecDeque::new();

    loop {
        if pending.is_empty() {
            match commands.recv_timeout(Duration::from_millis(500)) {
                Ok(command) => pending.push_back(command),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        pending.extend(commands.try_iter());
        coalesce(&mut pending);

        match pending.pop_front() {
            Some(Command::Connect(new_credentials)) => {
                players.clear();
                session = None;
                credentials = None;
                reconnect.done();
                match session::login(api.clone(), &new_credentials) {
                    Ok(new) => {
                        LOST.store(false, Ordering::SeqCst);
                        emit(Event::Connected { channels: new.channels.clone() });
                        session = Some(new);
                        credentials = Some(new_credentials);
                    }
                    Err(error) => emit(Event::ConnectFailed(error.message)),
                }
            }
            Some(Command::Start { slot, channel, stream }) => {
                players.remove(&slot);
                clear(windows.get(slot));
                let result = match (&session, windows.get(slot)) {
                    (None, _) => Err("sem conexão".to_string()),
                    (_, None) => Err("quadro inexistente".to_string()),
                    (Some(s), _) if channel >= s.channels.len() => Err("canal inexistente".to_string()),
                    (Some(s), Some(&hwnd)) => Player::start(api.clone(), s.id, channel as i32, stream, hwnd),
                };
                match result {
                    Ok(player) => {
                        let engine = player.engine();
                        let watch = Watch::new(player.received(), Instant::now());
                        players.insert(slot, (player, channel, stream, watch));
                        emit(Event::Started { slot, channel, stream, engine });
                    }
                    Err(message) => emit(Event::Failed { slot, channel, stream, message }),
                }
            }
            Some(Command::Stop { slot }) => {
                players.remove(&slot);
                clear(windows.get(slot));
            }
            Some(Command::Shutdown) => break,
            None => {}
        }

        if LOST.swap(false, Ordering::SeqCst) && session.is_some() {
            players.keys().for_each(|&slot| clear(windows.get(slot)));
            players.clear();
            session = None;
            reconnect.lost(Instant::now());
            emit(Event::Disconnected);
        }

        if reconnect.due(Instant::now()) {
            match credentials.as_ref().map(|c| session::login(api.clone(), c)) {
                Some(Ok(new)) => {
                    LOST.store(false, Ordering::SeqCst);
                    reconnect.done();
                    emit(Event::Reconnected { channels: new.channels.clone() });
                    session = Some(new);
                }
                Some(Err(error)) => {
                    if !reconnect.failed(error.code, Instant::now()) {
                        credentials = None;
                        emit(Event::ReconnectFailed(error.message));
                    }
                }
                None => reconnect.done(),
            }
        }

        let now = Instant::now();
        let stalled: Vec<usize> = players
            .iter_mut()
            .filter_map(|(&slot, (player, _, _, watch))| watch.stalled(player.received(), now).then_some(slot))
            .collect();
        for slot in stalled {
            if let Some((_, channel, stream, _)) = players.remove(&slot) {
                clear(windows.get(slot));
                emit(Event::Failed { slot, channel, stream, message: "sem imagem".into() });
            }
        }
    }

    players.clear();
    drop(session);
    unsafe { (api.CLIENT_Cleanup)() };
}

/// Apaga o último quadro, para a imagem de uma câmera não ficar sob o nome de outra.
fn clear(window: Option<&isize>) {
    if let Some(&hwnd) = window {
        unsafe { InvalidateRect(hwnd as _, null(), 1) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::path::Path;
    use std::time::Instant;

    #[test]
    fn reconnect_never_repeats_a_rejected_login() {
        let t = Instant::now();
        let s = Duration::from_secs;
        let mut r = Reconnect::default();
        assert!(!r.due(t));
        r.lost(t);
        assert!(!r.due(t) && r.due(t + s(10)));
        assert!(r.failed(9, t + s(10))); // sem rede: continua tentando
        assert!(!r.due(t + s(19)) && r.due(t + s(20)));
        assert!(!r.failed(1, t + s(20))); // senha recusada: para de vez
        assert!(!r.due(t + s(600)));
        for code in [0, 1, 2, 4, 5, 42] {
            assert!(!should_retry(code), "{code}");
        }
        assert!(should_retry(3) && should_retry(9));
    }

    #[test]
    fn only_the_latest_order_for_each_slot_is_kept() {
        let start = |slot, channel| Command::Start { slot, channel, stream: Stream::Sub };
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
    fn a_stream_without_new_data_is_stalled() {
        let t = Instant::now();
        let s = Duration::from_secs;
        let mut w = Watch::new(0, t);
        assert!(!w.stalled(0, t + s(9)));
        assert!(!w.stalled(5, t + s(11))); // chegou dado
        assert!(!w.stalled(5, t + s(20)));
        assert!(w.stalled(5, t + s(21)));
    }

    #[test]
    fn hardware_is_tried_before_software() {
        assert!(engines_to_try() == [(Engine::Hardware, 5, 5), (Engine::Software, 1, 0)]);
    }

    #[test]
    fn start_without_login_fails_instead_of_calling_the_sdk() {
        let api = Arc::new(Api::load(Path::new(SDK_DIR)).unwrap());
        let (tx, rx, done) = spawn(api, vec![0], || {});
        tx.send(Command::Start { slot: 0, channel: 0, stream: Stream::Sub }).unwrap();
        assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(Event::Failed { slot: 0, .. })));
        tx.send(Command::Start { slot: 9, channel: 0, stream: Stream::Sub }).unwrap();
        assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(Event::Failed { slot: 9, .. })));
        // Chamada real de login contra uma porta local sem ninguém: exercita as estruturas na DLL.
        tx.send(Command::Connect(Credentials {
            host: "127.0.0.1".into(),
            port: 1,
            user: "teste".into(),
            password: "teste".into(),
        }))
        .unwrap();
        match rx.recv_timeout(Duration::from_secs(60)) {
            Ok(Event::ConnectFailed(message)) => println!("{message}"),
            _ => panic!("esperava falha de conexão"),
        }
        tx.send(Command::Shutdown).unwrap();
        done.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}
