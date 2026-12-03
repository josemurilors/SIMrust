//! Desenho com D3D11: o processador de vídeo converte e escala o quadro direto para a janela.

use crate::decode::Picture;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use windows::Win32::Foundation::{HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

/// Um dispositivo D3D11 para todos os quadros; o decodificador usa o mesmo, então nada é copiado.
pub struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    video: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    factory: IDXGIFactory2,
}

// SAFETY: dispositivo e fábrica D3D11 podem ser usados de qualquer thread; o contexto imediato
// é compartilhado com a proteção de várias threads ligada em `new`.
unsafe impl Send for Gpu {}
unsafe impl Sync for Gpu {}

fn text(step: &str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("falha em {step} (0x{:08X})", e.code().0)
}

impl Gpu {
    pub fn new() -> Result<Gpu, String> {
        // sem placa de vídeo (servidor de compilação), o WARP da Microsoft faz o papel dela
        Self::create(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| Self::create(D3D_DRIVER_TYPE_WARP))
    }

    fn create(kind: D3D_DRIVER_TYPE) -> Result<Gpu, String> {
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        let (mut device, mut context) = (None, None);
        // SAFETY: ponteiros de saída para variáveis locais.
        unsafe {
            D3D11CreateDevice(
                None,
                kind,
                HMODULE::default(),
                flags,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(text("abrir D3D11"))?;
        let device: ID3D11Device = device.ok_or("D3D11 sem dispositivo")?;
        let context: ID3D11DeviceContext = context.ok_or("D3D11 sem contexto")?;
        let protect: ID3D11Multithread = context.cast().map_err(text("proteger o contexto"))?;
        // SAFETY: chamada COM sem ponteiros nossos.
        let _ = unsafe { protect.SetMultithreadProtected(true) };
        let video = device.cast().map_err(text("obter vídeo"))?;
        let video_context = context.cast().map_err(text("obter vídeo"))?;
        let dxgi: IDXGIDevice = device.cast().map_err(text("obter DXGI"))?;
        // SAFETY: cadeia dispositivo -> adaptador -> fábrica.
        let factory = unsafe { dxgi.GetAdapter().and_then(|a| a.GetParent::<IDXGIFactory2>()) }
            .map_err(text("obter a fábrica DXGI"))?;
        Ok(Gpu { device, context, video, video_context, factory })
    }

    /// `ID3D11Device` para o decodificador.
    pub fn device_ptr(&self) -> *mut c_void {
        self.device.as_raw()
    }

    /// O driver reiniciou: é preciso um `Gpu` novo.
    pub fn lost(&self) -> bool {
        // SAFETY: chamada COM sem argumentos.
        unsafe { self.device.GetDeviceRemovedReason() }.is_err()
    }
}

/// Processador de vídeo montado para um tamanho de entrada e de saída.
struct Scaler {
    sizes: (u32, u32, u32, u32),
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    output: ID3D11VideoProcessorOutputView,
}

/// O desenho dentro de uma janela de quadro.
pub struct Screen {
    gpu: std::sync::Arc<Gpu>,
    hwnd: isize,
    chain: IDXGISwapChain1,
    size: (u32, u32),
    scaler: Option<Scaler>,
    /// Para quadros decodificados no processador.
    upload: Option<(u32, u32, ID3D11Texture2D)>,
}

// SAFETY: como `Gpu`; um `Screen` é usado por uma thread de cada vez (&mut).
unsafe impl Send for Screen {}

fn client_size(hwnd: isize) -> (u32, u32) {
    // SAFETY: RECT é só números; janela inválida devolve falso e fica zero.
    let mut rect: windows_sys::Win32::Foundation::RECT = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd as _, &mut rect) };
    (rect.right.max(0) as u32, rect.bottom.max(0) as u32)
}

impl Screen {
    pub fn new(gpu: &std::sync::Arc<Gpu>, hwnd: isize) -> Result<Screen, String> {
        let (w, h) = client_size(hwnd);
        // cadeia do tipo antigo (DISCARD): o GDI ainda consegue apagar o quadro quando o stream para
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w.max(1),
            Height: h.max(1),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 1,
            SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
            ..Default::default()
        };
        // SAFETY: a janela vive enquanto o programa; `desc` é local.
        let chain = unsafe { gpu.factory.CreateSwapChainForHwnd(&gpu.device, HWND(hwnd as _), &desc, None, None) }
            .map_err(text("ligar o desenho à janela"))?;
        Ok(Screen { gpu: gpu.clone(), hwnd, chain, size: (desc.Width, desc.Height), scaler: None, upload: None })
    }

    pub fn draw(&mut self, picture: &Picture<'_>) -> Result<(), String> {
        let (out_w, out_h) = client_size(self.hwnd);
        if out_w == 0 || out_h == 0 {
            return Ok(());
        }
        if self.size != (out_w, out_h) {
            self.scaler = None; // solta a referência ao buffer antes de redimensionar
            // SAFETY: nenhuma referência aos buffers continua viva.
            unsafe { self.chain.ResizeBuffers(0, out_w, out_h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0)) }
                .map_err(text("redimensionar"))?;
            self.size = (out_w, out_h);
        }
        let (texture, index, width, height) = match *picture {
            Picture::Gpu { texture, index, width, height } => {
                // SAFETY: o decodificador garante a textura durante esta chamada.
                let texture = unsafe { ID3D11Texture2D::from_raw_borrowed(&texture) }.ok_or("quadro sem textura")?;
                (texture.clone(), index, width, height)
            }
            Picture::Cpu { nv12, width, height } => (self.upload(nv12, width, height)?, 0, width, height),
        };
        self.prepare(width, height, out_w, out_h)?;
        let Some(scaler) = &self.scaler else { return Err("sem processador de vídeo".into()) };

        let input_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: index },
            },
        };
        let mut input = None;
        // SAFETY: textura, enumerador e descrições válidos durante as chamadas.
        unsafe {
            self.gpu
                .video
                .CreateVideoProcessorInputView(&texture, &scaler.enumerator, &input_desc, Some(&mut input))
                .map_err(text("ler o quadro"))?;
            // a textura do decodificador tem sobra nas bordas: desenha só a imagem
            let (left, top, right, bottom) = crate::video_window::view_of(self.hwnd).source(width, height);
            let source = RECT { left, top, right, bottom };
            self.gpu.video_context.VideoProcessorSetStreamSourceRect(&scaler.processor, 0, true, Some(&source));
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: ManuallyDrop::new(input), ..Default::default() };
            let result = self.gpu.video_context.VideoProcessorBlt(&scaler.processor, &scaler.output, 0, std::slice::from_ref(&stream));
            ManuallyDrop::drop(&mut stream.pInputSurface);
            result.map_err(text("desenhar"))?;
            self.chain.Present(0, DXGI_PRESENT(0)).ok().map_err(text("mostrar"))?;
        }
        Ok(())
    }

    fn upload(&mut self, nv12: &[u8], width: u32, height: u32) -> Result<ID3D11Texture2D, String> {
        if nv12.len() < width as usize * height as usize * 3 / 2 {
            return Err("quadro incompleto".into());
        }
        let texture = match &self.upload {
            Some((w, h, texture)) if (*w, *h) == (width, height) => texture.clone(),
            _ => {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: width,
                    Height: height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..Default::default()
                };
                let mut texture = None;
                // SAFETY: descrição local, saída local.
                unsafe { self.gpu.device.CreateTexture2D(&desc, None, Some(&mut texture)) }.map_err(text("criar textura"))?;
                let texture: ID3D11Texture2D = texture.ok_or("sem textura")?;
                self.upload = Some((width, height, texture.clone()));
                texture
            }
        };
        // SAFETY: o tamanho de `nv12` foi conferido; em NV12 as duas partes usam a mesma largura de linha.
        unsafe { self.gpu.context.UpdateSubresource(&texture, 0, None, nv12.as_ptr().cast(), width, 0) };
        Ok(texture)
    }

    fn prepare(&mut self, in_w: u32, in_h: u32, out_w: u32, out_h: u32) -> Result<(), String> {
        let sizes = (in_w, in_h, out_w, out_h);
        if self.scaler.as_ref().is_some_and(|s| s.sizes == sizes) {
            return Ok(());
        }
        self.scaler = None;
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputWidth: in_w,
            InputHeight: in_h,
            OutputWidth: out_w,
            OutputHeight: out_h,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            ..Default::default()
        };
        let output_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        // SAFETY: descrições locais; o buffer 0 é o da cadeia deste quadro.
        unsafe {
            let enumerator = self.gpu.video.CreateVideoProcessorEnumerator(&desc).map_err(text("preparar a escala"))?;
            let processor = self.gpu.video.CreateVideoProcessor(&enumerator, 0).map_err(text("preparar a escala"))?;
            let back: ID3D11Texture2D = self.chain.GetBuffer(0).map_err(text("obter o buffer"))?;
            let mut output = None;
            self.gpu
                .video
                .CreateVideoProcessorOutputView(&back, &enumerator, &output_desc, Some(&mut output))
                .map_err(text("preparar a saída"))?;
            let output = output.ok_or("sem saída de vídeo")?;
            self.scaler = Some(Scaler { sizes, enumerator, processor, output });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{Codec, Decoder, Engine};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    fn hidden_window(w: i32, h: i32) -> isize {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe {
            CreateWindowExW(0, class.as_ptr(), null(), WS_POPUP, 0, 0, w, h, null_mut(), null_mut(), null_mut(), null())
        };
        assert!(!hwnd.is_null());
        hwnd as isize
    }

    #[test]
    fn draws_into_a_window_and_survives_a_resize() {
        let gpu = std::sync::Arc::new(Gpu::new().expect("D3D11"));
        let hwnd = hidden_window(200, 150);
        let mut screen = Screen::new(&gpu, hwnd).unwrap();
        let gray = vec![128u8; 320 * 240 * 3 / 2];
        let picture = Picture::Cpu { nv12: &gray, width: 320, height: 240 };
        screen.draw(&picture).unwrap();
        unsafe { SetWindowPos(hwnd as _, null_mut(), 0, 0, 400, 300, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) };
        screen.draw(&picture).unwrap();
        // minimizada ou sem área: não há onde desenhar, e isso não é erro
        unsafe { SetWindowPos(hwnd as _, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) };
        screen.draw(&picture).unwrap();
        drop(screen);
        unsafe { DestroyWindow(hwnd as _) };
    }

    /// O brilho (média de R, G e B) de cada ponto do que está desenhado, linha a linha.
    fn read_back(screen: &Screen) -> (Vec<u8>, usize, usize) {
        use windows::Win32::Graphics::Direct3D11::*;
        unsafe {
            let back: ID3D11Texture2D = screen.chain.GetBuffer(0).unwrap();
            let mut desc = Default::default();
            back.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let mut copy = None;
            screen.gpu.device.CreateTexture2D(&desc, None, Some(&mut copy)).unwrap();
            let copy: ID3D11Texture2D = copy.unwrap();
            screen.gpu.context.CopyResource(&copy, &back);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            screen.gpu.context.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut map)).unwrap();
            let (w, h) = (desc.Width as usize, desc.Height as usize);
            let mut light = Vec::with_capacity(w * h);
            for y in 0..h {
                let row = std::slice::from_raw_parts((map.pData as *const u8).add(y * map.RowPitch as usize), w * 4);
                light.extend(row.chunks(4).map(|p| ((p[0] as u16 + p[1] as u16 + p[2] as u16) / 3) as u8));
            }
            screen.gpu.context.Unmap(&copy, 0);
            (light, w, h)
        }
    }

    #[test]
    fn the_drawn_pixels_follow_the_picture() {
        let gpu = std::sync::Arc::new(Gpu::new().expect("D3D11"));
        let hwnd = hidden_window(320, 240);
        let mut screen = Screen::new(&gpu, hwnd).unwrap();
        // metade esquerda branca, metade direita preta
        let mut nv12 = vec![128u8; 320 * 240 * 3 / 2];
        for y in 0..240 {
            for x in 0..320 {
                nv12[y * 320 + x] = if x < 160 { 235 } else { 16 };
            }
        }
        screen.draw(&Picture::Cpu { nv12: &nv12, width: 320, height: 240 }).unwrap();
        let (light, w, h) = read_back(&screen);
        let at = |x: usize| light[h / 2 * w + x];
        assert!(at(w / 4) > 200 && at(3 * w / 4) < 50, "esquerda {} direita {}", at(w / 4), at(3 * w / 4));
        drop(screen);
        unsafe { DestroyWindow(hwnd as _) };
    }

    #[test]
    fn the_zoomed_part_fills_the_window() {
        let gpu = std::sync::Arc::new(Gpu::new().expect("D3D11"));
        let hwnd = hidden_window(320, 240);
        let mut screen = Screen::new(&gpu, hwnd).unwrap();
        let mut nv12 = vec![128u8; 320 * 240 * 3 / 2];
        for y in 0..240 {
            for x in 0..320 {
                nv12[y * 320 + x] = if x < 160 { 235 } else { 16 };
            }
        }
        // aproxima a metade branca
        crate::video_window::set_view(hwnd, crate::layout::View::default().zoom_at(0.0, 0.5, 2.0));
        screen.draw(&Picture::Cpu { nv12: &nv12, width: 320, height: 240 }).unwrap();
        let (light, w, h) = read_back(&screen);
        let at = |x: usize| light[h / 2 * w + x];
        assert!(at(w / 4) > 200 && at(3 * w / 4) > 200, "esquerda {} direita {}", at(w / 4), at(3 * w / 4));
        drop(screen);
        unsafe { DestroyWindow(hwnd as _) };
    }

    #[test]
    fn what_the_graphics_card_decodes_can_be_drawn() {
        let gpu = std::sync::Arc::new(Gpu::new().expect("D3D11"));
        let hwnd = hidden_window(320, 240);
        let mut screen = Screen::new(&gpu, hwnd).unwrap();
        let mut decoder = Decoder::new(Codec::H265, Some(gpu.device_ptr())).unwrap();
        let mut drawn = 0;
        for n in 1..=6 {
            let unit = match n {
                6 => Vec::new(),
                n => std::fs::read(format!("{}/tests/fixtures/h265/{n:02}.bin", env!("CARGO_MANIFEST_DIR"))).unwrap(),
            };
            decoder
                .decode(&unit, &mut |picture| {
                    screen.draw(&picture).unwrap();
                    drawn += 1;
                })
                .unwrap();
        }
        assert_eq!(drawn, 5);
        let (light, _, _) = read_back(&screen);
        let (low, high) = (light.iter().min().unwrap(), light.iter().max().unwrap());
        assert!(high - low > 100, "imagem lisa: de {low} a {high}");
        println!("decodificado por: {:?}", decoder.engine());
        assert!(matches!(decoder.engine(), Engine::Hardware | Engine::Software));
        drop(screen);
        unsafe { DestroyWindow(hwnd as _) };
    }
}
