//! Janelas filhas onde o vídeo é desenhado.

use crate::layout::View;
use std::ptr::{null, null_mut};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const SS_BLACKRECT: u32 = 4;

/// O zoom fica guardado na própria janela: quem desenha, em outra thread, lê a cada quadro.
pub fn set_view(hwnd: isize, view: View) {
    unsafe { SetWindowLongPtrW(hwnd as _, GWLP_USERDATA, view.pack()) };
}

pub fn view_of(hwnd: isize) -> View {
    View::unpack(unsafe { GetWindowLongPtrW(hwnd as _, GWLP_USERDATA) })
}

/// A janela principal (a que contém `hwnd`) está minimizada ou fora de foco?
pub fn away(hwnd: isize) -> bool {
    // SAFETY: consultas que aceitam qualquer valor; janela inválida devolve nulo.
    unsafe {
        let main = GetAncestor(hwnd as _, GA_ROOT);
        if main.is_null() || main == hwnd as _ {
            return false;
        }
        let front = GetForegroundWindow();
        IsIconic(main) != 0 || (front != main && GetAncestor(front, GA_ROOTOWNER) != main)
    }
}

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

    /// Esconde e zera a área: o stream pode continuar sem gastar com desenho.
    pub fn hide(&self) {
        unsafe {
            SetWindowPos(self.hwnd as _, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_HIDEWINDOW);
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
    fn a_hidden_tile_has_no_area_to_draw() {
        let class: Vec<u16> = "STATIC".encode_utf16().chain([0]).collect();
        let parent = unsafe {
            CreateWindowExW(0, class.as_ptr(), null(), WS_POPUP, 0, 0, 100, 100, null_mut(), null_mut(), null_mut(), null())
        };
        let tile = VideoWindow::new(parent as isize).unwrap();
        let area = || {
            let mut r: windows_sys::Win32::Foundation::RECT = unsafe { std::mem::zeroed() };
            unsafe { GetClientRect(tile.hwnd as _, &mut r) };
            (r.right, r.bottom)
        };
        tile.place(0, 0, 40, 30);
        assert_eq!(area(), (40, 30));
        // sem área, quem desenha só decodifica: a câmera escondida continua pronta para voltar
        tile.hide();
        assert_eq!(area(), (0, 0));
        unsafe { DestroyWindow(parent) };
    }

    #[test]
    fn waiting_still_answers_messages_sent_to_our_windows() {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe {
            CreateWindowExW(0, class.as_ptr(), null(), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), null_mut(), null())
        } as isize;
        assert!(hwnd != 0);
        let (tx, rx) = std::sync::mpsc::channel();
        // como o desenho ao parar: outra thread espera a janela responder
        std::thread::spawn(move || {
            unsafe { SendMessageW(hwnd as _, WM_NULL, 0, 0) };
            let _ = tx.send(());
        });
        assert!(wait_servicing_messages(&rx, Duration::from_secs(2)));
        unsafe { DestroyWindow(hwnd as _) };
    }
}
