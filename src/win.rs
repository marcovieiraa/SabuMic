// SabuMic 2.0 (Rust) — exe unico: instala-se, configura tudo e fica na bandeja.
// Mic real (WASAPI baixa latencia) -> IA -> microfone virtual (VB-CABLE oficial).
#![allow(non_snake_case, dead_code)]
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::Mutex;
use windows::core::{Interface, GUID, HRESULT, IUnknown, PCWSTR};
use windows::Win32::UI::Controls::*;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::Multimedia::*;
use windows::Win32::Networking::WinInet::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::dsp::{Dsp, FRAME};

const VERSION: &str = "2.0.2";
const CABLE_URL: &str = "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip";
const WM_TRAY: u32 = WM_APP + 1;
const WM_SHOW_MAIN: u32 = WM_APP + 2; // 2o clique: traz a janela pra frente
const ID_TOGGLE: usize = 101;
const ID_MIC: usize = 102;
const ID_LEVEL: usize = 103;
const ID_DRIVER: usize = 104;
const ID_AUTOSTART: usize = 105;
const ID_DEFAULTMIC: usize = 106;
const ID_STATUS: usize = 107;
const ID_MONITOR: usize = 108;
const ID_MONITOR_VOL: usize = 109;
const ID_MONITOR_WARN: usize = 110;

static RUNNING: AtomicBool = AtomicBool::new(false);
static QUIT: AtomicBool = AtomicBool::new(false);
static LEVEL: AtomicU8 = AtomicU8::new(3);
static IN_LVL: AtomicU32 = AtomicU32::new(0);
static OUT_LVL: AtomicU32 = AtomicU32::new(0);
static HAS_CABLE: AtomicBool = AtomicBool::new(false);
static STATUS: Mutex<String> = Mutex::new(String::new());
static MIC_ID: Mutex<String> = Mutex::new(String::new());
static MICS: Mutex<Vec<Dev>> = Mutex::new(Vec::new());
static HWND_MAIN: AtomicU32 = AtomicU32::new(0); // HWND como usize truncado nao; usa Mutex
static MAIN_HWND: Mutex<isize> = Mutex::new(0);
// Monitor "ouvir saida": comeca SEMPRE desligado (evita eco/susto no boot).
static MONITOR_ON: AtomicBool = AtomicBool::new(false);
static MONITOR_VOL: AtomicU8 = AtomicU8::new(80); // 0..100, salvo na config
static MONITOR_ERR: Mutex<String> = Mutex::new(String::new());
// Ring fixo do monitor (100ms): produtor = thread de audio (try_lock, nunca
// bloqueia a saida pro VB-CABLE); consumidor = thread do monitor.
struct MonitorRing { buf: [f32; 4800], head: usize, tail: usize, len: usize }
static MONITOR_RING: Mutex<MonitorRing> = Mutex::new(MonitorRing { buf: [0.0; 4800], head: 0, tail: 0, len: 0 });
fn monitor_push(frame: &[f32]) {
    if let Ok(mut r) = MONITOR_RING.try_lock() {
        // mantem latencia baixa: se acumulou >60ms, descarta o velho
        while r.len > 2880 { r.head = (r.head + 1) % r.buf.len(); r.len -= 1; }
        for &v in frame {
            if r.len == r.buf.len() { r.head = (r.head + 1) % r.buf.len(); r.len -= 1; }
            let t = r.tail; r.buf[t] = v; r.tail = (r.tail + 1) % r.buf.len(); r.len += 1;
        }
    } // lock ocupado: descarta o frame do monitor, principal intacto
}
fn monitor_pop(out: &mut [f32]) -> usize {
    let mut r = MONITOR_RING.lock().unwrap();
    let n = out.len().min(r.len);
    for slot in out.iter_mut().take(n) {
        *slot = r.buf[r.head]; r.head = (r.head + 1) % r.buf.len(); r.len -= 1;
    }
    n
}
fn monitor_clear() {
    if let Ok(mut r) = MONITOR_RING.try_lock() { r.head = 0; r.tail = 0; r.len = 0; }
}

#[derive(Clone)]
struct Dev { id: String, name: String }

fn wide(s: &str) -> Vec<u16> { OsString::from(s).encode_wide().chain([0]).collect() }
fn pcw(s: &str) -> PCWSTR { PCWSTR(wide(s).as_ptr()) } // cuidado: temporario; usar wide() guardado
fn from_wide(p: *const u16) -> String {
    if p.is_null() { return String::new(); }
    let mut len = 0; unsafe { while *p.add(len) != 0 { len += 1; } }
    OsString::from_wide(unsafe { std::slice::from_raw_parts(p, len) }).to_string_lossy().into_owned()
}
fn app_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("SabuMic")
}
fn log(msg: &str) {
    let dir = app_dir(); let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("sabumic.log")) {
        use std::io::Write;
        let _ = writeln!(f, "[{}] {}", VERSION, msg);
    }
}
fn set_status(s: &str) {
    *STATUS.lock().unwrap() = s.to_string();
    log(s);
    let h = *MAIN_HWND.lock().unwrap();
    if h != 0 { unsafe { let _ = InvalidateRect(Some(HWND(h as *mut _)), None, false); } }
}
fn msgbox(text: &str, title: &str, flags: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let t = wide(text); let ti = wide(title);
    unsafe { MessageBoxW(None, PCWSTR(t.as_ptr()), PCWSTR(ti.as_ptr()), flags) }
}

// ---------------------------------------------------------------- config
#[derive(Clone)]
struct Config { mic_id: String, level: u8, enabled: bool, autostart: bool, default_mic: bool, monitor_volume: u8 }
impl Default for Config {
    fn default() -> Self { Self { mic_id: String::new(), level: 3, enabled: true, autostart: true, default_mic: true, monitor_volume: 80 } }
}
fn load_config() -> Config {
    let mut c = Config::default();
    if let Ok(txt) = std::fs::read_to_string(app_dir().join("config.txt")) {
        for line in txt.lines() {
            if let Some((k, v)) = line.split_once('=') {
                match k.trim() {
                    "mic_id" => c.mic_id = v.trim().to_string(),
                    "level" => c.level = v.trim().parse().unwrap_or(3),
                    "enabled" => c.enabled = v.trim() == "1",
                    "autostart" => c.autostart = v.trim() == "1",
                    "default_mic" => c.default_mic = v.trim() == "1",
                    "monitor_volume" => c.monitor_volume = v.trim().parse::<u8>().unwrap_or(80).min(100),
                    _ => {}
                }
            }
        }
    }
    c
}
fn save_config(c: &Config) {
    let dir = app_dir(); let _ = std::fs::create_dir_all(&dir);
    let txt = format!("mic_id={}\nlevel={}\nenabled={}\nautostart={}\ndefault_mic={}\nmonitor_volume={}\n",
        c.mic_id, c.level, c.enabled as u8, c.autostart as u8, c.default_mic as u8, c.monitor_volume);
    let _ = std::fs::write(dir.join("config.txt"), txt);
}
static CONFIG: Mutex<Option<Config>> = Mutex::new(None);
fn cfg() -> Config { CONFIG.lock().unwrap().clone().unwrap_or_default() }
fn cfg_update(f: impl FnOnce(&mut Config)) {
    let mut g = CONFIG.lock().unwrap();
    let mut c = g.clone().unwrap_or_default();
    f(&mut c); save_config(&c); *g = Some(c);
}

// ---------------------------------------------------------------- registro/autostart
fn set_autostart(on: bool) {
    unsafe {
        let mut key = HKEY::default();
        let sub = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), Some(0), KEY_WRITE, &mut key).is_ok() {
            let name = wide("SabuMic");
            if on {
                let exe = app_dir().join("SabuMic.exe");
                let val = wide(&format!("\"{}\" --tray", exe.display()));
                let bytes: Vec<u8> = val.iter().flat_map(|c| c.to_le_bytes()).collect();
                let _ = RegSetValueExW(key, PCWSTR(name.as_ptr()), Some(0), REG_SZ, Some(&bytes));
            } else {
                let _ = RegDeleteValueW(key, PCWSTR(name.as_ptr()));
            }
            let _ = RegCloseKey(key);
        }
    }
}

// ---------------------------------------------------------------- dispositivos
fn list_devices(flow: EDataFlow) -> Vec<Dev> {
    let mut out = Vec::new();
    unsafe {
        let en: IMMDeviceEnumerator = match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
            Ok(v) => v, Err(_) => return out,
        };
        if let Ok(col) = en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) {
            let n = col.GetCount().unwrap_or(0);
            for i in 0..n {
                if let Ok(d) = col.Item(i) {
                    let id = d.GetId().map(|p| from_wide(p.0)).unwrap_or_default();
                    let mut name = String::from("(sem nome)");
                    if let Ok(ps) = d.OpenPropertyStore(STGM_READ) {
                        if let Ok(mut v) = ps.GetValue(&PKEY_Device_FriendlyName) {
                            let p = v.Anonymous.Anonymous.Anonymous.pwszVal;
                            if !p.is_null() { name = from_wide(p.0); }
                            let _ = PropVariantClear(&mut v);
                        }
                    }
                    out.push(Dev { id, name });
                }
            }
        }
    }
    out
}
fn device_by_id(id: &str, flow: EDataFlow) -> Option<IMMDevice> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        if !id.is_empty() {
            let w = wide(id);
            if let Ok(d) = en.GetDevice(PCWSTR(w.as_ptr())) { return Some(d); }
        }
        en.GetDefaultAudioEndpoint(flow, eConsole).ok()
    }
}
fn is_cable(name: &str) -> bool { name.to_lowercase().contains("cable") }
fn cable_input() -> Option<Dev> {
    list_devices(eRender).into_iter().find(|d| d.name.to_lowercase().contains("cable input"))
}
fn cable_output() -> Option<Dev> {
    list_devices(eCapture).into_iter().find(|d| d.name.to_lowercase().contains("cable output"))
}
fn refresh_mics() {
    let mics: Vec<Dev> = list_devices(eCapture).into_iter().filter(|d| !is_cable(&d.name)).collect();
    *MICS.lock().unwrap() = mics;
    HAS_CABLE.store(cable_input().is_some() && cable_output().is_some(), Ordering::Relaxed);
}

// ---------------------------------------------------------------- microfone padrao (PolicyConfig)
#[repr(C)]
struct IPolicyConfigVtbl {
    QueryInterface: unsafe extern "system" fn(*mut std::ffi::c_void, *const GUID, *mut *mut std::ffi::c_void) -> HRESULT,
    AddRef: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
    Release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
    GetMixFormat: usize, GetDeviceFormat: usize, ResetDeviceFormat: usize,
    SetDeviceFormat: usize, GetProcessingPeriod: usize, SetProcessingPeriod: usize,
    GetShareMode: usize, SetShareMode: usize,
    GetPropertyValue: usize, SetPropertyValue: usize,
    SetDefaultEndpoint: unsafe extern "system" fn(*mut std::ffi::c_void, PCWSTR, ERole) -> HRESULT,
    SetEndpointVisibility: usize,
}
fn set_default_mic(device_id: &str) -> bool {
    unsafe {
        let clsid = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
        let iid = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
        let unk: IUnknown = match CoCreateInstance(&clsid, None, CLSCTX_ALL) {
            Ok(u) => u, Err(_) => { log("PolicyConfig indisponivel"); return false; }
        };
        let mut obj: *mut std::ffi::c_void = std::ptr::null_mut();
        let vt = *(unk.as_raw() as *const *const IPolicyConfigVtbl);
        let hr = ((*vt).QueryInterface)(unk.as_raw(), &iid, &mut obj);
        if hr.is_err() || obj.is_null() { log("PolicyConfig indisponivel"); return false; }
        let vtbl = *(obj as *const *const IPolicyConfigVtbl);
        let w = wide(device_id);
        let mut ok = true;
        for role in [eConsole, eMultimedia, eCommunications] {
            let r = ((*vtbl).SetDefaultEndpoint)(obj, PCWSTR(w.as_ptr()), role);
            if r.is_err() { ok = false; }
        }
        ((*vtbl).Release)(obj);
        log(if ok { "CABLE Output definido como microfone padrao" } else { "falha ao definir microfone padrao" });
        ok
    }
}

// ---------------------------------------------------------------- audio (latencia minima)
fn fmt(channels: u16) -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
        nChannels: channels,
        nSamplesPerSec: 48000,
        nAvgBytesPerSec: 48000 * channels as u32 * 4,
        nBlockAlign: channels * 4,
        wBitsPerSample: 32,
        cbSize: 0,
    }
}
struct Client {
    client: IAudioClient,
    capture: Option<IAudioCaptureClient>,
    render: Option<IAudioRenderClient>,
    event: HANDLE,
    buf_frames: u32,
    period_frames: u32,
}
impl Client {
    fn open(dev: &IMMDevice, capture: bool, channels: u16) -> Option<Client> {
        unsafe {
            let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).ok()?;
            let f = fmt(channels);
            let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            let mut period = 0u32;
            // 1) IAudioClient3: menor periodo do motor compartilhado (low-latency)
            let mut ok = false;
            if let Ok(c3) = client.cast::<IAudioClient3>() {
                let (mut def, mut fund, mut min, mut max) = (0u32, 0u32, 0u32, 0u32);
                if c3.GetSharedModeEnginePeriod(&f, &mut def, &mut fund, &mut min, &mut max).is_ok() && min > 0 {
                    // periodo minimo, alinhado ao fundamental
                    let mut p = min;
                    if fund > 0 && p % fund != 0 { p += fund - (p % fund); }
                    if c3.InitializeSharedAudioStream(flags, p, &f, None).is_ok() {
                        period = p; ok = true;
                    }
                }
            }
            // 2) classico: buffer de 10ms; 3) padrao do dispositivo
            if !ok && client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 100_000, 0, &f, None).is_ok() {
                period = 480; ok = true;
            }
            if !ok && client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, &f, None).is_ok() {
                ok = true;
            }
            if !ok { log("IAudioClient Initialize falhou"); return None; }
            let event = CreateEventW(None, false, false, None).ok()?;
            let _ = client.SetEventHandle(event);
            let buf_frames = client.GetBufferSize().unwrap_or(480);
            let (cap, ren) = if capture {
                (Some(client.GetService::<IAudioCaptureClient>().ok()?), None)
            } else {
                (None, Some(client.GetService::<IAudioRenderClient>().ok()?))
            };
            client.Start().ok()?;
            Some(Client { client, capture: cap, render: ren, event, buf_frames, period_frames: period })
        }
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        unsafe { let _ = self.client.Stop(); let _ = CloseHandle(self.event); }
    }
}

fn audio_thread() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        // MMCSS Pro Audio: prioridade de audio sem busy-wait (event-driven)
        let mut task_index = 0u32;
        let task = wide("Pro Audio");
        let _mmcss = AvSetMmThreadCharacteristicsW(PCWSTR(task.as_ptr()), &mut task_index);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
    let mut dsp = Dsp::new(LEVEL.load(Ordering::Relaxed));
    // fila circular fixa (sem alocacao no loop): 100ms max, descarta velho p/ nao acumular delay
    let mut queue = [0f32; 4800];
    let (mut q_head, mut q_tail, mut q_len) = (0usize, 0usize, 0usize);
    let mut acc = [0f32; FRAME * 4];
    let mut acc_len = 0usize;
    while !QUIT.load(Ordering::Relaxed) {
        if !RUNNING.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(80));
            continue;
        }
        refresh_mics();
        if !HAS_CABLE.load(Ordering::Relaxed) {
            set_status("Microfone virtual nao encontrado — instale o driver (botao na janela)");
            std::thread::sleep(std::time::Duration::from_millis(1500));
            continue;
        }
        let mic_id = MIC_ID.lock().unwrap().clone();
        let mic_dev = device_by_id(&mic_id, eCapture);
        let out_dev = cable_input().and_then(|d| device_by_id(&d.id, eRender));
        let (cap, ren) = match (mic_dev, out_dev) {
            (Some(m), Some(o)) => (Client::open(&m, true, 1), Client::open(&o, false, 2)),
            _ => (None, None),
        };
        let (cap, ren) = match (cap, ren) {
            (Some(c), Some(r)) => (c, r),
            _ => {
                set_status("Erro ao abrir microfone/saida. Tentando de novo...");
                std::thread::sleep(std::time::Duration::from_millis(1500));
                continue;
            }
        };
        log(&format!("audio aberto: periodo captura {} frames, saida {} frames (48kHz)",
            cap.period_frames, ren.period_frames));
        set_status("Funcionando — IA limpando o microfone");
        q_head = 0; q_tail = 0; q_len = 0; acc_len = 0;
        let mut errors = 0u32;
        while RUNNING.load(Ordering::Relaxed) && !QUIT.load(Ordering::Relaxed) {
            unsafe { WaitForSingleObject(cap.event, 200); }
            dsp.level = LEVEL.load(Ordering::Relaxed);
            // captura
            let capc = cap.capture.as_ref().unwrap();
            loop {
                let pkt = unsafe { capc.GetNextPacketSize().unwrap_or(0) };
                if pkt == 0 { break; }
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames = 0u32; let mut flags = 0u32;
                let hr = unsafe { capc.GetBuffer(&mut data, &mut frames, &mut flags, None, None) };
                if hr.is_err() { errors += 1; break; }
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                let samples = unsafe { std::slice::from_raw_parts(data as *const f32, frames as usize) };
                for &s in samples {
                    if acc_len == acc.len() { // nao acumula: descarta metade velha
                        acc.copy_within(FRAME * 2.., 0); acc_len -= FRAME * 2;
                    }
                    acc[acc_len] = if silent { 0.0 } else { s };
                    acc_len += 1;
                }
                unsafe { let _ = capc.ReleaseBuffer(frames); }
            }
            // processa frames de 10ms
            while acc_len >= FRAME {
                let mut frame = [0f32; FRAME];
                frame.copy_from_slice(&acc[..FRAME]);
                acc.copy_within(FRAME..acc_len, 0);
                acc_len -= FRAME;
                dsp.process(&mut frame);
                // tap do monitor: exatamente o que vai pro microfone virtual
                if MONITOR_ON.load(Ordering::Relaxed) { monitor_push(&frame); }
                for v in frame {
                    if q_len == queue.len() { q_head = (q_head + 1) % queue.len(); q_len -= 1; }
                    queue[q_tail] = v; q_tail = (q_tail + 1) % queue.len(); q_len += 1;
                }
            }
            IN_LVL.store(dsp.in_level.to_bits(), Ordering::Relaxed);
            OUT_LVL.store(dsp.out_level.to_bits(), Ordering::Relaxed);
            // reproduz na saida virtual (estereo = mono duplicado), so o que cabe
            let renc = ren.render.as_ref().unwrap();
            unsafe {
                let pad = ren.client.GetCurrentPadding().unwrap_or(0);
                let avail = ren.buf_frames.saturating_sub(pad);
                if avail > 0 {
                    if let Ok(data) = renc.GetBuffer(avail) {
                        let out = std::slice::from_raw_parts_mut(data as *mut f32, avail as usize * 2);
                        for i in 0..avail as usize {
                            let v = if q_len > 0 {
                                let v = queue[q_head];
                                q_head = (q_head + 1) % queue.len(); q_len -= 1; v
                            } else { 0.0 };
                            out[i * 2] = v; out[i * 2 + 1] = v;
                        }
                        let _ = renc.ReleaseBuffer(avail, 0);
                    }
                }
            }
            if errors > 50 { break; } // dispositivo caiu/trocou/sleep: reabre
        }
        drop(cap); drop(ren);
        if !RUNNING.load(Ordering::Relaxed) && !QUIT.load(Ordering::Relaxed) {
            set_status("Desligado — clique em LIGAR");
        }
    }
    unsafe { CoUninitialize(); }
}

// ---------------------------------------------------------------- monitor "ouvir saida"
fn default_device_id(flow: EDataFlow) -> String {
    unsafe {
        if let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) {
            if let Ok(d) = en.GetDefaultAudioEndpoint(flow, eConsole) {
                return d.GetId().map(|p| from_wide(p.0)).unwrap_or_default();
            }
        }
        String::new()
    }
}
/// Saida padrao p/ ouvir; nunca o CABLE Input (tocar nele realimentaria o mic virtual).
fn monitor_output() -> Option<Dev> {
    let outs = list_devices(eRender);
    let def = default_device_id(eRender);
    if let Some(d) = outs.iter().find(|d| d.id == def && !is_cable(&d.name)) { return Some(d.clone()); }
    outs.into_iter().find(|d| !is_cable(&d.name))
}
fn monitor_thread() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut task_index = 0u32;
        let task = wide("Pro Audio");
        let _mmcss = AvSetMmThreadCharacteristicsW(PCWSTR(task.as_ptr()), &mut task_index);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
    let mut scratch = [0f32; 4800];
    while !QUIT.load(Ordering::Relaxed) {
        if !MONITOR_ON.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(80));
            continue;
        }
        let dev = monitor_output();
        let ren = dev.as_ref().and_then(|d| device_by_id(&d.id, eRender))
            .and_then(|d| Client::open(&d, false, 2));
        let ren = match ren {
            Some(r) => r,
            None => {
                *MONITOR_ERR.lock().unwrap() = "Monitor: nao consegui abrir a saida de som".into();
                log("monitor: falha ao abrir saida padrao");
                std::thread::sleep(std::time::Duration::from_millis(1500));
                continue;
            }
        };
        let cur_id = dev.map(|d| d.id).unwrap_or_default();
        *MONITOR_ERR.lock().unwrap() = String::new();
        log(&format!("monitor ligado (periodo {} frames)", ren.period_frames));
        monitor_clear();
        let mut errors = 0u32;
        let mut last_check = std::time::Instant::now();
        while MONITOR_ON.load(Ordering::Relaxed) && !QUIT.load(Ordering::Relaxed) {
            unsafe { WaitForSingleObject(ren.event, 100); }
            // saida padrao trocou? reabre no dispositivo novo
            if last_check.elapsed() > std::time::Duration::from_secs(1) {
                last_check = std::time::Instant::now();
                match monitor_output() {
                    Some(d) if d.id == cur_id => {}
                    _ => { log("monitor: saida padrao mudou, reconectando"); break; }
                }
            }
            let vol = MONITOR_VOL.load(Ordering::Relaxed) as f32 / 100.0;
            let gain = vol * vol; // curva perceptiva
            let renc = ren.render.as_ref().unwrap();
            unsafe {
                let pad = ren.client.GetCurrentPadding().unwrap_or(0);
                let avail = ren.buf_frames.saturating_sub(pad);
                if avail > 0 {
                    match renc.GetBuffer(avail) {
                        Ok(data) => {
                            let n = (avail as usize).min(scratch.len());
                            let got = monitor_pop(&mut scratch[..n]);
                            let out = std::slice::from_raw_parts_mut(data as *mut f32, avail as usize * 2);
                            for i in 0..avail as usize {
                                let v = if i < got { (scratch[i] * gain).clamp(-1.0, 1.0) } else { 0.0 };
                                out[i * 2] = v; out[i * 2 + 1] = v;
                            }
                            let _ = renc.ReleaseBuffer(avail, 0);
                        }
                        Err(_) => { errors += 1; }
                    }
                }
            }
            if errors > 50 {
                *MONITOR_ERR.lock().unwrap() = "Monitor: saida caiu, reconectando...".into();
                break;
            }
        }
        drop(ren);
        monitor_clear();
    }
    unsafe { CoUninitialize(); }
}
fn toggle_monitor(hwnd: HWND) {
    let on = !MONITOR_ON.load(Ordering::Relaxed);
    MONITOR_ON.store(on, Ordering::Relaxed);
    monitor_clear();
    log(if on { "monitor LIGADO pelo usuario" } else { "monitor desligado" });
    if on {
        tray_balloon("SabuMic — monitor ligado",
            "Voce esta ouvindo a saida da IA. Use fone: em caixa de som da eco.");
    }
    refresh_ui(hwnd);
}

// ---------------------------------------------------------------- driver VB-CABLE (oficial)
fn download_file(url: &str, dest: &std::path::Path) -> bool {
    unsafe {
        let agent = wide("SabuMic/2.0");
        let session = InternetOpenW(PCWSTR(agent.as_ptr()), INTERNET_OPEN_TYPE_PRECONFIG.0, PCWSTR::null(), PCWSTR::null(), 0);
        if session.is_null() { return false; }
        let u = wide(url);
        let req = InternetOpenUrlW(session, PCWSTR(u.as_ptr()), None,
            INTERNET_FLAG_RELOAD | INTERNET_FLAG_NO_CACHE_WRITE, None);
        if req.is_null() { let _ = InternetCloseHandle(session); return false; }
        let mut file = match std::fs::File::create(dest) { Ok(f) => f, Err(_) => return false };
        use std::io::Write;
        let mut buf = [0u8; 65536];
        let mut ok = true;
        loop {
            let mut read = 0u32;
            if InternetReadFile(req, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut read).is_err() {
                ok = false; break;
            }
            if read == 0 { break; }
            if file.write_all(&buf[..read as usize]).is_err() { ok = false; break; }
        }
        let _ = InternetCloseHandle(req);
        let _ = InternetCloseHandle(session);
        ok
    }
}
fn install_driver_flow() {
    // Licenca VB-CABLE: pacote pode ser copiado/difundido como esta, mas nao
    // integrado a outro instalador sem acordo. Por isso baixamos o pacote
    // OFICIAL na hora e abrimos o setup deles p/ o usuario clicar Install.
    set_status("Baixando o driver oficial VB-CABLE...");
    let dir = app_dir().join("vbcable");
    let _ = std::fs::create_dir_all(&dir);
    let zip = dir.join("VBCABLE_Driver_Pack46.zip");
    if !download_file(CABLE_URL, &zip) {
        msgbox("Nao consegui baixar o driver oficial.\nConfira sua internet e tente de novo, ou baixe em vb-audio.com/Cable",
            "SabuMic", MB_OK | MB_ICONERROR);
        set_status("Falha ao baixar o driver");
        return;
    }
    // extrai com o tar.exe do proprio Windows
    let _ = std::process::Command::new("tar.exe")
        .args(["-xf", &zip.to_string_lossy(), "-C", &dir.to_string_lossy()])
        .status();
    let setup = dir.join("VBCABLE_Setup_x64.exe");
    if !setup.exists() {
        msgbox("Baixei o pacote, mas nao achei o setup.\nBaixe manualmente em vb-audio.com/Cable",
            "SabuMic", MB_OK | MB_ICONERROR);
        return;
    }
    msgbox("Vou abrir o instalador OFICIAL do VB-CABLE (driver do microfone virtual).\n\n1. Aceite o aviso do Windows (UAC)\n2. Clique em \"Install Driver\"\n3. Reinicie o PC quando ele pedir\n\nDepois do reinicio o SabuMic ja sobe sozinho, ligado.",
        "SabuMic — instalar driver", MB_OK | MB_ICONINFORMATION);
    unsafe {
        let verb = wide("runas");
        let file = wide(&setup.to_string_lossy());
        let dirw = wide(&dir.to_string_lossy());
        let r = ShellExecuteW(None, PCWSTR(verb.as_ptr()), PCWSTR(file.as_ptr()),
            None, PCWSTR(dirw.as_ptr()), SW_SHOWNORMAL);
        if (r.0 as isize) <= 32 {
            msgbox("Nao consegui abrir o instalador como administrador.\nAbra manualmente: %LOCALAPPDATA%\\SabuMic\\vbcable\\VBCABLE_Setup_x64.exe (botao direito -> Executar como administrador)",
                "SabuMic", MB_OK | MB_ICONERROR);
        }
    }
    set_status("Instalador do driver aberto — clique Install Driver e reinicie");
}

// ---------------------------------------------------------------- instalacao permanente
fn installed_exe() -> PathBuf { app_dir().join("SabuMic.exe") }
fn is_installed_path() -> bool {
    std::env::current_exe().map(|p| p == installed_exe()).unwrap_or(false)
}
fn self_install() -> bool {
    // copia pra %LOCALAPPDATA%\SabuMic, autostart, e relanca de la.
    // Atualizacao: se a versao anterior estiver rodando (exe travado),
    // pede pra ela sair, espera liberar e substitui — baixar o novo
    // exe e clicar atualiza sozinho, sem desinstalar nada.
    let dir = app_dir();
    if std::fs::create_dir_all(&dir).is_err() { return false; }
    let cur = match std::env::current_exe() { Ok(p) => p, Err(_) => return false };
    if std::fs::copy(&cur, installed_exe()).is_err() {
        unsafe {
            let cls = wide("SabuMicWnd");
            if let Ok(h) = FindWindowW(PCWSTR(cls.as_ptr()), None) {
                let _ = PostMessageW(Some(h), WM_DESTROY, WPARAM(0), LPARAM(0));
            }
        }
        let mut copied = false;
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(150));
            if std::fs::copy(&cur, installed_exe()).is_ok() { copied = true; break; }
        }
        if !copied { return false; }
        log("atualizado: versao anterior encerrada e exe substituido");
    }
    set_autostart(true);
    log("instalado permanente em %LOCALAPPDATA%\\SabuMic + autostart");
    std::process::Command::new(installed_exe()).arg("--first-run").spawn().is_ok()
}
fn uninstall() {
    let r = msgbox("Desinstalar o SabuMic?\n\nRemove o programa, o inicio automatico e as configuracoes.\nO driver VB-CABLE continua instalado (remova pelo setup dele se quiser).",
        "SabuMic", MB_YESNO | MB_ICONQUESTION);
    if r != IDYES { return; }
    set_autostart(false);
    QUIT.store(true, Ordering::Relaxed);
    RUNNING.store(false, Ordering::Relaxed);
    let dir = app_dir();
    // apaga a pasta apos sair (o exe em uso nao se apaga sozinho)
    let cmd = format!("ping 127.0.0.1 -n 3 >nul & rmdir /s /q \"{}\"", dir.display());
    let _ = std::process::Command::new("cmd.exe").args(["/C", &cmd])
        .creation_flags(0x08000000).spawn(); // CREATE_NO_WINDOW
    msgbox("SabuMic desinstalado. O driver VB-CABLE ficou no PC.", "SabuMic", MB_OK);
    std::process::exit(0);
}
use std::os::windows::process::CommandExt;

// ---------------------------------------------------------------- janela + bandeja
/// Icone embutido no exe (recurso 1, logo Cait Sith com microfone).
fn app_icon() -> HICON {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        LoadIconW(Some(hinst.into()), PCWSTR(1usize as *const u16))
            .unwrap_or_else(|_| LoadIconW(None, IDI_APPLICATION).unwrap_or_default())
    }
}
static mut TRAY_ADDED: bool = false;
fn tray_icon(hwnd: HWND, add: bool) {
    unsafe {
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = app_icon();
        let tip = wide("SabuMic — microfone limpo com IA");
        nid.szTip[..tip.len().min(127)].copy_from_slice(&tip[..tip.len().min(127)]);
        if add { let _ = Shell_NotifyIconW(NIM_ADD, &nid); TRAY_ADDED = true; }
        else { let _ = Shell_NotifyIconW(NIM_DELETE, &nid); TRAY_ADDED = false; }
    }
}
fn tray_balloon(title: &str, text: &str) {
    let h = *MAIN_HWND.lock().unwrap();
    if h == 0 { return; }
    unsafe {
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = HWND(h as *mut _);
        nid.uID = 1;
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = NIIF_INFO;
        let t = wide(text);
        nid.szInfo[..t.len().min(255)].copy_from_slice(&t[..t.len().min(255)]);
        let ti = wide(title);
        nid.szInfoTitle[..ti.len().min(63)].copy_from_slice(&ti[..ti.len().min(63)]);
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}
/// Mostra a janela na frente (clique manual / 2o clique / pos-instalacao).
fn show_main_window(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(Some(hwnd), None, false);
        let _ = UpdateWindow(hwnd);
    }
    refresh_ui(hwnd);
}
fn child(hwnd: HWND, class: &str, text: &str, style: WINDOW_STYLE, x: i32, y: i32, w: i32, h: i32, id: usize) -> HWND {
    let c = wide(class); let t = wide(text);
    unsafe {
        CreateWindowExW(WINDOW_EX_STYLE(0), PCWSTR(c.as_ptr()), PCWSTR(t.as_ptr()),
            WS_CHILD | WS_VISIBLE | style, x, y, w, h, Some(hwnd), Some(HMENU(id as *mut _)),
            Some(GetModuleHandleW(None).unwrap().into()), None).unwrap_or_default()
    }
}
fn combo_add(combo: HWND, text: &str) {
    let t = wide(text);
    unsafe { SendMessageW(combo, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(t.as_ptr() as isize))); }
}
fn combo_sel(combo: HWND, idx: usize) {
    unsafe { SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(idx)), Some(LPARAM(0))); }
}
fn combo_get(combo: HWND) -> isize {
    unsafe { SendMessageW(combo, CB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))).0 }
}
fn get_child(hwnd: HWND, id: usize) -> HWND {
    unsafe { GetDlgItem(Some(hwnd), id as i32).unwrap_or_default() }
}
fn refresh_ui(hwnd: HWND) {
    refresh_mics();
    let mic_combo = get_child(hwnd, ID_MIC);
    unsafe { SendMessageW(mic_combo, CB_RESETCONTENT, Some(WPARAM(0)), Some(LPARAM(0))); }
    let mics = MICS.lock().unwrap().clone();
    let cur = MIC_ID.lock().unwrap().clone();
    let mut sel = 0usize;
    for (i, m) in mics.iter().enumerate() {
        combo_add(mic_combo, &m.name);
        if m.id == cur { sel = i; }
    }
    if mics.is_empty() { combo_add(mic_combo, "(nenhum microfone)"); }
    combo_sel(mic_combo, sel);
    let lvl = get_child(hwnd, ID_LEVEL);
    unsafe { SendMessageW(lvl, CB_RESETCONTENT, Some(WPARAM(0)), Some(LPARAM(0))); }
    for t in ["Desligada (bypass)", "Normal", "Forte", "Maxima"] { combo_add(lvl, t); }
    combo_sel(lvl, LEVEL.load(Ordering::Relaxed) as usize);
    let c = cfg();
    unsafe {
        let _ = CheckDlgButton(hwnd, ID_AUTOSTART as i32, if c.autostart { BST_CHECKED } else { BST_UNCHECKED });
        let _ = CheckDlgButton(hwnd, ID_DEFAULTMIC as i32, if c.default_mic { BST_CHECKED } else { BST_UNCHECKED });
        let btn = get_child(hwnd, ID_TOGGLE);
        let t = wide(if RUNNING.load(Ordering::Relaxed) { "DESLIGAR" } else { "LIGAR" });
        let _ = SetWindowTextW(btn, PCWSTR(t.as_ptr()));
        let mon = get_child(hwnd, ID_MONITOR);
        let mt = wide(if MONITOR_ON.load(Ordering::Relaxed) {
            "Ouvir saida: LIGADO"
        } else { "Ouvir saida: DESLIGADO" });
        let _ = SetWindowTextW(mon, PCWSTR(mt.as_ptr()));
        let warn = get_child(hwnd, ID_MONITOR_WARN);
        let err = MONITOR_ERR.lock().unwrap().clone();
        let wt = wide(if !err.is_empty() { &err } else if MONITOR_ON.load(Ordering::Relaxed) {
            "Use fone! Em caixa de som o mic capta de volta e da eco."
        } else {
            "Escute exatamente o que o Discord recebe. Volume ao lado."
        });
        let _ = SetWindowTextW(warn, PCWSTR(wt.as_ptr()));
        let drv = get_child(hwnd, ID_DRIVER);
        let _ = ShowWindow(drv, if HAS_CABLE.load(Ordering::Relaxed) { SW_HIDE } else { SW_SHOW });
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}
fn apply_default_mic_if_needed() {
    if cfg().default_mic {
        if let Some(out) = cable_output() { set_default_mic(&out.id); }
    }
}
fn toggle_running(hwnd: HWND) {
    let on = !RUNNING.load(Ordering::Relaxed);
    if on {
        refresh_mics();
        if !HAS_CABLE.load(Ordering::Relaxed) {
            let r = msgbox("O microfone virtual (VB-CABLE) ainda nao esta instalado.\n\nQuer baixar o driver OFICIAL agora e instalar?\n(Ele pede administrador e um reinicio, uma vez so.)",
                "SabuMic", MB_YESNO | MB_ICONQUESTION);
            if r == IDYES { std::thread::spawn(install_driver_flow); }
            return;
        }
        apply_default_mic_if_needed();
    }
    RUNNING.store(on, Ordering::Relaxed);
    cfg_update(|c| c.enabled = on);
    if !on { set_status("Desligado — clique em LIGAR"); }
    refresh_ui(hwnd);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            let label = |t: &str, x, y, w, h| child(hwnd, "STATIC", t, WINDOW_STYLE(0), x, y, w, h, 0);
            label("SabuMic 2.0.2 — microfone limpo com IA", 20, 14, 310, 24);
            label("Microfone real:", 20, 52, 380, 20);
            child(hwnd, "COMBOBOX", "", WINDOW_STYLE(CBS_DROPDOWNLIST as u32 | WS_VSCROLL.0), 20, 74, 380, 200, ID_MIC);
            label("Intensidade da supressao:", 20, 112, 380, 20);
            child(hwnd, "COMBOBOX", "", WINDOW_STYLE(CBS_DROPDOWNLIST as u32), 20, 134, 380, 160, ID_LEVEL);
            child(hwnd, "BUTTON", "LIGAR", WINDOW_STYLE(BS_PUSHBUTTON as u32), 20, 176, 380, 44, ID_TOGGLE);
            child(hwnd, "BUTTON", "Instalar driver do microfone virtual (VB-CABLE oficial)",
                WINDOW_STYLE(BS_PUSHBUTTON as u32), 20, 228, 380, 36, ID_DRIVER);
            child(hwnd, "BUTTON", "Iniciar com o Windows (permanente, na bandeja)",
                WINDOW_STYLE(BS_AUTOCHECKBOX as u32), 20, 276, 380, 24, ID_AUTOSTART);
            child(hwnd, "BUTTON", "Microfone virtual como padrao do Windows",
                WINDOW_STYLE(BS_AUTOCHECKBOX as u32), 20, 304, 380, 24, ID_DEFAULTMIC);
            child(hwnd, "BUTTON", "Ouvir saida: DESLIGADO",
                WINDOW_STYLE(BS_PUSHBUTTON as u32), 20, 336, 240, 42, ID_MONITOR);
            label("Volume", 272, 336, 128, 18);
            let vol = child(hwnd, "msctls_trackbar32", "",
                WINDOW_STYLE(TBS_HORZ | TBS_NOTICKS), 268, 352, 132, 26, ID_MONITOR_VOL);
            SendMessageW(vol, TBM_SETRANGE, Some(WPARAM(1)), Some(LPARAM((100 << 16) as isize)));
            SendMessageW(vol, TBM_SETPOS, Some(WPARAM(1)),
                Some(LPARAM(MONITOR_VOL.load(Ordering::Relaxed) as isize)));
            child(hwnd, "STATIC", "Escute exatamente o que o Discord recebe. Volume ao lado.",
                WINDOW_STYLE(0), 20, 386, 380, 20, ID_MONITOR_WARN);
            label("No Discord/jogo/OBS: microfone = CABLE Output.\nDesligue o Krisp do Discord pra nao processar 2x.",
                20, 414, 380, 40);
            tray_icon(hwnd, true);
            SetTimer(Some(hwnd), 1, 120, None);
            refresh_ui(hwnd);
            LRESULT(0)
        }
        WM_TIMER => { if !TRAY_ADDED { tray_icon(hwnd, true); } let _ = InvalidateRect(Some(hwnd), None, false); LRESULT(0) }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let black = CreateSolidBrush(COLORREF(0x000000));
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            FillRect(hdc, &rc, black);
            let _ = DeleteObject(black.into());
            // logo no canto superior direito
            let _ = DrawIconEx(hdc, 344, 6, app_icon(), 56, 56, 0, None, DI_NORMAL);
            // status + medidores (entrada branca, saida vermelha)
            SetBkMode(hdc, TRANSPARENT);
            let status = STATUS.lock().unwrap().clone();
            // bolinha: verde funcionando, vermelha falta driver/erro, cinza desligado
            let dot_color = if RUNNING.load(Ordering::Relaxed) && HAS_CABLE.load(Ordering::Relaxed) {
                0x2ECC71u32
            } else if !HAS_CABLE.load(Ordering::Relaxed) { 0x2E2EEFu32 } else { 0x888888u32 };
            let dot = CreateSolidBrush(COLORREF(dot_color));
            let old = SelectObject(hdc, dot.into());
            let _ = Ellipse(hdc, 20, 470, 34, 484);
            SelectObject(hdc, old);
            let _ = DeleteObject(dot.into());
            SetTextColor(hdc, COLORREF(0xFFFFFF));
            let mut s = wide(&status);
            let mut r = RECT { left: 42, top: 466, right: 400, bottom: 490 };
            DrawTextW(hdc, &mut s, &mut r, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
            let meter = |y: i32, lvl: f32, color: u32, label: &str| {
                SetTextColor(hdc, COLORREF(0xAAAAAA));
                let mut t = wide(label);
                let mut lr = RECT { left: 20, top: y, right: 90, bottom: y + 18 };
                DrawTextW(hdc, &mut t, &mut lr, DT_LEFT | DT_SINGLELINE);
                let bg = CreateSolidBrush(COLORREF(0x222222));
                let bar = RECT { left: 92, top: y + 2, right: 400, bottom: y + 16 };
                FillRect(hdc, &bar, bg); let _ = DeleteObject(bg.into());
                let w = ((lvl.clamp(0.0, 1.0)) * 308.0) as i32;
                if w > 0 {
                    let fg = CreateSolidBrush(COLORREF(color));
                    let fill = RECT { left: 92, top: y + 2, right: 92 + w, bottom: y + 16 };
                    FillRect(hdc, &fill, fg); let _ = DeleteObject(fg.into());
                }
            };
            meter(498, f32::from_bits(IN_LVL.load(Ordering::Relaxed)), 0xFFFFFF, "Entrada");
            meter(522, f32::from_bits(OUT_LVL.load(Ordering::Relaxed)), 0x2E2EEF, "Saida IA");
            // linha do monitor
            let merr = MONITOR_ERR.lock().unwrap().clone();
            if MONITOR_ON.load(Ordering::Relaxed) || !merr.is_empty() {
                SetTextColor(hdc, COLORREF(if merr.is_empty() { 0x2ECC71 } else { 0x2E2EEF }));
                let mut t = wide(if merr.is_empty() {
                    "Monitor ligado — ouvindo a saida da IA no fone"
                } else { &merr });
                let mut mr = RECT { left: 20, top: 550, right: 400, bottom: 570 };
                DrawTextW(hdc, &mut t, &mut mr, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let hdc = HDC(wparam.0 as *mut _);
            SetTextColor(hdc, COLORREF(0xFFFFFF));
            SetBkColor(hdc, COLORREF(0x000000));
            LRESULT(GetStockObject(BLACK_BRUSH).0 as isize)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as usize;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            match id {
                ID_TOGGLE => toggle_running(hwnd),
                ID_DRIVER => { std::thread::spawn(install_driver_flow); }
                ID_MONITOR => toggle_monitor(hwnd),
                ID_MIC if code == CBN_SELCHANGE => {
                    let sel = combo_get(get_child(hwnd, ID_MIC));
                    let mics = MICS.lock().unwrap().clone();
                    if sel >= 0 && (sel as usize) < mics.len() {
                        let id = mics[sel as usize].id.clone();
                        *MIC_ID.lock().unwrap() = id.clone();
                        cfg_update(|c| c.mic_id = id);
                        // reconecta: desliga/liga rapido se estava ligado
                        if RUNNING.load(Ordering::Relaxed) {
                            RUNNING.store(false, Ordering::Relaxed);
                            std::thread::sleep(std::time::Duration::from_millis(250));
                            RUNNING.store(true, Ordering::Relaxed);
                        }
                    }
                }
                ID_LEVEL if code == CBN_SELCHANGE => {
                    let sel = combo_get(get_child(hwnd, ID_LEVEL));
                    if sel >= 0 {
                        LEVEL.store(sel as u8, Ordering::Relaxed);
                        cfg_update(|c| c.level = sel as u8);
                    }
                }
                ID_AUTOSTART => {
                    let on = IsDlgButtonChecked(hwnd, ID_AUTOSTART as i32) == BST_CHECKED.0;
                    set_autostart(on);
                    cfg_update(|c| c.autostart = on);
                }
                ID_DEFAULTMIC => {
                    let on = IsDlgButtonChecked(hwnd, ID_DEFAULTMIC as i32) == BST_CHECKED.0;
                    cfg_update(|c| c.default_mic = on);
                    if on { apply_default_mic_if_needed(); }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_HSCROLL => {
            if lparam.0 as isize == get_child(hwnd, ID_MONITOR_VOL).0 as isize {
                let pos = SendMessageW(get_child(hwnd, ID_MONITOR_VOL), WM_USER, // TBM_GETPOS
                    Some(WPARAM(0)), Some(LPARAM(0))).0.clamp(0, 100) as u8;
                MONITOR_VOL.store(pos, Ordering::Relaxed);
                cfg_update(|c| c.monitor_volume = pos);
            }
            LRESULT(0)
        }
        WM_TRAY => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONDBLCLK || ev == WM_LBUTTONUP {
                show_main_window(hwnd);
            } else if ev == WM_RBUTTONUP {
                let menu = CreatePopupMenu().unwrap_or_default();
                let add = |id: usize, t: &str| {
                    let w = wide(t);
                    let _ = AppendMenuW(menu, MF_STRING, id, PCWSTR(w.as_ptr()));
                };
                add(201, "Abrir SabuMic");
                add(202, if RUNNING.load(Ordering::Relaxed) { "Desligar" } else { "Ligar" });
                {
                    let w = wide("Ouvir saida (monitor)");
                    let flags = if MONITOR_ON.load(Ordering::Relaxed) {
                        MF_STRING | MF_CHECKED
                    } else { MF_STRING };
                    let _ = AppendMenuW(menu, flags, 205, PCWSTR(w.as_ptr()));
                }
                add(203, "Desinstalar");
                add(204, "Sair");
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = SetForegroundWindow(hwnd);
                let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, Some(0), hwnd, None);
                let _ = DestroyMenu(menu);
                match cmd.0 {
                    201 => show_main_window(hwnd),
                    202 => toggle_running(hwnd),
                    205 => toggle_monitor(hwnd),
                    203 => uninstall(),
                    204 => {
                        QUIT.store(true, Ordering::Relaxed);
                        RUNNING.store(false, Ordering::Relaxed);
                        tray_icon(hwnd, false);
                        PostQuitMessage(0);
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_SHOW_MAIN => { show_main_window(hwnd); LRESULT(0) }
        WM_CLOSE => { let _ = ShowWindow(hwnd, SW_HIDE); LRESULT(0) } // fecha = bandeja
        WM_DESTROY => { tray_icon(hwnd, false); PostQuitMessage(0); LRESULT(0) }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn main() {
    std::panic::set_hook(Box::new(|info| {
        let msg = format!("Erro inesperado do SabuMic: {}\n\nDetalhes salvos em %LOCALAPPDATA%\\SabuMic\\sabumic.log", info);
        log(&msg);
        msgbox(&msg, "SabuMic — erro", MB_OK | MB_ICONERROR);
    }));
    let args: Vec<String> = std::env::args().collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    if has("--selftest") {
        let (forte, maxima, voz) = crate::dsp::selftest();
        let txt = format!("SabuMic {} selftest\nRuido nas pausas: Forte -{:.1} dB | Maxima -{:.1} dB\nVoz preservada (Maxima): {:+.1} dB",
            VERSION, forte, maxima, voz);
        log(&txt);
        msgbox(&txt, "SabuMic — selftest", MB_OK | MB_ICONINFORMATION);
        return;
    }
    if has("--uninstall") { uninstall(); return; }
    // exe unico que faz tudo: 1a execucao instala permanente e relanca de la
    if !is_installed_path() && !has("--portable") && !has("--no-install") {
        if self_install() { return; }
        log("auto-instalacao falhou; rodando portatil");
        msgbox("Nao consegui me instalar em %LOCALAPPDATA%\\SabuMic.\nVou abrir mesmo assim (modo portatil) — a janela abre em seguida.",
            "SabuMic", MB_OK | MB_ICONWARNING);
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // instancia unica
        let mname = wide("SabuMic2SingleInstance");
        let _mutex = CreateMutexW(None, true, PCWSTR(mname.as_ptr()));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Ja esta rodando (bandeja): o clique manual SEMPRE traz a janela.
            let cls = wide("SabuMicWnd");
            for _ in 0..30 {
                if let Ok(h) = FindWindowW(PCWSTR(cls.as_ptr()), None) {
                    if !h.is_invalid() {
                        let _ = PostMessageW(Some(h), WM_SHOW_MAIN, WPARAM(0), LPARAM(0));
                        let _ = ShowWindow(h, SW_RESTORE);
                        let _ = SetForegroundWindow(h);
                        return;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            msgbox("O SabuMic ja esta rodando (icone na bandeja, perto do relogio).\nClique no icone dele pra abrir a janela.",
                "SabuMic", MB_OK | MB_ICONINFORMATION);
            return;
        }
    }
    let config = load_config();
    *CONFIG.lock().unwrap() = Some(config.clone());
    LEVEL.store(config.level.min(3), Ordering::Relaxed);
    MONITOR_VOL.store(config.monitor_volume.min(100), Ordering::Relaxed);
    MONITOR_ON.store(false, Ordering::Relaxed); // monitor nunca liga sozinho
    *MIC_ID.lock().unwrap() = config.mic_id.clone();
    if config.autostart { set_autostart(true); }
    refresh_mics();
    // mic padrao real se nenhum salvo/existente
    {
        let mics = MICS.lock().unwrap().clone();
        let cur = MIC_ID.lock().unwrap().clone();
        if !mics.iter().any(|m| m.id == cur) {
            if let Some(first) = mics.first() {
                *MIC_ID.lock().unwrap() = first.id.clone();
                cfg_update(|c| c.mic_id = first.id.clone());
            }
        }
    }
    std::thread::spawn(audio_thread);
    std::thread::spawn(monitor_thread);
    let start_tray = has("--tray");
    let first_run = has("--first-run");
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_BAR_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);
        let hinst = GetModuleHandleW(None).unwrap();
        let cls = wide("SabuMicWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: app_icon(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            let e = GetLastError();
            log(&format!("RegisterClassW falhou: {:?}", e));
            msgbox("Nao consegui abrir a janela do SabuMic (erro ao registrar a janela).\nDetalhes em %LOCALAPPDATA%\\SabuMic\\sabumic.log",
                "SabuMic — erro", MB_OK | MB_ICONERROR);
            return;
        }
        let title = wide("SabuMic — microfone limpo com IA");
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), PCWSTR(cls.as_ptr()), PCWSTR(title.as_ptr()),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            CW_USEDEFAULT, CW_USEDEFAULT, 440, 620, None, None, Some(hinst.into()), None)
            .unwrap_or_default();
        if hwnd.is_invalid() {
            let e = GetLastError();
            log(&format!("CreateWindowExW falhou: {:?}", e));
            msgbox("Nao consegui abrir a janela do SabuMic.\nDetalhes em %LOCALAPPDATA%\\SabuMic\\sabumic.log",
                "SabuMic — erro", MB_OK | MB_ICONERROR);
            return;
        }
        *MAIN_HWND.lock().unwrap() = hwnd.0 as isize;
        let _ = SendMessageW(hwnd, WM_SETICON, Some(WPARAM(1)), Some(LPARAM(app_icon().0 as isize))); // ICON_BIG
        let _ = SendMessageW(hwnd, WM_SETICON, Some(WPARAM(0)), Some(LPARAM(app_icon().0 as isize))); // ICON_SMALL
        // status inicial SEMPRE preenchido (janela nunca abre "muda")
        if config.enabled && HAS_CABLE.load(Ordering::Relaxed) {
            apply_default_mic_if_needed();
            RUNNING.store(true, Ordering::Relaxed);
            set_status("Funcionando — IA limpando o microfone");
        } else if !HAS_CABLE.load(Ordering::Relaxed) {
            set_status("Falta o driver do microfone virtual — clique no botao acima");
        } else {
            set_status("Desligado — clique em LIGAR");
        }
        refresh_ui(hwnd);
        // execucao MANUAL (duplo clique) e pos-instalacao: janela na frente, sempre.
        // So o autostart do boot (--tray) sobe escondido.
        if !start_tray {
            show_main_window(hwnd);
            tray_balloon("SabuMic", if RUNNING.load(Ordering::Relaxed) {
                "Funcionando — microfone limpo com IA"
            } else if !HAS_CABLE.load(Ordering::Relaxed) {
                "Falta instalar o driver do microfone virtual"
            } else { "Aberto — clique em LIGAR" });
        } else {
            log("autostart: escondido na bandeja");
        }
        if first_run && !HAS_CABLE.load(Ordering::Relaxed) {
            let r = msgbox("SabuMic instalado e permanente (inicia com o Windows, na bandeja).\n\nFalta so o driver do microfone virtual (VB-CABLE oficial, gratis).\nQuer baixar e instalar agora? (pede administrador + reinicio, uma vez so)",
                "SabuMic", MB_YESNO | MB_ICONQUESTION);
            if r == IDYES { std::thread::spawn(install_driver_flow); }
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
