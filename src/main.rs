#![cfg_attr(windows, windows_subsystem = "windows")]
mod dsp;
#[cfg(windows)]
mod win;

fn main() {
    #[cfg(windows)]
    win::main();
    #[cfg(not(windows))]
    {
        let (forte, maxima, voz) = dsp::selftest();
        println!("SabuMic DSP selftest: ruido pausa Forte -{:.1} dB | Maxima -{:.1} dB | voz Maxima {:+.1} dB", forte, maxima, voz);
    }
}
