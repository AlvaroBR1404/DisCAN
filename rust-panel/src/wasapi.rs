//! Pure Rust Native Windows 10/11 WASAPI Process Loopback Audio Engine
//! Captures 48 kHz Stereo Float32 -> 16-bit PCM excluding Discord.exe (or isolating a single game/window)
//! with zero GC pauses and near-zero CPU/RAM usage.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum LoopbackMode {
    IncludeProcessTree = 0,
    ExcludeProcessTree = 1,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct GUID {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const IID_IUNKNOWN: GUID = GUID {
    data1: 0x00000000,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

const IID_IAGILE_OBJECT: GUID = GUID {
    data1: 0x94EA2B94,
    data2: 0xE9CC,
    data3: 0x49E0,
    data4: [0xC0, 0xFF, 0xEE, 0x64, 0xCA, 0x8F, 0x5B, 0x90],
};

const IID_IACTIVATE_COMPLETION_HANDLER: GUID = GUID {
    data1: 0x41D949AB,
    data2: 0x9862,
    data3: 0x444A,
    data4: [0x80, 0xF6, 0xC2, 0x61, 0x33, 0x4D, 0xA5, 0xEB],
};

const IID_IAUDIO_CLIENT: GUID = GUID {
    data1: 0x1CB9AD4C,
    data2: 0xDBFA,
    data3: 0x4C32,
    data4: [0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2],
};

const IID_IAUDIO_CAPTURE_CLIENT: GUID = GUID {
    data1: 0xC8ADBD64,
    data2: 0xE71E,
    data3: 0x48A0,
    data4: [0xA4, 0xDE, 0x18, 0x5C, 0x39, 0x5C, 0xD3, 0x17],
};

const VT_BLOB: u16 = 65;
const E_NOINTERFACE: i32 = -2147467262i32; // 0x80004002

const AUDCLNT_SHAREMODE_SHARED: u32 = 0;
const AUDCLNT_STREAMFLAGS_LOOPBACK: u32 = 0x00020000;
const AUDCLNT_STREAMFLAGS_EVENTCALLBACK: u32 = 0x00040000;
const AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM: u32 = 0x80000000;
const AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY: u32 = 0x08000000;
const AUDCLNT_BUFFERFLAGS_SILENT: u32 = 0x00000002;

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const SAMPLE_RATE: u32 = 48000;
const CHANNELS: u16 = 2;
const OUT_BYTES_PER_FRAME: usize = (CHANNELS as usize) * 2; // 4 bytes (stereo Int16)

#[repr(C)]
struct AUDIOCLIENT_ACTIVATION_PARAMS {
    activation_type: u32,
    target_process_id: u32,
    process_loopback_mode: u32,
}

#[repr(C)]
struct BLOB {
    cb_size: u32,
    p_blob_data: *const u8,
}

#[repr(C)]
struct PROPVARIANT_BLOB {
    vt: u16,
    w_reserved1: u16,
    w_reserved2: u16,
    w_reserved3: u16,
    blob: BLOB,
}

#[repr(C, packed(1))]
struct WAVEFORMATEX {
    w_format_tag: u16,
    n_channels: u16,
    n_samples_per_sec: u32,
    n_avg_bytes_per_sec: u32,
    n_block_align: u16,
    w_bits_per_sample: u16,
    cb_size: u16,
}

// Raw COM vtables
#[repr(C)]
struct AsyncOperationVtbl {
    query_interface: extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: extern "system" fn(*mut c_void) -> u32,
    release: extern "system" fn(*mut c_void) -> u32,
    get_activate_result: extern "system" fn(*mut c_void, *mut i32, *mut *mut c_void) -> i32,
}

#[repr(C)]
struct AsyncOperationCom {
    vtbl: *const AsyncOperationVtbl,
}

#[repr(C)]
struct AudioClientVtbl {
    query_interface: extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: extern "system" fn(*mut c_void) -> u32,
    release: extern "system" fn(*mut c_void) -> u32,
    initialize: extern "system" fn(*mut c_void, u32, u32, i64, i64, *const WAVEFORMATEX, *const GUID) -> i32,
    get_buffer_size: extern "system" fn(*mut c_void, *mut u32) -> i32,
    get_stream_latency: extern "system" fn(*mut c_void, *mut i64) -> i32,
    get_current_padding: extern "system" fn(*mut c_void, *mut u32) -> i32,
    is_format_supported: extern "system" fn(*mut c_void, u32, *const WAVEFORMATEX, *mut *mut WAVEFORMATEX) -> i32,
    get_mix_format: extern "system" fn(*mut c_void, *mut *mut WAVEFORMATEX) -> i32,
    get_device_period: extern "system" fn(*mut c_void, *mut i64, *mut i64) -> i32,
    start: extern "system" fn(*mut c_void) -> i32,
    stop: extern "system" fn(*mut c_void) -> i32,
    reset: extern "system" fn(*mut c_void) -> i32,
    set_event_handle: extern "system" fn(*mut c_void, isize) -> i32,
    get_service: extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
}

#[repr(C)]
struct AudioClientCom {
    vtbl: *const AudioClientVtbl,
}

#[repr(C)]
struct AudioCaptureClientVtbl {
    query_interface: extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: extern "system" fn(*mut c_void) -> u32,
    release: extern "system" fn(*mut c_void) -> u32,
    get_buffer: extern "system" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32, *mut u64, *mut u64) -> i32,
    release_buffer: extern "system" fn(*mut c_void, u32) -> i32,
    get_next_packet_size: extern "system" fn(*mut c_void, *mut u32) -> i32,
}

#[repr(C)]
struct AudioCaptureClientCom {
    vtbl: *const AudioCaptureClientVtbl,
}

// Custom agile COM completion handler in pure Rust
#[repr(C)]
struct CompletionHandlerVtbl {
    query_interface: extern "system" fn(*mut CompletionHandlerCom, *const GUID, *mut *mut c_void) -> i32,
    add_ref: extern "system" fn(*mut CompletionHandlerCom) -> u32,
    release: extern "system" fn(*mut CompletionHandlerCom) -> u32,
    activate_completed: extern "system" fn(*mut CompletionHandlerCom, *mut AsyncOperationCom) -> i32,
}

struct CompletionState {
    done: bool,
    hr: i32,
    audio_client: usize,
}

#[repr(C)]
struct CompletionHandlerCom {
    vtbl: *const CompletionHandlerVtbl,
    ref_count: AtomicU32,
    sync: Arc<(Mutex<CompletionState>, Condvar)>,
}

static COMPLETION_VTBL: CompletionHandlerVtbl = CompletionHandlerVtbl {
    query_interface: ch_query_interface,
    add_ref: ch_add_ref,
    release: ch_release,
    activate_completed: ch_activate_completed,
};

extern "system" fn ch_query_interface(
    this: *mut CompletionHandlerCom,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> i32 {
    unsafe {
        if ppv.is_null() || riid.is_null() {
            return -2147467261i32; // E_POINTER
        }
        let id = *riid;
        if id == IID_IUNKNOWN || id == IID_IACTIVATE_COMPLETION_HANDLER || id == IID_IAGILE_OBJECT {
            *ppv = this as *mut c_void;
            ch_add_ref(this);
            0
        } else {
            *ppv = null_mut();
            E_NOINTERFACE
        }
    }
}

extern "system" fn ch_add_ref(this: *mut CompletionHandlerCom) -> u32 {
    unsafe { (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1 }
}

extern "system" fn ch_release(this: *mut CompletionHandlerCom) -> u32 {
    unsafe {
        let prev = (*this).ref_count.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
}

extern "system" fn ch_activate_completed(
    this: *mut CompletionHandlerCom,
    operation: *mut AsyncOperationCom,
) -> i32 {
    unsafe {
        let mut activate_hr: i32 = -1;
        let mut activated_iface: *mut c_void = null_mut();
        if !operation.is_null() {
            let outer_hr = ((*(*operation).vtbl).get_activate_result)(
                operation as *mut c_void,
                &mut activate_hr,
                &mut activated_iface,
            );
            if outer_hr < 0 {
                activate_hr = outer_hr;
            }
        }
        let (lock, cvar) = &*(*this).sync;
        if let Ok(mut st) = lock.lock() {
            st.hr = activate_hr;
            st.audio_client = activated_iface as usize;
            st.done = true;
            cvar.notify_all();
        }
    }
    0
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(pv_reserved: *const c_void, dw_co_init: u32) -> i32;
}

#[link(name = "mmdevapi")]
extern "system" {
    fn ActivateAudioInterfaceAsync(
        device_interface_path: *const u16,
        riid: *const GUID,
        activation_params: *const PROPVARIANT_BLOB,
        completion_handler: *mut c_void,
        activation_operation: *mut *mut AsyncOperationCom,
    ) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateEventW(
        lp_event_attributes: *const c_void,
        b_manual_reset: i32,
        b_initial_state: i32,
        lp_name: *const u16,
    ) -> isize;
    fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
    fn CloseHandle(h_object: isize) -> i32;
}

pub struct WasapiCapture {
    stop_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    pub is_running: Arc<AtomicBool>,
}

impl WasapiCapture {
    pub fn new() -> Self {
        Self {
            stop_flag: Arc::new(AtomicBool::new(false)),
            worker: None,
            is_running: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn start<F>(&mut self, target_pid: u32, mode: LoopbackMode, on_pcm: F) -> Result<(), String>
    where
        F: Fn(&[u8]) + Send + 'static,
    {
        self.stop();

        let stop_flag = Arc::new(AtomicBool::new(false));
        self.stop_flag = stop_flag.clone();
        let running_flag = self.is_running.clone();

        let startup_sync = Arc::new((Mutex::new(None::<Result<(), String>>), Condvar::new()));
        let startup_clone = startup_sync.clone();

        let handle = thread::Builder::new()
            .name("discam-wasapi".into())
            .spawn(move || {
                run_wasapi_thread(target_pid, mode, on_pcm, stop_flag, running_flag, startup_clone);
            })
            .map_err(|e| format!("Falha ao criar thread WASAPI: {}", e))?;

        self.worker = Some(handle);

        let (lock, cvar) = &*startup_sync;
        let guard = lock.lock().unwrap();
        let (guard, _) = cvar
            .wait_timeout_while(guard, Duration::from_secs(5), |res| res.is_none())
            .unwrap();

        match &*guard {
            Some(Ok(())) => Ok(()),
            Some(Err(e)) => Err(e.clone()),
            None => Err("Tempo esgotado iniciando WASAPI Process Loopback.".into()),
        }
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        self.is_running.store(false, Ordering::SeqCst);
    }
}

impl Drop for WasapiCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn notify_startup(sync: &Arc<(Mutex<Option<Result<(), String>>>, Condvar)>, res: Result<(), String>) {
    let (lock, cvar) = &**sync;
    if let Ok(mut g) = lock.lock() {
        *g = Some(res);
        cvar.notify_all();
    }
}

fn run_wasapi_thread<F>(
    target_pid: u32,
    mode: LoopbackMode,
    on_pcm: F,
    stop_flag: Arc<AtomicBool>,
    running_flag: Arc<AtomicBool>,
    startup_sync: Arc<(Mutex<Option<Result<(), String>>>, Condvar)>,
) where
    F: Fn(&[u8]) + Send + 'static,
{
    unsafe {
        // COINIT_MULTITHREADED = 0
        let _ = CoInitializeEx(null(), 0);

        let params = AUDIOCLIENT_ACTIVATION_PARAMS {
            activation_type: 1, // AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK
            target_process_id: target_pid,
            process_loopback_mode: mode as u32,
        };

        let prop = PROPVARIANT_BLOB {
            vt: VT_BLOB,
            w_reserved1: 0,
            w_reserved2: 0,
            w_reserved3: 0,
            blob: BLOB {
                cb_size: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                p_blob_data: &params as *const _ as *const u8,
            },
        };

        let sync = Arc::new((
            Mutex::new(CompletionState {
                done: false,
                hr: -1,
                audio_client: 0,
            }),
            Condvar::new(),
        ));

        let handler = Box::into_raw(Box::new(CompletionHandlerCom {
            vtbl: &COMPLETION_VTBL,
            ref_count: AtomicU32::new(1),
            sync: sync.clone(),
        }));

        // "VAD\\Process_Loopback\0" in UTF-16
        let dev_path: Vec<u16> = "VAD\\Process_Loopback\0".encode_utf16().collect();
        let mut op_ptr: *mut AsyncOperationCom = null_mut();

        let hr = ActivateAudioInterfaceAsync(
            dev_path.as_ptr(),
            &IID_IAUDIO_CLIENT,
            &prop,
            handler as *mut c_void,
            &mut op_ptr,
        );

        if !op_ptr.is_null() {
            ((*(*op_ptr).vtbl).release)(op_ptr as *mut c_void);
        }
        ch_release(handler);

        if hr < 0 {
            notify_startup(
                &startup_sync,
                Err(format!("ActivateAudioInterfaceAsync falhou (0x{:08X})", hr as u32)),
            );
            return;
        }

        let (lock, cvar) = &*sync;
        let st_guard = lock.lock().unwrap();
        let (st_guard, _) = cvar
            .wait_timeout_while(st_guard, Duration::from_secs(5), |s| !s.done)
            .unwrap();

        if !st_guard.done || st_guard.hr < 0 || st_guard.audio_client == 0 {
            notify_startup(
                &startup_sync,
                Err(format!("Ativação WASAPI falhou (0x{:08X})", st_guard.hr as u32)),
            );
            return;
        }

        let audio_client = st_guard.audio_client as *mut AudioClientCom;
        drop(st_guard);

        // Prefer 32-bit IEEE Float @ 48 kHz Stereo (native Windows Audio Engine format!)
        let mut input_is_float = true;
        let float_fmt = WAVEFORMATEX {
            w_format_tag: WAVE_FORMAT_IEEE_FLOAT,
            n_channels: CHANNELS,
            n_samples_per_sec: SAMPLE_RATE,
            n_avg_bytes_per_sec: SAMPLE_RATE * (CHANNELS as u32) * 4,
            n_block_align: CHANNELS * 4,
            w_bits_per_sample: 32,
            cb_size: 0,
        };

        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
            | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

        let mut init_hr = ((*(*audio_client).vtbl).initialize)(
            audio_client as *mut c_void,
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            0,
            0,
            &float_fmt,
            null(),
        );

        if init_hr < 0 {
            input_is_float = false;
            let pcm_fmt = WAVEFORMATEX {
                w_format_tag: WAVE_FORMAT_PCM,
                n_channels: CHANNELS,
                n_samples_per_sec: SAMPLE_RATE,
                n_avg_bytes_per_sec: SAMPLE_RATE * (OUT_BYTES_PER_FRAME as u32),
                n_block_align: OUT_BYTES_PER_FRAME as u16,
                w_bits_per_sample: 16,
                cb_size: 0,
            };
            init_hr = ((*(*audio_client).vtbl).initialize)(
                audio_client as *mut c_void,
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                0,
                0,
                &pcm_fmt,
                null(),
            );
        }

        if init_hr < 0 {
            ((*(*audio_client).vtbl).release)(audio_client as *mut c_void);
            notify_startup(
                &startup_sync,
                Err(format!("IAudioClient::Initialize falhou (0x{:08X})", init_hr as u32)),
            );
            return;
        }

        let event_handle = CreateEventW(null(), 0, 0, null());
        let ev_hr = ((*(*audio_client).vtbl).set_event_handle)(audio_client as *mut c_void, event_handle);
        if ev_hr < 0 {
            CloseHandle(event_handle);
            ((*(*audio_client).vtbl).release)(audio_client as *mut c_void);
            notify_startup(&startup_sync, Err("SetEventHandle falhou".into()));
            return;
        }

        let mut cap_ptr: *mut c_void = null_mut();
        let svc_hr = ((*(*audio_client).vtbl).get_service)(
            audio_client as *mut c_void,
            &IID_IAUDIO_CAPTURE_CLIENT,
            &mut cap_ptr,
        );
        if svc_hr < 0 || cap_ptr.is_null() {
            CloseHandle(event_handle);
            ((*(*audio_client).vtbl).release)(audio_client as *mut c_void);
            notify_startup(&startup_sync, Err("GetService(IAudioCaptureClient) falhou".into()));
            return;
        }
        let capture_client = cap_ptr as *mut AudioCaptureClientCom;

        let start_hr = ((*(*audio_client).vtbl).start)(audio_client as *mut c_void);
        if start_hr < 0 {
            ((*(*capture_client).vtbl).release)(capture_client as *mut c_void);
            CloseHandle(event_handle);
            ((*(*audio_client).vtbl).release)(audio_client as *mut c_void);
            notify_startup(&startup_sync, Err("IAudioClient::Start falhou".into()));
            return;
        }

        running_flag.store(true, Ordering::SeqCst);
        notify_startup(&startup_sync, Ok(()));

        // Pre-allocated conversion buffer (zero allocations in the hot real-time loop!)
        let mut out_pcm = vec![0u8; 48000 * OUT_BYTES_PER_FRAME];

        while !stop_flag.load(Ordering::Relaxed) {
            let _ = WaitForSingleObject(event_handle, 40);
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }

            loop {
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                let mut packet_frames: u32 = 0;
                let hr = ((*(*capture_client).vtbl).get_next_packet_size)(
                    capture_client as *mut c_void,
                    &mut packet_frames,
                );
                if hr < 0 || packet_frames == 0 {
                    break;
                }

                let mut data_ptr: *mut u8 = null_mut();
                let mut frames_read: u32 = 0;
                let mut buf_flags: u32 = 0;
                let mut dev_pos: u64 = 0;
                let mut qpc_pos: u64 = 0;

                let hr = ((*(*capture_client).vtbl).get_buffer)(
                    capture_client as *mut c_void,
                    &mut data_ptr,
                    &mut frames_read,
                    &mut buf_flags,
                    &mut dev_pos,
                    &mut qpc_pos,
                );
                if hr < 0 {
                    break;
                }

                let out_bytes = (frames_read as usize) * OUT_BYTES_PER_FRAME;
                if out_bytes > 0 {
                    if out_bytes > out_pcm.len() {
                        out_pcm.resize(out_bytes, 0);
                    }

                    if (buf_flags & AUDCLNT_BUFFERFLAGS_SILENT) != 0 || data_ptr.is_null() {
                        out_pcm[..out_bytes].fill(0);
                    } else if input_is_float {
                        let sample_count = (frames_read as usize) * (CHANNELS as usize);
                        let floats = std::slice::from_raw_parts(data_ptr as *const f32, sample_count);
                        for (i, &f) in floats.iter().enumerate() {
                            let clamped = f.clamp(-1.0, 1.0);
                            let s = (clamped * 32767.0) as i16;
                            let bytes = s.to_le_bytes();
                            out_pcm[i * 2] = bytes[0];
                            out_pcm[i * 2 + 1] = bytes[1];
                        }
                    } else {
                        std::ptr::copy_nonoverlapping(data_ptr, out_pcm.as_mut_ptr(), out_bytes);
                    }

                    on_pcm(&out_pcm[..out_bytes]);
                }

                let _ = ((*(*capture_client).vtbl).release_buffer)(
                    capture_client as *mut c_void,
                    frames_read,
                );
            }
        }

        running_flag.store(false, Ordering::SeqCst);
        let _ = ((*(*audio_client).vtbl).stop)(audio_client as *mut c_void);
        ((*(*capture_client).vtbl).release)(capture_client as *mut c_void);
        CloseHandle(event_handle);
        ((*(*audio_client).vtbl).release)(audio_client as *mut c_void);
    }
}
