//! Janelas filhas onde a dhplay.dll desenha o vídeo.

use std::ptr::{null, null_mut};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const SS_BLACKRECT: u32 = 4;

pub struct VideoWindow {
    pub hwnd: isize,
}

impl VideoWindow {
    pub fn new(parent: isize) -> Result<Self, u32> {
        // STATIC sem SS_NOTIFY responde HTTRANSPARENT: o mouse chega à janela principal.
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                WS_CHILD | WS_CLIPSIBLINGS | SS_BLACKRECT,
                0,
                0,
                1,
                1,
                parent as _,
                null_mut(),
                null_mut(),
                null(),
            )
        };
        if hwnd.is_null() {
            return Err(unsafe { GetLastError() });
        }
        Ok(Self { hwnd: hwnd as isize })
    }

    /// Posiciona (em pixels físicos) e mostra.
    pub fn place(&self, x: i32, y: i32, w: i32, h: i32) {
        unsafe {
            SetWindowPos(self.hwnd as _, HWND_TOP, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }

    pub fn hide(&self) {
        unsafe {
            ShowWindow(self.hwnd as _, SW_HIDE);
        }
    }
}

/// Espera o aviso de `done`, por no máximo `limit`, sem deixar de atender as mensagens que
/// outras threads mandam às nossas janelas (sem isso quem manda fica preso até desistirmos).
pub fn wait_servicing_messages(done: &Receiver<()>, limit: Duration) -> bool {
    let start = Instant::now();
    loop {
        // PeekMessage entrega as mensagens enviadas; as da fila ficam onde estão
        // SAFETY: MSG é uma estrutura C só de números e ponteiros.
        let mut message: MSG = unsafe { std::mem::zeroed() };
        unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE) };
        match done.recv_timeout(Duration::from_millis(10)) {
            Ok(()) => return true,
            Err(RecvTimeoutError::Timeout) if start.elapsed() < limit => {}
            Err(_) => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_still_answers_messages_sent_to_our_windows() {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe {
            CreateWindowExW(0, class.as_ptr(), null(), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), null_mut(), null())
        } as isize;
        assert!(hwnd != 0);
        let (tx, rx) = std::sync::mpsc::channel();
        // como a dhplay.dll ao parar: outra thread espera a janela responder
        std::thread::spawn(move || {
            unsafe { SendMessageW(hwnd as _, WM_NULL, 0, 0) };
            let _ = tx.send(());
        });
        assert!(wait_servicing_messages(&rx, Duration::from_secs(2)));
        unsafe { DestroyWindow(hwnd as _) };
    }
}
