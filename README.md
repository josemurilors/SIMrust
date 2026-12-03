# SimRust

<img src="icons/simrust/linux/hicolor/128x128/apps/simrust.png" alt="Ícone do SimRust: uma câmera de segurança" width="96">

Visualizador ao vivo, escrito em Rust, para NVRs usados com o Intelbras SIM Next. A ideia é ter um programa mais leve que o original para a tarefa do dia a dia: olhar as câmeras. A partir da 0.3.0 não precisa do SIM Next: fala direto com o NVR por RTSP e decodifica com o FFmpeg.

> **Projeto não oficial.** Não tem vínculo com a Intelbras nem com a Dahua e não inclui código, imagens, marcas nem DLLs delas.

## O que faz

- Login por IP ou domínio, usando a porta de vídeo (RTSP, padrão 554) e a porta web (padrão 80).
- Lista de canais com os nomes configurados no NVR.
- Mosaico de 1, 4, 9, 16, 25 ou 36 câmeras, com paginação.
- Caixa ao lado de cada nome para tirar do mosaico as câmeras que não funcionam; nada é pedido ao NVR por elas.
- Zoom na imagem: a roda do mouse aproxima até 8x o ponto sob o cursor; arrastar move a imagem.
- Som (G.711): botão **Ouvir** na legenda das câmeras que enviam áudio. Uma câmera por vez, começa desligado; o volume é o do Windows.
- Clique duplo amplia uma câmera; outro clique duplo volta ao mosaico. O mosaico continua conectado: ampliar mostra na hora a imagem que já tocava, até o principal chegar, e voltar não reconecta.
- Stream por câmera: **Auto**, **Principal** ou **Extra**, pelo botão na legenda. No Auto, o mosaico usa o extra e a câmera ampliada usa o principal; se um falhar, tenta o outro. Enquanto o principal carrega, o quadro mostra o extra.
- Decodificação pela placa de vídeo, com volta automática para o processador. Cada quadro mostra "GPU" ou "CPU".
- Reconecta sozinho quando a rede cai.
- Pausa o vídeo 15 s depois de a janela ser minimizada ou perder o foco, e retoma ao voltar. O som ligado continua. A caixa **Pausar fora de foco** desliga isso (para quem deixa as câmeras num segundo monitor).

Fora do escopo: gravações e reprodução, PTZ, alarmes, configuração do aparelho e acesso por Intelbras Cloud.

## Requisitos

- Windows 10 ou 11, 64 bits.
- Placa de vídeo com suporte a vídeo no Direct3D 11 (máquinas virtuais sem ela não funcionam).
- NVR com RTSP e interface web acessíveis, com login digest.
- Visual C++ Redistributable (`VCRUNTIME140.dll`), normalmente já presente.

## Instalar

Baixe o `SimRust-Setup-x.y.z.exe` em [Releases](https://github.com/josemurilors/SIMrust/releases) e execute. A instalação é só para o usuário atual, sem pedir administrador. O instalador não é assinado, então o Windows pode exibir um aviso de segurança.

## Dados guardados

- Endereço, portas, usuário, a escolha de stream, as câmeras desmarcadas e a opção de pausa: `%APPDATA%\simrust\`. Quem vem da 0.2.0 tem endereço e usuário aproveitados, mas digita a senha uma vez.
- Senha: Gerenciador de Credenciais do Windows, salva só depois de um login aceito.

Depois de uma queda, o programa só repete o login quando a falha é de rede. Se o NVR recusar a senha, ele para e volta à tela de login, para não bloquear a conta.

## Compilar

Precisa do Rust 1.88 ou mais novo (toolchain MSVC) e das ferramentas de C++ do Visual Studio. O FFmpeg (LGPL, cerca de 83 MB) é baixado uma vez para `third_party\`:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\get-ffmpeg.ps1
```

```powershell
cargo build --release
```

Os testes usam um NVR falso no próprio computador; os de desenho precisam de placa de vídeo:

```powershell
cargo test
```

Para gerar o instalador, com o [Inno Setup](https://jrsoftware.org/isinfo.php) depois do `cargo build --release`:

```powershell
iscc installer\simrust.iss
```

## Limitações conhecidas

- Em alguns NVRs o stream extra não responde em certas câmeras; no Auto o programa passa a usar o principal. Vale habilitar o extra na configuração do NVR.
- O stream principal pode demorar a começar (já medimos até 21 s).
- Cada câmera no principal usa bastante memória de vídeo (cerca de 100 MB em 1080p). Em grades grandes, prefira **Auto** e desmarque o que não funciona.
- Som só em G.711; câmeras com áudio em AAC não mostram o botão. O botão pode demorar a aparecer.
- O ganho de desempenho em relação ao SIM Next não foi medido.
- A escolha de stream é guardada pelo número do canal, não por NVR.
- Para trocar de NVR é preciso fechar e abrir o programa.
- A situação de patentes do H.265 não foi avaliada.

## Licenças de terceiros

O instalador inclui DLLs do FFmpeg sob a LGPL 3; veja [installer/LICENSE-FFmpeg.txt](installer/LICENSE-FFmpeg.txt).
