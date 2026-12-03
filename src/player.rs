//! Um stream ao vivo: recebe por RTSP, decodifica e desenha numa janela.

use crate::decode::{Codec, Decoder};
pub use crate::decode::Engine;
use crate::nvr::Credentials;
use crate::render::{Gpu, Screen};
use crate::rtsp::{self, End};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TrySendError, sync_channel};

#[derive(Clone, Copy, PartialEq)]
pub enum Stream {
    Main,
    Sub,
}

pub enum Report {
    /// Há imagem na tela.
    Playing(Engine),
    Ended(End),
}

type Reporter = Arc<dyn Fn(Report) + Send + Sync>;
type Unit = (Codec, Vec<u8>);

/// Quadros esperando o decodificador; se encher, descarta até o próximo quadro-chave.
const QUEUE: usize = 30;
/// Dados chegando e nenhuma imagem depois de tantos quadros: formato que não sabemos mostrar.
const GIVE_UP: u32 = 300;

pub struct Player {
    network: tokio::task::JoinHandle<()>,
    drawing: Option<std::thread::JoinHandle<()>>,
    stop: Arc<AtomicBool>,
}

impl Player {
    pub fn start(
        rt: &tokio::runtime::Handle,
        gpu: Arc<Gpu>,
        c: Arc<Credentials>,
        channel: usize,
        stream: Stream,
        hwnd: isize,
        report: impl Fn(Report) + Send + Sync + 'static,
    ) -> Player {
        let report: Reporter = Arc::new(report);
        let stop = Arc::new(AtomicBool::new(false));
        let (units, queue) = sync_channel::<Unit>(QUEUE);
        let drawing = {
            let (stop, report) = (stop.clone(), report.clone());
            std::thread::spawn(move || draw(queue, gpu, hwnd, &stop, &report))
        };
        let answer = match stream {
            Stream::Main => rtsp::MAIN_ANSWER,
            Stream::Sub => rtsp::SUB_ANSWER,
        };
        let network = rt.spawn(async move {
            let mut behind = false;
            let mut push = move |codec: Codec, data: &[u8], key: bool| {
                if behind && !key {
                    return;
                }
                behind = matches!(units.try_send((codec, data.to_vec())), Err(TrySendError::Full(_)));
            };
            let end = rtsp::run(&c, channel, stream, answer, &mut push).await;
            report(Report::Ended(end));
        });
        Player { network, drawing: Some(drawing), stop }
    }
}

/// Decodificar e desenhar demoram: ficam fora das threads de rede.
fn draw(queue: Receiver<Unit>, gpu: Arc<Gpu>, hwnd: isize, stop: &AtomicBool, report: &Reporter) {
    let mut decoder: Option<Decoder> = None;
    let mut screen: Option<Screen> = None;
    let mut shown: Option<Engine> = None;
    let mut waiting = 0u32;
    for (codec, data) in queue {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let failed = |message: String| report(Report::Ended(End::Unsupported(message)));
        if decoder.is_none() {
            match Decoder::new(codec, Some(gpu.device_ptr())) {
                Ok(new) => decoder = Some(new),
                Err(e) => return failed(e),
            }
        }
        if screen.is_none() {
            match Screen::new(&gpu, hwnd) {
                Ok(new) => screen = Some(new),
                Err(e) => return failed(e),
            }
        }
        let (Some(decoder), Some(screen)) = (decoder.as_mut(), screen.as_mut()) else { return };
        let mut drawn = None;
        // quadro estragado é normal ao vivo: o decodificador se recupera no próximo quadro-chave
        let _ = decoder.decode(&data, &mut |picture| drawn = Some(screen.draw(&picture)));
        match drawn {
            Some(Ok(())) => {
                waiting = 0;
                if shown != Some(decoder.engine()) {
                    shown = Some(decoder.engine());
                    report(Report::Playing(decoder.engine()));
                }
            }
            Some(Err(e)) => return failed(e),
            // placa reiniciada: o decodificador para de entregar quadros e a imagem congelaria sem aviso
            None if gpu.lost() => return failed("a placa de vídeo reiniciou".into()),
            None => {
                waiting += 1;
                if shown.is_none() && waiting == GIVE_UP {
                    return failed("não foi possível decodificar".into());
                }
            }
        }
    }
}

impl Drop for Player {
    /// Só volta quando ninguém mais desenha na janela.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // derrubar a tarefa solta a fila, e a thread de desenho termina
        self.network.abort();
        if let Some(drawing) = self.drawing.take() {
            let _ = drawing.join();
        }
    }
}
