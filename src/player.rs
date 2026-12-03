//! Um stream ao vivo desenhado numa janela.

use crate::sdk::*;
use crate::worker::engines_to_try;
use std::ptr::null;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

const POOL: u32 = 2 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq)]
pub enum Stream {
    Main,
    Sub,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Engine {
    Hardware,
    Software,
}

type InputData = unsafe extern "system" fn(i32, *const u8, u32) -> i32;
static INPUT: OnceLock<InputData> = OnceLock::new();

// Blocos recebidos por porta, para perceber um stream que parou sem avisar.
static RECEIVED: [AtomicU32; 1024] = [const { AtomicU32::new(0) }; 1024];

fn received_slot(port: usize) -> &'static AtomicU32 {
    &RECEIVED[port % RECEIVED.len()]
}

/// Chamada pelo SDK numa thread dele: só repassa os dados, sem alocar nem poder entrar em pânico.
unsafe extern "system" fn on_data(_play: isize, data_type: u32, buf: *mut u8, size: u32, _param: isize, user: usize) {
    if data_type != 0 || buf.is_null() || size == 0 {
        return;
    }
    received_slot(user).fetch_add(1, Ordering::Relaxed);
    if let Some(input) = INPUT.get() {
        // `user` é o número da porta, não um ponteiro: não há o que ficar pendurado.
        // Retorno falso = buffer cheio; ao vivo, o quadro é descartado.
        unsafe { input(user as i32, buf, size) };
    }
}

pub struct Player {
    api: Arc<Api>,
    port: i32,
    play: isize,
    engine: Engine,
}

impl Player {
    pub fn start(api: Arc<Api>, login: isize, channel: i32, stream: Stream, hwnd: isize) -> Result<Player, String> {
        let mut player = Self::open_port(&api, hwnd)?;
        let kind = match stream {
            Stream::Main => REALPLAY_MAIN,
            Stream::Sub => REALPLAY_SUB,
        };
        player.play = unsafe { (api.CLIENT_RealPlayEx)(login, channel, 0, kind) };
        if player.play == 0 {
            return Err(sdk_error(&api, "abrir stream"));
        }
        INPUT.get_or_init(|| api.PLAY_InputData);
        let ok = unsafe {
            (api.CLIENT_SetRealDataCallBackEx2)(player.play, on_data, player.port as usize, REALDATA_RAW)
        };
        if ok == 0 {
            return Err(sdk_error(&api, "receber dados"));
        }
        Ok(player)
    }

    pub fn engine(&self) -> Engine {
        self.engine
    }

    /// Muda enquanto chegam dados.
    pub fn received(&self) -> u32 {
        received_slot(self.port as usize).load(Ordering::Relaxed)
    }

    /// Cada tentativa usa uma porta nova, para a de CPU não herdar o desenho pedido para a GPU.
    fn open_port(api: &Arc<Api>, hwnd: isize) -> Result<Player, String> {
        let mut last = String::new();
        for (engine, decode, render) in engines_to_try() {
            let mut port = 0;
            if unsafe { (api.PLAY_GetFreePort)(&mut port) } == 0 {
                return Err("sem porta livre no decodificador".into());
            }
            // a partir daqui o Drop desfaz o que tiver sido feito
            let player = Player { api: api.clone(), port, play: 0, engine };
            let steps: [(&str, &dyn Fn() -> i32); 4] = [
                ("modo", &|| unsafe { (api.PLAY_SetStreamOpenMode)(port, 0) }),
                ("abrir decodificador", &|| unsafe { (api.PLAY_OpenStream)(port, null(), 0, POOL) }),
                ("escolher decodificação", &|| unsafe { (api.PLAY_SetEngine)(port, decode, render) }),
                ("desenhar", &|| unsafe { (api.PLAY_Play)(port, hwnd) }),
            ];
            match steps.iter().find(|(_, run)| run() == 0) {
                None => return Ok(player),
                Some((name, _)) => {
                    let code = unsafe { (api.PLAY_GetLastError)(port) };
                    last = format!("falha em {name} (0x{code:08X})");
                }
            }
        }
        Err(last)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // ordem da spec: stream, player, porta
        unsafe {
            if self.play != 0 {
                (self.api.CLIENT_StopRealPlayEx)(self.play);
            }
            (self.api.PLAY_Stop)(self.port);
            (self.api.PLAY_CloseStream)(self.port);
            (self.api.PLAY_ReleasePort)(self.port);
        }
    }
}

fn sdk_error(api: &Api, step: &str) -> String {
    let code = unsafe { (api.CLIENT_GetLastError)() };
    format!("falha em {step} (0x{code:08X})")
}
