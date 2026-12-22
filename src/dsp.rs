// SabuMic DSP: passa-alta + IA (nnnoiseless = port Rust do RNNoise) + gate + compressor.
// Float mono 48kHz em [-1,1], frames de 480 amostras (10ms). Sem alocacao no loop.
use nnnoiseless::DenoiseState;

pub const FRAME: usize = 480;

pub struct Dsp {
    state: Box<DenoiseState<'static>>,
    pub level: u8, // 0 desligada 1 normal 2 forte 3 maxima
    hp_x1: f32, hp_x2: f32, hp_y1: f32, hp_y2: f32,
    gate_gain: f32,
    pub vad: f32,
    pub in_level: f32,
    pub out_level: f32,
    dry: [f32; FRAME],
    wet: [f32; FRAME],
}

impl Dsp {
    pub fn new(level: u8) -> Self {
        Self { state: DenoiseState::new(), level,
            hp_x1:0.0,hp_x2:0.0,hp_y1:0.0,hp_y2:0.0, gate_gain:1.0,
            vad:0.0, in_level:0.0, out_level:0.0, dry:[0.0;FRAME], wet:[0.0;FRAME] }
    }
    pub fn process(&mut self, buf: &mut [f32; FRAME]) {
        let mut peak = 0f32;
        for &v in buf.iter() { peak = peak.max(v.abs()); }
        self.in_level = peak.max(self.in_level * 0.92);
        if self.level == 0 { self.out_level = self.in_level; self.vad = 0.0; return; }
        // passa-alta biquad 100Hz Q=0.707 @48k
        const B0:f32=0.9908; const B1:f32=-1.9816; const B2:f32=0.9908;
        const A1:f32=-1.9814; const A2:f32=0.9819;
        for i in 0..FRAME {
            let x = buf[i];
            let y = B0*x + B1*self.hp_x1 + B2*self.hp_x2 - A1*self.hp_y1 - A2*self.hp_y2;
            self.hp_x2=self.hp_x1; self.hp_x1=x; self.hp_y2=self.hp_y1; self.hp_y1=y;
            self.dry[i] = y * 32768.0;
        }
        self.vad = self.state.process_frame(&mut self.wet, &self.dry);
        let blend = if self.level == 1 { 0.65 } else { 1.0 };
        let target = if self.level == 3 {
            if self.vad < 0.35 { 0.12 } else if self.vad < 0.6 { 0.55 } else { 1.0 }
        } else { 1.0 };
        let k = if target < self.gate_gain { 0.25 } else { 0.6 };
        self.gate_gain += (target - self.gate_gain) * k;
        let mut opeak = 0f32;
        for i in 0..FRAME {
            let dry = self.dry[i] / 32768.0;
            let wet = self.wet[i] / 32768.0;
            let mut y = (dry * (1.0 - blend) + wet * blend) * self.gate_gain;
            let ay = y.abs();
            if ay > 0.89 { y = (0.89 + (ay - 0.89) * 0.25).copysign(y); }
            buf[i] = y.clamp(-1.0, 1.0);
            opeak = opeak.max(buf[i].abs());
        }
        self.out_level = opeak.max(self.out_level * 0.92);
    }
}

/// Selftest: voz sintetica (harmonicos com vibrato) + ventilador/chiado.
/// Retorna (reducao_ruido_db_forte, reducao_db_maxima, voz_preservada_db_maxima).
pub fn selftest() -> (f32, f32, f32) {
    fn gen() -> Vec<f32> {
        let sr = 48000f32; let n = 48000 * 4;
        let mut out = Vec::with_capacity(n);
        let mut seed = 0x12345678u32; let mut lp = 0f32;
        for i in 0..n {
            let t = i as f32 / sr;
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let white = ((seed >> 9) as f32 / 8388608.0) - 1.0;
            lp += 0.08 * (white - lp); // ruido grave tipo ventilador
            let fan = lp * 0.35 + white * 0.03 + (t * 120.0 * std::f32::consts::TAU).sin() * 0.02;
            // voz so entre 1.0s e 3.0s, com silabas
            let voice = if t > 1.0 && t < 3.0 {
                let syl = if (t * 4.0) % 1.0 < 0.7 { 1.0 } else { 0.15 };
                let f0 = 130.0 + (t * 5.0).sin() * 12.0;
                let mut v = 0f32;
                for h in 1..=12 { v += (t * f0 * h as f32 * std::f32::consts::TAU).sin() / h as f32; }
                v * 0.16 * syl
            } else { 0.0 };
            out.push(voice + fan);
        }
        out
    }
    fn rms(s: &[f32]) -> f32 { (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt() }
    let input = gen();
    let run = |level: u8| -> Vec<f32> {
        let mut dsp = Dsp::new(level);
        let mut sig = input.clone();
        for chunk in sig.chunks_exact_mut(FRAME) {
            let mut frame = [0f32; FRAME];
            frame.copy_from_slice(chunk);
            dsp.process(&mut frame);
            chunk.copy_from_slice(&frame);
        }
        sig
    };
    // pausa: 3.4s..4.0s (IA ja adaptada); voz: 1.5s..2.5s
    let pause_in = rms(&input[163200..192000]);
    let voice_in = rms(&input[72000..120000]);
    let forte = run(2); let maxima = run(3);
    let db = |a: f32, b: f32| 20.0 * (a / b.max(1e-9)).log10();
    (db(pause_in, rms(&forte[163200..192000])),
     db(pause_in, rms(&maxima[163200..192000])),
     db(rms(&maxima[72000..120000]), voice_in))
}
