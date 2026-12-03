//! Um stream de vídeo do NVR por RTSP.

use crate::audio::Law;
use crate::decode::Codec;
use crate::nvr::Credentials;
use crate::player::Stream;
use futures::StreamExt;
use retina::client::{PlayOptions, Session, SessionOptions, SetupOptions};
use retina::codec::{CodecItem, FrameFormat};
use std::time::Duration;

/// Quanto esperar o primeiro quadro. O extra que existe responde em poucos segundos;
/// o principal deste NVR já levou 21 s.
pub const SUB_ANSWER: Duration = Duration::from_secs(15);
pub const MAIN_ANSWER: Duration = Duration::from_secs(60);
const STALL: Duration = Duration::from_secs(10);

#[derive(Clone, PartialEq, Debug)]
pub enum End {
    /// Usuário ou senha recusados: não tentar de novo.
    Refused,
    /// O NVR não entregou este stream.
    NoAnswer,
    Network(String),
    Unsupported(String),
}

/// `channel` começa em 0 aqui e em 1 no NVR. O login nunca vai no endereço.
pub fn url(host: &str, port: u16, channel: usize, stream: Stream) -> String {
    let subtype = u8::from(stream == Stream::Sub);
    format!("rtsp://{host}:{port}/cam/realmonitor?channel={}&subtype={subtype}", channel + 1)
}

/// Roda até falhar; quem quiser parar descarta o futuro.
pub async fn run(
    c: &Credentials,
    channel: usize,
    stream: Stream,
    answer: Duration,
    frame: &mut (dyn FnMut(Codec, &[u8], bool) + Send),
) -> End {
    match play(c, channel, stream, answer, frame).await {
        Ok(never) => match never {},
        Err(end) => end,
    }
}

/// Só a primeira linha do erro (o resto são endereços e horários), e nunca com a senha.
fn describe(e: &retina::Error, password: &str) -> String {
    let line = e.to_string().lines().next().unwrap_or_default().to_string();
    if password.is_empty() { line } else { line.replace(password, "***") }
}

/// Falha antes do primeiro quadro.
fn refusal(e: retina::Error, password: &str) -> End {
    match e.status_code() {
        Some(401) => End::Refused,
        Some(_) => End::NoAnswer,
        None => End::Network(describe(&e, password)),
    }
}

fn audio_stream<S: retina::client::State>(session: &Session<S>) -> Option<(usize, Law)> {
    session.streams().iter().enumerate().find_map(|(i, s)| match (s.media(), s.encoding_name()) {
        ("audio", "pcma") => Some((i, Law::Alaw)),
        ("audio", "pcmu") => Some((i, Law::Ulaw)),
        _ => None,
    })
}

async fn describe_main(c: &Credentials, channel: usize) -> Result<Session<retina::client::Described>, End> {
    let address = url::Url::parse(&url(&c.host, c.rtsp_port, channel, Stream::Main))
        .map_err(|_| End::Network("endereço inválido".into()))?;
    let creds = retina::client::Credentials { username: c.user.clone(), password: c.password.clone() };
    let options = SessionOptions::default().creds(Some(creds));
    Session::describe(address, options).await.map_err(|e| refusal(e, &c.password))
}

/// A câmera anuncia som que sabemos tocar? Só pergunta ao NVR; nada é transmitido.
// shortcut: só G.711; câmera com AAC fica sem botão até alguém precisar
pub async fn has_audio(c: &Credentials, channel: usize) -> Result<bool, End> {
    let answer = tokio::time::timeout(MAIN_ANSWER, describe_main(c, channel)).await.map_err(|_| End::NoAnswer)?;
    Ok(audio_stream(&answer?).is_some())
}

/// Recebe só o som (do principal) até falhar; quem quiser parar descarta o futuro.
pub async fn listen(c: &Credentials, channel: usize, sound: &mut (dyn FnMut(Law, &[u8]) + Send)) -> End {
    match hear(c, channel, sound).await {
        Ok(never) => match never {},
        Err(end) => end,
    }
}

async fn hear(
    c: &Credentials,
    channel: usize,
    sound: &mut (dyn FnMut(Law, &[u8]) + Send),
) -> Result<std::convert::Infallible, End> {
    let password = c.password.as_str();
    let connect = async {
        let mut session = describe_main(c, channel).await?;
        let (audio, law) = audio_stream(&session).ok_or_else(|| End::Unsupported("a câmera não envia som".into()))?;
        session.setup(audio, SetupOptions::default()).await.map_err(|e| refusal(e, password))?;
        let session = session.play(PlayOptions::default()).await.map_err(|e| refusal(e, password))?;
        Ok::<_, End>((session.demuxed().map_err(|e| refusal(e, password))?, law))
    };
    let (items, law) = tokio::time::timeout(MAIN_ANSWER, connect).await.map_err(|_| End::NoAnswer)??;
    let mut items = std::pin::pin!(items);
    loop {
        let item = match tokio::time::timeout(STALL, items.next()).await {
            Err(_) => return Err(End::Network("sem som".into())),
            Ok(None) => return Err(End::Network("o NVR encerrou a transmissão".into())),
            Ok(Some(item)) => item.map_err(|e| End::Network(describe(&e, password)))?,
        };
        if let CodecItem::AudioFrame(frame) = item {
            sound(law, frame.data());
        }
    }
}

async fn play(
    c: &Credentials,
    channel: usize,
    stream: Stream,
    answer: Duration,
    frame: &mut (dyn FnMut(Codec, &[u8], bool) + Send),
) -> Result<std::convert::Infallible, End> {
    let deadline = tokio::time::Instant::now() + answer;
    let address = url::Url::parse(&url(&c.host, c.rtsp_port, channel, stream))
        .map_err(|_| End::Network("endereço inválido".into()))?;
    let creds = retina::client::Credentials { username: c.user.clone(), password: c.password.clone() };
    let password = c.password.as_str();

    let connect = async {
        let options = SessionOptions::default().creds(Some(creds));
        let mut session = Session::describe(address, options).await.map_err(|e| refusal(e, password))?;
        let (video, codec) = session
            .streams()
            .iter()
            .enumerate()
            .find_map(|(i, s)| match (s.media(), s.encoding_name()) {
                ("video", "h264") => Some((i, Codec::H264)),
                ("video", "h265") => Some((i, Codec::H265)),
                _ => None,
            })
            .ok_or_else(|| End::Unsupported("formato de vídeo não suportado".into()))?;
        // Annex B com os parâmetros em cada quadro-chave: é o que o decodificador espera
        let options = SetupOptions::default().frame_format(FrameFormat::SIMPLE);
        session.setup(video, options).await.map_err(|e| refusal(e, password))?;
        let session = session.play(PlayOptions::default()).await.map_err(|e| refusal(e, password))?;
        let items = session.demuxed().map_err(|e| refusal(e, password))?;
        Ok::<_, End>((items, codec))
    };
    let (items, codec) = tokio::time::timeout_at(deadline, connect).await.map_err(|_| End::NoAnswer)??;
    let mut items = std::pin::pin!(items);

    let mut started = false;
    let mut limit = deadline;
    loop {
        let item = match tokio::time::timeout_at(limit, items.next()).await {
            Err(_) if started => return Err(End::Network("sem imagem".into())),
            Err(_) => return Err(End::NoAnswer),
            Ok(None) => return Err(End::Network("o NVR encerrou a transmissão".into())),
            Ok(Some(item)) => item.map_err(|e| End::Network(describe(&e, password)))?,
        };
        if let CodecItem::VideoFrame(video) = item {
            started = true;
            limit = tokio::time::Instant::now() + STALL;
            frame(codec, video.data(), video.is_random_access_point());
        }
    }
}

#[cfg(test)]
pub mod fake {
    //! NVR falso em 127.0.0.1 que toca as amostras H.264 de tests/fixtures.

    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Clone, Copy, PartialEq)]
    pub enum Mode {
        Plays,
        /// Manda alguns quadros e se cala.
        Stalls,
        Refuses,
        Silent,
        /// Como Plays, mas o principal demora 1 s para responder.
        MainLate,
        /// Como Plays, anunciando e tocando também uma faixa de som G.711 A-law.
        Audio,
    }

    pub fn rtsp(mode: Mode) -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let log = log.clone();
                std::thread::spawn(move || serve(stream, mode, &log));
            }
        });
        (port, requests)
    }

    fn request(stream: &mut TcpStream) -> Option<String> {
        let mut data = Vec::new();
        let mut byte = [0u8; 1];
        while !data.ends_with(b"\r\n\r\n") {
            if stream.read(&mut byte).ok()? == 0 {
                return None;
            }
            data.push(byte[0]);
        }
        Some(String::from_utf8_lossy(&data).into_owned())
    }

    fn header<'a>(text: &'a str, name: &str) -> &'a str {
        text.lines().find_map(|l| l.strip_prefix(name)).map(str::trim).unwrap_or("0")
    }

    /// Pacotes de 20 ms de um mesmo byte até o outro lado fechar.
    fn send_sound(mut stream: TcpStream) {
        for sequence in 0u16.. {
            let mut packet = vec![0x80, 8];
            packet.extend(sequence.to_be_bytes());
            packet.extend((u32::from(sequence) * 160).to_be_bytes());
            packet.extend(9u32.to_be_bytes());
            packet.extend([0xAA; 160]);
            let mut interleaved = vec![b'$', 0];
            interleaved.extend((packet.len() as u16).to_be_bytes());
            interleaved.extend(packet);
            if stream.write_all(&interleaved).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn serve(mut stream: TcpStream, mode: Mode, log: &Mutex<Vec<String>>) {
        let mut sound = false;
        while let Some(text) = request(&mut stream) {
            log.lock().unwrap().push(text.clone());
            if mode == Mode::Silent {
                continue;
            }
            if mode == Mode::MainLate && text.starts_with("DESCRIBE") && text.contains("subtype=0") {
                std::thread::sleep(Duration::from_secs(1));
            }
            let cseq = header(&text, "CSeq:");
            let method = text.split(' ').next().unwrap_or("");
            let reply = match method {
                _ if mode == Mode::Refuses => format!(
                    "RTSP/1.0 401 Unauthorized\r\nCSeq: {cseq}\r\nWWW-Authenticate: Digest realm=\"x\", nonce=\"abc\"\r\n\r\n"
                ),
                "DESCRIBE" => {
                    let video = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=x\r\nc=IN IP4 0.0.0.0\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=fmtp:96 packetization-mode=1\r\na=control:trackID=0\r\n";
                    let audio = if mode == Mode::Audio {
                        "m=audio 0 RTP/AVP 8\r\na=rtpmap:8 PCMA/8000\r\na=control:trackID=1\r\n"
                    } else {
                        ""
                    };
                    let sdp = format!("{video}{audio}");
                    let url = text.split(' ').nth(1).unwrap_or("");
                    format!(
                        "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nContent-Type: application/sdp\r\nContent-Base: {url}/\r\nContent-Length: {}\r\n\r\n{sdp}",
                        sdp.len()
                    )
                }
                "SETUP" => format!(
                    "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nSession: 1234\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n\r\n"
                ),
                "PLAY" => format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nSession: 1234\r\n\r\n"),
                _ => format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nSession: 1234\r\n\r\n"),
            };
            if stream.write_all(reply.as_bytes()).is_err() {
                return;
            }
            sound |= method == "SETUP" && text.contains("trackID=1");
            if method == "PLAY" && sound {
                return send_sound(stream);
            }
            if method == "PLAY" && matches!(mode, Mode::Plays | Mode::MainLate | Mode::Audio) {
                send_video(stream, usize::MAX);
                // o outro lado fechou
                let sub = text.contains("subtype=1");
                return log.lock().unwrap().push(format!("FECHOU extra={sub}"));
            }
            if method == "PLAY" && mode == Mode::Stalls {
                send_video(stream.try_clone().unwrap(), 5);
            }
        }
    }

    /// Cada NAL num pacote RTP entrelaçado, repetindo as 5 amostras até o outro lado fechar.
    fn send_video(mut stream: TcpStream, count: usize) {
        let frames: Vec<Vec<u8>> = (1..=5)
            .map(|n| std::fs::read(format!("{}/tests/fixtures/h264/{n:02}.bin", env!("CARGO_MANIFEST_DIR"))).unwrap())
            .collect();
        let (mut sequence, mut time) = (0u16, 0u32);
        for frame in frames.iter().cycle().take(count) {
            let starts: Vec<usize> = (0..frame.len().saturating_sub(2)).filter(|&i| frame[i..i + 3] == [0, 0, 1]).collect();
            for (n, &start) in starts.iter().enumerate() {
                let mut end = starts.get(n + 1).copied().unwrap_or(frame.len());
                while end > start + 3 && frame[end - 1] == 0 {
                    end -= 1;
                }
                let nal = &frame[start + 3..end];
                let marker = if n + 1 == starts.len() { 0x80 } else { 0 };
                let mut packet = vec![0x80, 96 | marker];
                packet.extend(sequence.to_be_bytes());
                packet.extend(time.to_be_bytes());
                packet.extend(7u32.to_be_bytes());
                packet.extend_from_slice(nal);
                let mut interleaved = vec![b'$', 0];
                interleaved.extend((packet.len() as u16).to_be_bytes());
                interleaved.extend(packet);
                if stream.write_all(&interleaved).is_err() {
                    return;
                }
                sequence = sequence.wrapping_add(1);
            }
            time = time.wrapping_add(18_000);
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    pub fn authenticated(requests: &Mutex<Vec<String>>) -> usize {
        requests.lock().unwrap().iter().filter(|r| r.contains("Authorization:")).count()
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;
    use crate::decode::{Decoder, Picture};
    use std::time::Instant;

    fn to(port: u16) -> Credentials {
        Credentials {
            host: "127.0.0.1".into(),
            rtsp_port: port,
            web_port: 80,
            user: "teste".into(),
            password: "senha falsa ç".into(),
        }
    }

    #[tokio::test]
    async fn only_cameras_that_announce_audio_have_it() {
        let (with, _) = rtsp(Mode::Audio);
        let (without, _) = rtsp(Mode::Plays);
        let (refused, requests) = rtsp(Mode::Refuses);
        assert_eq!(has_audio(&to(with), 0).await, Ok(true));
        assert_eq!(has_audio(&to(without), 0).await, Ok(false));
        assert_eq!(has_audio(&to(refused), 0).await, Err(End::Refused));
        assert_eq!(authenticated(&requests), 1);
    }

    #[tokio::test]
    async fn listening_asks_only_for_the_sound() {
        let (port, requests) = rtsp(Mode::Audio);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let c = to(port);
        let mut hear = move |law: Law, data: &[u8]| {
            let _ = tx.send((law, data.to_vec()));
        };
        let heard = tokio::select! {
            end = listen(&c, 0, &mut hear) => panic!("terminou antes: {end:?}"),
            heard = rx.recv() => heard.unwrap(),
        };
        assert_eq!(heard, (Law::Alaw, vec![0xAA; 160]));
        assert!(!requests.lock().unwrap().iter().any(|r| r.starts_with("SETUP") && r.contains("trackID=0")));
    }

    #[test]
    fn the_address_never_carries_the_login() {
        assert_eq!(url("10.0.0.2", 554, 2, Stream::Sub), "rtsp://10.0.0.2:554/cam/realmonitor?channel=3&subtype=1");
        assert_eq!(url("nvr.local", 8554, 0, Stream::Main), "rtsp://nvr.local:8554/cam/realmonitor?channel=1&subtype=0");
    }

    #[tokio::test]
    async fn a_playing_stream_delivers_annex_b_frames_the_decoder_accepts() {
        let (port, _) = rtsp(Mode::Plays);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let c = to(port);
        let mut send = move |codec: Codec, data: &[u8], _key: bool| {
            let _ = tx.send((codec, data.to_vec()));
        };
        let mut frames = Vec::new();
        tokio::select! {
            end = run(&c, 0, Stream::Sub, Duration::from_secs(5), &mut send) => panic!("terminou antes: {end:?}"),
            () = async {
                while frames.len() < 10 {
                    frames.push(rx.recv().await.unwrap());
                }
            } => {}
        }
        let mut decoder = Decoder::new(Codec::H264, None).unwrap();
        let mut sizes = Vec::new();
        for (codec, data) in &frames {
            assert_eq!(*codec, Codec::H264);
            decoder
                .decode(data, &mut |p| {
                    if let Picture::Cpu { width, height, .. } = p {
                        sizes.push((width, height));
                    }
                })
                .unwrap();
        }
        assert!(sizes.len() >= 5, "{sizes:?}");
        assert!(sizes.iter().all(|s| *s == (320, 240)));
    }

    #[tokio::test]
    async fn a_refused_password_is_sent_exactly_once() {
        let (port, requests) = rtsp(Mode::Refuses);
        let end = run(&to(port), 0, Stream::Sub, Duration::from_secs(5), &mut |_, _, _| {}).await;
        assert_eq!(end, End::Refused);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(authenticated(&requests), 1);
    }

    #[tokio::test]
    async fn a_silent_server_gives_up_at_the_deadline() {
        let (port, requests) = rtsp(Mode::Silent);
        let start = Instant::now();
        let end = run(&to(port), 0, Stream::Sub, Duration::from_secs(1), &mut |_, _, _| {}).await;
        assert_eq!(end, End::NoAnswer);
        assert!(start.elapsed() < Duration::from_secs(3));
        assert_eq!(authenticated(&requests), 0);
    }

    #[tokio::test]
    async fn nothing_listening_is_a_network_error() {
        let end = run(&to(1), 0, Stream::Sub, Duration::from_secs(10), &mut |_, _, _| {}).await;
        assert!(matches!(end, End::Network(_)), "{end:?}");
    }

    #[tokio::test]
    async fn a_stream_that_goes_quiet_is_a_network_error() {
        let (port, _) = rtsp(Mode::Stalls);
        let start = Instant::now();
        let end = run(&to(port), 0, Stream::Sub, Duration::from_secs(5), &mut |_, _, _| {}).await;
        assert_eq!(end, End::Network("sem imagem".into()));
        assert!(start.elapsed() >= Duration::from_secs(10));
    }
}
