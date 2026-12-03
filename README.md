# SimRust

<img src="icons/simrust/linux/hicolor/128x128/apps/simrust.png" alt="Ícone do SimRust: uma câmera de segurança" width="96">

Visualizador ao vivo, escrito em Rust, para NVRs usados com o Intelbras SIM Next. A ideia é ter um programa mais leve que o original para a tarefa do dia a dia: olhar as câmeras.

> **Projeto não oficial.** Não tem vínculo com a Intelbras nem com a Dahua. Não inclui código, imagens, marcas nem DLLs delas: o SimRust carrega, em tempo de execução, as DLLs do SIM Next que já estiver instalado no computador.

## O que faz

- Login por IP ou domínio (porta padrão 37777).
- Lista de canais com os nomes configurados no NVR.
- Mosaico de 1, 4, 9 ou 16 câmeras, com paginação.
- Clique duplo amplia uma câmera; outro clique duplo volta ao mosaico.
- Stream por câmera: **Auto**, **Principal** ou **Extra**, pelo botão na legenda. No Auto, o mosaico usa o extra e a câmera ampliada usa o principal; se um falhar, tenta o outro.
- Decodificação pela placa de vídeo, com volta automática para o processador. Cada quadro mostra "GPU" ou "CPU".
- Reconecta sozinho quando a rede cai.

Fora do escopo: gravações e reprodução, PTZ, áudio, alarmes, configuração do aparelho e acesso por Intelbras Cloud.

## Requisitos

- Windows 10 ou 11, 64 bits.
- SIM Next instalado em `C:\Program Files\Intelbras\SIMNext\SIM Next` (testado com a versão 1.25.4.1203). O caminho é fixo.
- Visual C++ Redistributable (`VCRUNTIME140.dll`), normalmente já presente.

## Instalar

Baixe o `SimRust-Setup-x.y.z.exe` em [Releases](https://github.com/josemurilors/SIMrust/releases) e execute. A instalação é só para o usuário atual, sem pedir administrador. O instalador não é assinado, então o Windows pode exibir um aviso de segurança.

## Dados guardados

- Endereço, porta, usuário e a escolha de stream: `%APPDATA%\simrust\`.
- Senha: Gerenciador de Credenciais do Windows, salva só depois de um login aceito.

Depois de uma queda, o programa só repete o login quando a falha é de rede. Se o NVR recusar a senha, ele para e volta à tela de login, para não bloquear a conta.

## Compilar

Precisa do Rust 1.88 ou mais novo (toolchain MSVC).

```powershell
cargo build --release
```

Os testes carregam as DLLs, então exigem o SIM Next instalado:

```powershell
cargo test
```

Para gerar o instalador, com o [Inno Setup](https://jrsoftware.org/isinfo.php) depois do `cargo build --release`:

```powershell
iscc installer\simrust.iss
```

## Limitações conhecidas

- Se um stream entregar dados mas a imagem ficar preta, o programa não percebe. Escolha o outro stream pelo botão.
- A escolha de stream é guardada pelo número do canal, não por NVR.
- Para trocar de NVR é preciso fechar e abrir o programa.
- O ganho de desempenho em relação ao SIM Next ainda não foi medido.
