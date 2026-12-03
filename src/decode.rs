//! Decodificador de vídeo (FFmpeg), pela placa de vídeo quando houver dispositivo D3D11.

use std::ffi::c_void;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Codec {
    H264,
    H265,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Engine {
    Hardware,
    Software,
}

/// Um quadro decodificado; só vale durante a chamada que o entrega.
pub enum Picture<'a> {
    /// Fatia `index` de um `ID3D11Texture2D`.
    Gpu { texture: *mut c_void, index: u32, width: u32, height: u32 },
    Cpu { nv12: &'a [u8], width: u32, height: u32 },
}

#[repr(C)]
struct RawPicture {
    gpu: i32,
    texture: *mut c_void,
    index: u32,
    nv12: *const u8,
    width: u32,
    height: u32,
}

// native/decoder.c
unsafe extern "C" {
    fn dec_new(hevc: i32, device: *mut c_void) -> *mut c_void;
    fn dec_send(decoder: *mut c_void, data: *const u8, size: i32) -> i32;
    fn dec_receive(decoder: *mut c_void, picture: *mut RawPicture) -> i32;
    fn dec_free(decoder: *mut c_void);
}

pub struct Decoder {
    raw: *mut c_void,
    engine: Engine,
}

// SAFETY: o contexto do FFmpeg não é preso a uma thread; só não pode ser usado por duas ao mesmo tempo (&mut).
unsafe impl Send for Decoder {}

impl Decoder {
    /// Com um `ID3D11Device`, tenta decodificar pela placa de vídeo e volta ao processador se não der.
    pub fn new(codec: Codec, d3d11_device: Option<*mut c_void>) -> Result<Decoder, String> {
        let device = d3d11_device.unwrap_or(std::ptr::null_mut());
        // SAFETY: `device`, quando houver, é um ID3D11Device vivo; a ponte guarda a própria referência.
        let raw = unsafe { dec_new((codec == Codec::H265).into(), device) };
        if raw.is_null() {
            return Err("não foi possível abrir o decodificador".into());
        }
        Ok(Decoder { raw, engine: Engine::Software })
    }

    /// Como saiu o último quadro.
    pub fn engine(&self) -> Engine {
        self.engine
    }

    /// Recebe um quadro Annex B completo; vazio esvazia o decodificador.
    pub fn decode(&mut self, unit: &[u8], out: &mut dyn FnMut(Picture<'_>)) -> Result<(), String> {
        let size = i32::try_from(unit.len()).map_err(|_| "quadro grande demais".to_string())?;
        // SAFETY: `raw` é válido até o Drop; os dados são copiados dentro da chamada.
        let sent = unsafe { dec_send(self.raw, unit.as_ptr(), size) };
        loop {
            // SAFETY: estrutura C só de números e ponteiros.
            let mut raw: RawPicture = unsafe { std::mem::zeroed() };
            match unsafe { dec_receive(self.raw, &mut raw) } {
                0 => break,
                code if code < 0 => return Err(format!("quadro não decodificado ({code})")),
                _ => {}
            }
            let (width, height) = (raw.width, raw.height);
            if raw.gpu != 0 {
                self.engine = Engine::Hardware;
                out(Picture::Gpu { texture: raw.texture, index: raw.index, width, height });
            } else {
                self.engine = Engine::Software;
                let len = width as usize * height as usize * 3 / 2;
                // SAFETY: a ponte encheu `len` bytes, válidos até o próximo dec_receive.
                let nv12 = unsafe { std::slice::from_raw_parts(raw.nv12, len) };
                out(Picture::Cpu { nv12, width, height });
            }
        }
        if sent < 0 { Err(format!("quadro recusado ({sent})")) } else { Ok(()) }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: criado por dec_new, liberado uma vez só.
        unsafe { dec_free(self.raw) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Manda as amostras em ordem e esvazia; devolve o tamanho de cada quadro que saiu.
    fn decode_all(decoder: &mut Decoder, dir: &str) -> Vec<(u32, u32)> {
        let mut sizes = Vec::new();
        let mut collect = |p: Picture<'_>| match p {
            Picture::Cpu { nv12, width, height } => {
                assert_eq!(nv12.len(), (width * height * 3 / 2) as usize);
                sizes.push((width, height));
            }
            Picture::Gpu { width, height, .. } => sizes.push((width, height)),
        };
        for n in 1..=5 {
            let path = format!("{}/tests/fixtures/{dir}/{n:02}.bin", env!("CARGO_MANIFEST_DIR"));
            decoder.decode(&std::fs::read(path).unwrap(), &mut collect).unwrap();
        }
        decoder.decode(&[], &mut collect).unwrap();
        sizes
    }

    #[test]
    fn decodes_every_sample_frame_in_software() {
        for (codec, dir) in [(Codec::H264, "h264"), (Codec::H265, "h265")] {
            let mut decoder = Decoder::new(codec, None).unwrap();
            assert_eq!(decode_all(&mut decoder, dir), vec![(320, 240); 5], "{dir}");
            assert_eq!(decoder.engine(), Engine::Software);
            // depois de esvaziado, o mesmo decodificador continua servindo
            assert_eq!(decode_all(&mut decoder, dir).len(), 5, "{dir}");
        }
    }

    #[test]
    fn damaged_data_is_an_error_or_nothing_and_the_next_key_frame_recovers() {
        let mut decoder = Decoder::new(Codec::H264, None).unwrap();
        let _ = decoder.decode(&[0, 0, 0, 1, 0x65, 0xFF, 0xFF], &mut |_| panic!("quadro inventado"));
        assert_eq!(decode_all(&mut decoder, "h264").len(), 5);
    }
}
