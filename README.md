<p align="center">
  <img src="assets/sabumic-logo.png" alt="SabuMic" width="220">
</p>

<h1 align="center">SabuMic - noise suppressor</h1>

<p align="center">
  <b>Supressão de ruído por IA no microfone do sistema inteiro, em um único .exe em Rust.</b><br>
  <i>AI noise suppression for your whole system microphone, in a single Rust .exe — like Krisp / NVIDIA Broadcast, free and open source.</i>
</p>

---

O SabuMic limpa sua voz com IA (ventilador, chiado, teclado, ruído do ambiente) e entrega o áudio limpo num microfone virtual. Discord, jogos, OBS e qualquer programa ouvem só a sua voz — sem você configurar nada em cada app.

## ✨ Destaques

- 🦀 **Rust puro, um exe só** (~1,7 MB) — sem instalador, sem runtime, sem Node/.NET
- ⚡ **Latência mínima**: WASAPI low-latency (`IAudioClient3`), thread de áudio event-driven (MMCSS *Pro Audio*), IA em frames de 10 ms, zero alocação no loop de áudio — latência adicionada típica **< 30 ms**, sem pesar no jogo (sem input lag)
- 🎧 **Monitor de saída**: botão "Ouvir saída" toca no seu fone exatamente o que o Discord recebe, já limpo pela IA, com volume próprio
- 🖥️ **Permanente**: se instala sozinho, inicia com o Windows na bandeja já ligado, reconecta se o microfone trocar
- 🎚️ Intensidade ajustável (Desligada / Normal / Forte / Máxima), medidores de entrada/saída, status claro na janela
- 🐱 Logo própria no exe, na janela e na bandeja

## 🔧 Como funciona

```
Microfone real → SabuMic (passa-alta + IA nnnoiseless/RNNoise + gate + compressor)
              → microfone virtual (VB-CABLE) → Discord / jogo / OBS
```

A IA é o [nnnoiseless](https://github.com/jneem/nnnoiseless), port em Rust do [RNNoise](https://github.com/xiph/rnnoise): ela reconhece o que é voz humana e suprime o resto. No teste interno com voz + ventilador/chiado, o ruído nas pausas caiu **−50 dB (Forte)** a **−69 dB (Máxima)**, preservando a voz.

> **Sobre o VB-CABLE:** um microfone virtual exige um driver assinado. O SabuMic usa o [VB-CABLE](https://vb-audio.com/Cable/) (grátis/donationware, da VB-Audio), baixado **do site oficial** na primeira execução — ele **não** é embutido nem redistribuído neste projeto.

## 🚀 Instalação (usuário)

1. Baixe o **`SabuMic.exe`** na página de [Releases](../../releases) e clique nele.
2. Ele se instala sozinho em `%LOCALAPPDATA%\SabuMic`, liga o início com o Windows e abre a janela de status.
3. Se faltar o microfone virtual, ele baixa o pacote oficial do VB-CABLE e abre o instalador deles: aceite o UAC, clique **Install Driver** e reinicie uma vez.
4. Pronto: o SabuMic define o microfone virtual (`CABLE Output`) como padrão do Windows. No Discord, deixe a entrada em `CABLE Output`/Padrão e **desligue o Krisp** dele (processar duas vezes piora a voz).

Fechar a janela só minimiza para a bandeja. Botão direito no ícone da bandeja: abrir, ligar/desligar, ouvir saída, desinstalar, sair.

> 🎧 Ao usar o monitor "Ouvir saída", use **fone**. Em caixa de som o microfone capta o som de volta e dá eco.

## 🛠️ Compilar do código

Requisitos: [Rust](https://rustup.rs/) e Windows (o app usa WASAPI/Win32).

```powershell
git clone https://github.com/<usuario>/SabuMic.git
cd SabuMic
cargo build --release
# executável em target\release\sabumic.exe
```

`cargo run -- --selftest` mede a supressão da IA com sinal sintético.

Estrutura: `src/win.rs` (app Windows/WASAPI/bandeja), `src/dsp.rs` (pipeline de áudio + IA), `src/main.rs` (entrada), `build.rs` + `sabu.rc` (ícone/metadados do exe).

## 📄 Licença

Código sob licença **MIT** — veja [LICENSE](LICENSE). Componentes de terceiros em [NOTICE](NOTICE).

A logo é uma ilustração de fã inspirada no personagem Cait Sith; os direitos do personagem pertencem aos seus respectivos donos. O código é open source; a logo não é coberta pela licença MIT.

---

Feito por **Marco Vieira (SabuDev)** 🐱
