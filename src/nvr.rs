//! Login e nomes dos canais pela interface web do NVR.

use std::time::Duration;

/// Sem `Debug` de propósito: a senha não pode ir parar num log.
#[derive(Clone)]
pub struct Credentials {
    pub host: String,
    pub rtsp_port: u16,
    pub web_port: u16,
    pub user: String,
    pub password: String,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// Usuário ou senha recusados: nunca repetir sozinho.
    Refused,
    Network,
    Other,
}

#[derive(Debug)]
pub struct LoginError {
    pub kind: Kind,
    pub message: String,
}

const PATH: &str = "/cgi-bin/configManager.cgi?action=getConfig&name=ChannelTitle";

pub fn validate(c: &Credentials) -> Result<(), String> {
    for (nome, valor) in [("Endereço", &c.host), ("Usuário", &c.user), ("Senha", &c.password)] {
        if valor.is_empty() {
            return Err(format!("{nome}: preencha o campo"));
        }
        if valor.chars().any(char::is_control) {
            return Err(format!("{nome}: contém caractere inválido"));
        }
    }
    // o endereço vai dentro de URLs: nada que mude para onde a senha é enviada
    if c.host.contains(['/', '@', '?', '#']) || c.host.contains(char::from(92u8)) || c.host.chars().any(char::is_whitespace) {
        return Err("Endereço: use só o IP ou o nome".into());
    }
    if c.rtsp_port == 0 || c.web_port == 0 {
        return Err("Porta: use um número de 1 a 65535".into());
    }
    Ok(())
}

fn error(kind: Kind, message: impl Into<String>) -> LoginError {
    LoginError { kind, message: message.into() }
}

/// Nomes dos canais; o tamanho é o número de canais. Um único pedido autenticado.
pub fn login(c: &Credentials) -> Result<Vec<String>, LoginError> {
    validate(c).map_err(|message| error(Kind::Other, message))?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0) // a senha não segue para outro endereço
        .max_redirects_will_error(false)
        .proxy(None) // nem passa por um intermediário
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let url = format!("http://{}:{}{PATH}", c.host, c.web_port);
    let network = |e: ureq::Error| error(Kind::Network, format!("Sem resposta do NVR: {e}"));
    let other = |status: u16| error(Kind::Other, format!("A interface web do NVR respondeu {status}"));

    let first = agent.get(&url).call().map_err(network)?;
    if first.status().as_u16() != 401 {
        return Err(other(first.status().as_u16()));
    }
    let mut prompt = first
        .headers()
        .get("www-authenticate")
        .and_then(|v| v.to_str().ok())
        .and_then(|challenge| digest_auth::parse(challenge).ok())
        .ok_or_else(|| error(Kind::Other, "O NVR pediu um login que não é digest; a senha não foi enviada"))?;
    let context = digest_auth::AuthContext::new(c.user.as_str(), c.password.as_str(), PATH);
    let answer = prompt
        .respond(&context)
        .map_err(|_| error(Kind::Other, "Não entendi o pedido de login do NVR"))?
        .to_header_string();
    let mut second = agent.get(&url).header("Authorization", answer).call().map_err(network)?;
    match second.status().as_u16() {
        200 => {}
        401 => return Err(error(Kind::Refused, "Usuário ou senha recusados")),
        status => return Err(other(status)),
    }
    let body = second.body_mut().read_to_string().map_err(network)?;
    let names = parse_names(&body);
    if names.is_empty() {
        return Err(error(Kind::Other, "O NVR não listou nenhum canal"));
    }
    Ok(names.into_iter().enumerate().map(|(i, n)| if n.is_empty() { format!("Canal {}", i + 1) } else { n }).collect())
}

/// `table.ChannelTitle[3].Name=ENTRADA` -> o quarto nome.
fn parse_names(body: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for line in body.lines() {
        let Some(rest) = line.trim().strip_prefix("table.ChannelTitle[") else { continue };
        let Some((index, name)) = rest.split_once("].Name=") else { continue };
        let Ok(index) = index.parse::<usize>() else { continue };
        if index < 256 {
            names.resize(names.len().max(index + 1), String::new());
            names[index] = name.to_string();
        }
    }
    names
}

#[cfg(test)]
pub mod fake {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// Servidor falso em 127.0.0.1: responde na ordem dada e guarda os pedidos recebidos.
    pub fn web(replies: Vec<String>) -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        std::thread::spawn(move || {
            for reply in replies {
                let Ok((mut stream, _)) = listener.accept() else { return };
                let mut request = Vec::new();
                let mut byte = [0u8; 1];
                while !request.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
                    request.push(byte[0]);
                }
                log.lock().unwrap().push(String::from_utf8_lossy(&request).into_owned());
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        (port, requests)
    }

    pub fn reply(status: &str, header: &str, body: &str) -> String {
        format!("HTTP/1.1 {status}\r\n{header}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    }

    pub fn challenge() -> String {
        reply("401 Unauthorized", "WWW-Authenticate: Digest realm=\"x\", nonce=\"abc\", qop=\"auth\"\r\n", "")
    }

    pub fn authenticated(requests: &Mutex<Vec<String>>) -> usize {
        requests.lock().unwrap().iter().filter(|r| r.to_ascii_lowercase().contains("authorization:")).count()
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;

    fn to(port: u16) -> Credentials {
        Credentials {
            host: "127.0.0.1".into(),
            rtsp_port: 554,
            web_port: port,
            user: "teste".into(),
            password: "senha falsa ç".into(),
        }
    }

    #[test]
    fn accepted_login_returns_names_in_order() {
        let body = "table.ChannelTitle[1].Name=DOIS\r\ntable.ChannelTitle[0].Name=UM\r\ntable.ChannelTitle[2].Name=\r\n";
        let (port, requests) = web(vec![challenge(), reply("200 OK", "", body)]);
        assert_eq!(login(&to(port)).ok().unwrap(), ["UM", "DOIS", "Canal 3"]);
        assert_eq!(authenticated(&requests), 1);
    }

    #[test]
    fn a_refused_password_is_sent_exactly_once() {
        let (port, requests) = web(vec![challenge(), challenge(), challenge()]);
        let error = login(&to(port)).unwrap_err();
        assert_eq!(error.kind, Kind::Refused);
        assert!(!error.message.contains("senha falsa"));
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(authenticated(&requests), 1);
    }

    #[test]
    fn without_a_digest_challenge_the_password_is_never_sent() {
        let basic = reply("401 Unauthorized", "WWW-Authenticate: Basic realm=\"x\"\r\n", "");
        let (port, requests) = web(vec![basic.clone(), basic]);
        assert_eq!(login(&to(port)).unwrap_err().kind, Kind::Other);
        assert_eq!(authenticated(&requests), 0);
    }

    #[test]
    fn nothing_listening_is_a_network_error() {
        assert_eq!(login(&to(1)).unwrap_err().kind, Kind::Network);
    }

    #[test]
    fn names_come_out_in_channel_order() {
        let body = "table.ChannelTitle[1].Name=B\r\ntable.ChannelTitle[0].Name=A = 1\r\ntable.ChannelTitle[0].Other=x\r\n";
        assert_eq!(parse_names(body), ["A = 1", "B"]);
    }

    #[test]
    fn fields_that_could_change_the_address_are_refused() {
        assert!(validate(&to(80)).is_ok());
        for host in ["", "10.0.0.2/x", "a@10.0.0.2", "10.0.0.2 ", "a\r\nb"] {
            assert!(validate(&Credentials { host: host.into(), ..to(80) }).is_err(), "{host:?}");
        }
        assert!(validate(&Credentials { user: String::new(), ..to(80) }).is_err());
        assert!(validate(&Credentials { password: "a\nb".into(), ..to(80) }).is_err());
        assert!(validate(&Credentials { rtsp_port: 0, ..to(80) }).is_err());
        assert!(validate(&Credentials { web_port: 0, ..to(80) }).is_err());
    }
}
