//! Som de uma câmera: G.711 para o alto-falante do Windows.

use std::collections::VecDeque;
use windows_sys::Win32::Media::Audio::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Law {
    Alaw,
    Ulaw,
}

/// Um byte G.711 (ITU-T) em uma amostra de 16 bits.
pub fn sample(law: Law, byte: u8) -> i16 {
    match law {
        Law::Alaw => {
            let b = byte ^ 0x55;
            let mut t = (i32::from(b & 0x0F) << 4) + 8;
            let segment = (b & 0x70) >> 4;
            if segment >= 1 {
                t += 0x100;
            }
            if segment > 1 {
                t <<= segment - 1;
            }
            (if b & 0x80 != 0 { t } else { -t }) as i16
        }
        Law::Ulaw => {
            let b = !byte;
            let t = ((i32::from(b & 0x0F) << 3) + 0x84) << ((b & 0x70) >> 4);
            (if b & 0x80 != 0 { 0x84 - t } else { t - 0x84 }) as i16
        }
    }
}

/// Pedaços esperando para tocar; além disso (cerca de 1 s) descarta, para o som não atrasar.
const BACKLOG: usize = 50;

struct Block {
    header: WAVEHDR,
    samples: Vec<i16>,
}

pub struct Speaker {
    device: HWAVEOUT,
    /// Em `Box`: o Windows guarda o endereço de cada cabeçalho até terminar de tocar.
    queued: VecDeque<Box<Block>>,
}

// SAFETY: o dispositivo waveOut não é preso a uma thread; o uso é sempre por `&mut`.
unsafe impl Send for Speaker {}

impl Speaker {
    /// Mono, 16 bits, no volume do Windows.
    pub fn new(rate: u32) -> Result<Speaker, String> {
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate.saturating_mul(2),
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        // SAFETY: saída e formato são locais; sem função de retorno.
        let mut device = unsafe { std::mem::zeroed() };
        let code = unsafe { waveOutOpen(&mut device, WAVE_MAPPER, &format, 0, 0, CALLBACK_NULL) };
        if code != 0 {
            return Err(format!("sem saída de som (erro {code})"));
        }
        Ok(Speaker { device, queued: VecDeque::new() })
    }

    pub fn play(&mut self, samples: Vec<i16>) -> Result<(), String> {
        // SAFETY: o Windows marca o cabeçalho quando termina; o bloco segue vivo até lá.
        while self.queued.front().is_some_and(|b| unsafe { std::ptr::read_volatile(&raw const b.header.dwFlags) } & WHDR_DONE != 0) {
            if let Some(mut block) = self.queued.pop_front() {
                self.release(&mut block);
            }
        }
        if samples.is_empty() || self.queued.len() >= BACKLOG {
            return Ok(());
        }
        // SAFETY: WAVEHDR zerado é um cabeçalho vazio válido.
        let mut block = Box::new(Block { header: unsafe { std::mem::zeroed() }, samples });
        block.header.lpData = block.samples.as_mut_ptr().cast();
        block.header.dwBufferLength = (block.samples.len() * 2) as u32;
        let size = size_of::<WAVEHDR>() as u32;
        // SAFETY: cabeçalho e dados ficam em `queued` até `release`.
        let code = unsafe {
            match waveOutPrepareHeader(self.device, &mut block.header, size) {
                0 => waveOutWrite(self.device, &mut block.header, size),
                code => code,
            }
        };
        if code != 0 {
            self.release(&mut block);
            return Err(format!("o som não tocou (erro {code})"));
        }
        self.queued.push_back(block);
        Ok(())
    }

    fn release(&self, block: &mut Block) {
        // SAFETY: cabeçalho deste dispositivo, já fora de uso.
        unsafe { waveOutUnprepareHeader(self.device, &mut block.header, size_of::<WAVEHDR>() as u32) };
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        // SAFETY: o reset devolve todos os blocos antes de liberá-los.
        unsafe { waveOutReset(self.device) };
        while let Some(mut block) = self.queued.pop_front() {
            self.release(&mut block);
        }
        unsafe { waveOutClose(self.device) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g711_matches_the_standard_values() {
        let a = |b| sample(Law::Alaw, b);
        let u = |b| sample(Law::Ulaw, b);
        assert_eq!([a(0xD5), a(0x55), a(0xAA), a(0x2A)], [8, -8, 32256, -32256]);
        assert_eq!([u(0xFF), u(0x00), u(0x80)], [0, -32124, 32124]);
    }

    #[test]
    fn the_speaker_takes_sound_and_closes() {
        // sem placa de som (servidor de compilação) não há o que testar
        let Ok(mut speaker) = Speaker::new(8000) else { return };
        for _ in 0..100 {
            speaker.play(vec![0; 160]).unwrap();
        }
        assert!(speaker.queued.len() <= 50, "o atraso não pode crescer sem limite");
    }
}
