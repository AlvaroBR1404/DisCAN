//! Native Windows Media Foundation H.264 Encoder (Constrained Baseline + Low Latency)
//! Uses built-in Windows Media Foundation MFTs (Hardware GPU NVENC/AMF/QSV or Microsoft AVX2 MFT)
//! producing Annex-B H.264 NAL units ready for Safari iOS (iPhone 8+) and Chrome/Android.

use std::ptr::{null, null_mut};

use windows::core::{Interface, GUID};
use windows::Win32::Media::MediaFoundation::{
    eAVEncH264VProfile_Base, ICodecAPI, IMFActivate, IMFMediaEventGenerator, IMFMediaType,
    IMFSample, IMFTransform, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFStartup,
    MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
    METransformHaveOutput, METransformNeedInput, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
    MFT_ENUM_FLAG_SYNCMFT, MFT_ENUM_FLAG_TRANSCODE_ONLY, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_INFO, MFT_REGISTER_TYPE_INFO, MF_EVENT_FLAG_NONE,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_MPEG_SEQUENCE_HEADER,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK,
    MF_VERSION, MFSTARTUP_NOSOCKET, MFMediaType_Video, CODECAPI_AVEncCommonMeanBitRate,
    CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

pub const GUID_CODECAPI_DEFAULT_B_PICTURE_COUNT: GUID =
    GUID::from_u128(0x8d390aac_dc5c_4200_b57f_814d04babab2);
pub const GUID_MF_MT_MAX_KEYFRAME_SPACING: GUID =
    GUID::from_u128(0xc16eb52b_73a1_476f_8d62_839d6a020652);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
}

pub const PRESETS: &[VideoPreset] = &[
    VideoPreset { id: "480p24", label: "480p · 24", width: 848, height: 480, fps: 24, bitrate: 850_000 },
    VideoPreset { id: "480p30", label: "480p · 30", width: 848, height: 480, fps: 30, bitrate: 1_050_000 },
    VideoPreset { id: "720p24", label: "720p · 24", width: 1280, height: 720, fps: 24, bitrate: 1_500_000 },
    VideoPreset { id: "720p30", label: "720p · 30", width: 1280, height: 720, fps: 30, bitrate: 1_900_000 },
    VideoPreset { id: "720p60", label: "720p · 60", width: 1280, height: 720, fps: 60, bitrate: 2_800_000 },
    VideoPreset { id: "1080p30", label: "1080p · 30", width: 1920, height: 1080, fps: 30, bitrate: 3_200_000 },
    VideoPreset { id: "1080p60", label: "1080p · 60", width: 1920, height: 1080, fps: 60, bitrate: 4_500_000 },
    VideoPreset { id: "source", label: "Original · 60", width: 1920, height: 1080, fps: 60, bitrate: 5_500_000 },
];

#[repr(C)]
struct RawVariantU32 {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    val: u32,
    pad: u32,
    pad2: u64,
}

#[repr(C)]
struct RawVariantBool {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    val: i16,
    pad: [u16; 7],
}

pub struct MfH264Encoder {
    mft: IMFTransform,
    codec_api: Option<ICodecAPI>,
    event_gen: Option<IMFMediaEventGenerator>,
    is_async: bool,
    in_stream_id: u32,
    out_stream_id: u32,
    #[allow(dead_code)]
    pub width: u32,
    #[allow(dead_code)]
    pub height: u32,
    #[allow(dead_code)]
    pub fps: u32,
    frame_duration_hns: i64,
    next_pts_hns: i64,
    sps_pps_header: Vec<u8>,
    sps_profile_bytes: [u8; 3],
    pub encoder_name: String,
}

impl MfH264Encoder {
    pub fn new(preset: VideoPreset) -> Result<Self, String> {
        unsafe {
            let _ = CoInitializeEx(Some(null()), COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
                .map_err(|e| format!("MFStartup falhou: {}", e))?;

            // Self-calibrating Hardware GPU MFT check:
            // Only accept the Hardware GPU MFT if it truly honors Baseline (0x42, 0 B-frames)
            // AND truly emits NAL 5 (IDR) when force_keyframe() is called!
            // Otherwise, fall back automatically to Microsoft's built-in synchronous CMSH264EncoderMFT.
            if let Ok(mut probe) = Self::try_open_mft(preset, true) {
                if probe.verify_baseline_and_idr_support() {
                    return Ok(probe);
                }
            }
            Self::try_open_mft(preset, false)
        }
    }

    fn verify_baseline_and_idr_support(&mut self) -> bool {
        let nv12_len = (self.width as usize) * (self.height as usize) * 3 / 2;
        let mut dummy = vec![16u8; nv12_len];
        let y_len = (self.width as usize) * (self.height as usize);
        dummy[y_len..].fill(128);

        let mut pkts = Vec::new();
        let mut got_first_idr = false;
        // Pump up to 4 frames for initial SPS + IDR
        for i in 0..4 {
            dummy[0] = 16 + (i as u8 * 5);
            if self.encode_nv12(&dummy, &mut pkts).is_err() {
                return false;
            }
            for p in &pkts {
                if contains_nal_type(p, 5) {
                    got_first_idr = true;
                }
            }
            if got_first_idr {
                break;
            }
        }
        if !got_first_idr || self.sps_profile_bytes[0] != 66 {
            return false;
        }

        // Feed 1 normal P-frame
        dummy[0] = 60;
        let _ = self.encode_nv12(&dummy, &mut pkts);

        // Now force keyframe and verify NAL 5 (IDR) is actually produced within 2 frames!
        self.force_keyframe();
        for i in 0..2 {
            dummy[0] = 90 + (i as u8 * 10);
            if self.encode_nv12(&dummy, &mut pkts).is_err() {
                return false;
            }
            if pkts.iter().any(|p| contains_nal_type(p, 5)) {
                return true;
            }
        }
        false
    }

    unsafe fn try_open_mft(preset: VideoPreset, try_hardware: bool) -> Result<Self, String> {
        let in_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let out_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };

        let flags = if try_hardware {
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER
        } else {
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_TRANSCODE_ONLY | MFT_ENUM_FLAG_SORTANDFILTER
        };

        let mut activates_ptr: *mut Option<IMFActivate> = null_mut();
        let mut count: u32 = 0;
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            Some(&in_info),
            Some(&out_info),
            &mut activates_ptr,
            &mut count,
        )
        .map_err(|e| format!("MFTEnumEx falhou: {}", e))?;

        if count == 0 || activates_ptr.is_null() {
            return Err("Nenhum encoder H.264 encontrado.".into());
        }

        let slice = std::slice::from_raw_parts(activates_ptr, count as usize);
        let mut chosen_err = String::from("Falha ao configurar MFT");
        let mut result: Option<Self> = None;

        for act_opt in slice {
            if result.is_some() {
                break;
            }
            let Some(act) = act_opt else { continue };
            let Ok(mft) = act.ActivateObject::<IMFTransform>() else {
                continue;
            };

            match Self::configure_transform(mft, preset, try_hardware) {
                Ok(enc) => result = Some(enc),
                Err(e) => chosen_err = e,
            }
        }

        windows::Win32::System::Com::CoTaskMemFree(Some(activates_ptr as *const _));

        result.ok_or(chosen_err)
    }

    unsafe fn configure_transform(
        mft: IMFTransform,
        preset: VideoPreset,
        hw_candidate: bool,
    ) -> Result<Self, String> {
        let mut is_async = false;
        if let Ok(attrs) = mft.GetAttributes() {
            if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
                let _ = attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1);
                is_async = true;
            }
        }

        let mut in_ids = [0u32; 1];
        let mut out_ids = [0u32; 1];
        if mft.GetStreamIDs(&mut in_ids, &mut out_ids).is_err() {
            in_ids[0] = 0;
            out_ids[0] = 0;
        }

        let codec_api: Option<ICodecAPI> = mft.cast().ok();
        if let Some(ref api) = codec_api {
            set_codec_bool(api, &CODECAPI_AVLowLatencyMode, true);
            set_codec_u32(api, &GUID_CODECAPI_DEFAULT_B_PICTURE_COUNT, 0);
            set_codec_u32(api, &CODECAPI_AVEncCommonMeanBitRate, preset.bitrate);
            set_codec_u32(api, &CODECAPI_AVEncMPVGOPSize, preset.fps);
        }

        let packed_size = ((preset.width as u64) << 32) | (preset.height as u64);
        let packed_fps = ((preset.fps as u64) << 32) | 1u64;
        let packed_par = (1u64 << 32) | 1u64;

        // 1) Set H.264 output media type MUST come before input media type on MFT encoders!
        let out_type: IMFMediaType = MFCreateMediaType().map_err(|e| e.to_string())?;
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| e.to_string())?;
        out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).map_err(|e| e.to_string())?;
        out_type.SetUINT32(&MF_MT_AVG_BITRATE, preset.bitrate).map_err(|e| e.to_string())?;
        out_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| e.to_string())?;
        out_type.SetUINT64(&MF_MT_FRAME_SIZE, packed_size).map_err(|e| e.to_string())?;
        out_type.SetUINT64(&MF_MT_FRAME_RATE, packed_fps).map_err(|e| e.to_string())?;
        out_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, packed_par).map_err(|e| e.to_string())?;
        let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32);
        let _ = out_type.SetUINT32(&GUID_MF_MT_MAX_KEYFRAME_SPACING, preset.fps);

        mft.SetOutputType(out_ids[0], &out_type, 0)
            .map_err(|e| format!("SetOutputType H.264 falhou: {}", e))?;

        // 2) Set NV12 input media type (prefer enumerating MFT's supported input types first to match exact flags)
        let mut input_configured = false;
        for idx in 0..16 {
            let Ok(cand) = mft.GetInputAvailableType(in_ids[0], idx) else {
                break;
            };
            if let Ok(sub) = cand.GetGUID(&MF_MT_SUBTYPE) {
                if sub == MFVideoFormat_NV12 {
                    let _ = cand.SetUINT64(&MF_MT_FRAME_SIZE, packed_size);
                    let _ = cand.SetUINT64(&MF_MT_FRAME_RATE, packed_fps);
                    let _ = cand.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, packed_par);
                    if mft.SetInputType(in_ids[0], &cand, 0).is_ok() {
                        input_configured = true;
                        break;
                    }
                }
            }
        }

        if !input_configured {
            let in_type: IMFMediaType = MFCreateMediaType().map_err(|e| e.to_string())?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| e.to_string())?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).map_err(|e| e.to_string())?;
            in_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| e.to_string())?;
            in_type.SetUINT64(&MF_MT_FRAME_SIZE, packed_size).map_err(|e| e.to_string())?;
            in_type.SetUINT64(&MF_MT_FRAME_RATE, packed_fps).map_err(|e| e.to_string())?;
            in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, packed_par).map_err(|e| e.to_string())?;

            mft.SetInputType(in_ids[0], &in_type, 0)
                .map_err(|e| format!("SetInputType NV12 falhou: {}", e))?;
        }

        // Read optional sequence header (SPS + PPS) from negotiated output media type
        let mut sps_pps = Vec::new();
        let mut prof_bytes = [0u8; 3];
        if let Ok(cur_out) = mft.GetOutputCurrentType(out_ids[0]) {
            let (hdr, pb) = read_sequence_header_blob(&cur_out);
            sps_pps = hdr;
            if pb[0] != 0 {
                prof_bytes = pb;
            }
        }

        // Re-apply Low Latency, 0 B-frames & GOP after SetOutputType/SetInputType so GPU MFT drivers keep them!
        if let Some(ref api) = codec_api {
            set_codec_bool(api, &CODECAPI_AVLowLatencyMode, true);
            set_codec_u32(api, &GUID_CODECAPI_DEFAULT_B_PICTURE_COUNT, 0);
            set_codec_u32(api, &CODECAPI_AVEncCommonMeanBitRate, preset.bitrate);
            set_codec_u32(api, &CODECAPI_AVEncMPVGOPSize, preset.fps);
        }

        let event_gen: Option<IMFMediaEventGenerator> = if is_async { mft.cast().ok() } else { None };

        let _ = mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

        let frame_duration_hns = (10_000_000i64 / (preset.fps.max(1) as i64)).max(1);

        Ok(Self {
            mft,
            codec_api,
            event_gen,
            is_async,
            in_stream_id: in_ids[0],
            out_stream_id: out_ids[0],
            width: preset.width,
            height: preset.height,
            fps: preset.fps,
            frame_duration_hns,
            next_pts_hns: 0,
            sps_pps_header: sps_pps,
            sps_profile_bytes: prof_bytes,
            encoder_name: if hw_candidate && is_async {
                "GPU Hardware H.264".into()
            } else {
                "MediaFoundation H.264".into()
            },
        })
    }

    pub fn sps_pps_len(&self) -> usize {
        self.sps_pps_header.len()
    }

    pub fn sps_profile_hex(&self) -> String {
        format!(
            "{:02x}{:02x}{:02x}",
            self.sps_profile_bytes[0], self.sps_profile_bytes[1], self.sps_profile_bytes[2]
        )
    }

    pub fn force_keyframe(&self) {
        if let Some(ref api) = self.codec_api {
            unsafe {
                set_codec_u32(api, &CODECAPI_AVEncVideoForceKeyFrame, 1);
            }
        }
    }

    /// Encodes one NV12 frame into zero or more Annex-B H.264 access units.
    pub fn encode_nv12(&mut self, nv12: &[u8], out_packets: &mut Vec<Vec<u8>>) -> Result<(), String> {
        out_packets.clear();
        unsafe {
            let sample = create_mf_sample(nv12, self.next_pts_hns, self.frame_duration_hns)?;
            self.next_pts_hns += self.frame_duration_hns;

            if self.is_async {
                let Some(ev_gen) = self.event_gen.clone() else {
                    return Err("Async MFT sem IMFMediaEventGenerator".into());
                };
                // Pump events until our input frame is consumed, collecting any ready output packets
                for _ in 0..16 {
                    let ev = ev_gen.GetEvent(MF_EVENT_FLAG_NONE).map_err(|e| e.to_string())?;
                    let ev_type = ev.GetType().unwrap_or(0);
                    if ev_type == METransformNeedInput.0 as u32 {
                        self.mft
                            .ProcessInput(self.in_stream_id, &sample, 0)
                            .map_err(|e| format!("Async ProcessInput falhou: {}", e))?;
                        break;
                    } else if ev_type == METransformHaveOutput.0 as u32 {
                        if let Some(pkt) = self.pull_one_output()? {
                            out_packets.push(pkt);
                        }
                    }
                }
                // Non-blocking check if output became immediately ready
                while let Ok(ev) = ev_gen.GetEvent(windows::Win32::Media::MediaFoundation::MF_EVENT_FLAG_NO_WAIT) {
                    if ev.GetType().unwrap_or(0) == METransformHaveOutput.0 as u32 {
                        if let Some(pkt) = self.pull_one_output()? {
                            out_packets.push(pkt);
                        }
                    } else {
                        break;
                    }
                }
            } else {
                self.mft
                    .ProcessInput(self.in_stream_id, &sample, 0)
                    .map_err(|e| format!("Sync ProcessInput falhou: {}", e))?;

                while let Some(pkt) = self.pull_one_output()? {
                    out_packets.push(pkt);
                }
            }
        }
        Ok(())
    }

    unsafe fn pull_one_output(&mut self) -> Result<Option<Vec<u8>>, String> {
        let info: MFT_OUTPUT_STREAM_INFO = self
            .mft
            .GetOutputStreamInfo(self.out_stream_id)
            .map_err(|e| e.to_string())?;

        // MFT_OUTPUT_STREAM_PROVIDES_SAMPLES = 0x100
        let mft_allocates = (info.dwFlags & 0x100) != 0;
        let prealloc_sample: Option<IMFSample> = if mft_allocates {
            None
        } else {
            let s = MFCreateSample().map_err(|e| e.to_string())?;
            let cap = info.cbSize.max(256 * 1024);
            let buf = MFCreateMemoryBuffer(cap).map_err(|e| e.to_string())?;
            s.AddBuffer(&buf).map_err(|e| e.to_string())?;
            Some(s)
        };

        let mut out_buf = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: self.out_stream_id,
            pSample: std::mem::ManuallyDrop::new(prealloc_sample),
            dwStatus: 0,
            pEvents: std::mem::ManuallyDrop::new(None),
        }];

        let mut status: u32 = 0;
        let hr = self.mft.ProcessOutput(0, &mut out_buf, &mut status);

        let sample_opt = std::mem::ManuallyDrop::take(&mut out_buf[0].pSample);
        let _events_opt = std::mem::ManuallyDrop::take(&mut out_buf[0].pEvents);

        if let Err(err) = hr {
            if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT {
                return Ok(None);
            }
            // Refresh sequence header on stream change (MF_E_TRANSFORM_STREAM_CHANGE = 0xC00D6D61)
            if (err.code().0 as u32) == 0xC00D6D61 {
                if let Ok(nt) = self.mft.GetOutputAvailableType(self.out_stream_id, 0) {
                    let (hdr, pb) = read_sequence_header_blob(&nt);
                    if !hdr.is_empty() {
                        self.sps_pps_header = hdr;
                    }
                    if pb[0] != 0 {
                        self.sps_profile_bytes = pb;
                    }
                    let _ = self.mft.SetOutputType(self.out_stream_id, &nt, 0);
                }
                if let Ok(cur_out) = self.mft.GetOutputCurrentType(self.out_stream_id) {
                    let (hdr, pb) = read_sequence_header_blob(&cur_out);
                    if !hdr.is_empty() {
                        self.sps_pps_header = hdr;
                    }
                    if pb[0] != 0 {
                        self.sps_profile_bytes = pb;
                    }
                }
                return Ok(None);
            }
            return Err(format!("ProcessOutput erro: {}", err));
        }

        let Some(sample) = sample_opt else {
            return Ok(None);
        };

        let media_buf = sample.ConvertToContiguousBuffer().map_err(|e| e.to_string())?;
        let mut ptr: *mut u8 = null_mut();
        let mut cur_len: u32 = 0;
        media_buf
            .Lock(&mut ptr, None, Some(&mut cur_len))
            .map_err(|e| e.to_string())?;

        let raw_bytes = if !ptr.is_null() && cur_len > 0 {
            std::slice::from_raw_parts(ptr, cur_len as usize).to_vec()
        } else {
            Vec::new()
        };
        let _ = media_buf.Unlock();

        if raw_bytes.is_empty() {
            return Ok(None);
        }

        // Cache SPS/PPS if present inside Annex-B stream, and rebuild every IDR (NAL type 5)
        // cleanly as [0,0,0,1, SPS(Constrained Baseline), 0,0,0,1, PPS, 0,0,0,1, IDR_slices...]!
        self.update_sps_pps_from_annexb(&raw_bytes);
        let has_idr = contains_nal_type(&raw_bytes, 5);

        if has_idr && !self.sps_pps_header.is_empty() {
            let mut combined = Vec::with_capacity(self.sps_pps_header.len() + raw_bytes.len());
            combined.extend_from_slice(&self.sps_pps_header);
            for nalu in split_annexb_nalus(&raw_bytes) {
                if nalu.is_empty() {
                    continue;
                }
                let nt = nalu[0] & 0x1F;
                if nt == 7 || nt == 8 || nt == 9 || nt == 12 {
                    continue;
                }
                combined.extend_from_slice(&[0, 0, 0, 1]);
                combined.extend_from_slice(nalu);
            }
            Ok(Some(combined))
        } else {
            Ok(Some(raw_bytes))
        }
    }

    fn update_sps_pps_from_annexb(&mut self, data: &[u8]) {
        let (hdr, pb) = normalize_annexb_sps_pps(data);
        if !hdr.is_empty() {
            self.sps_pps_header = hdr;
        }
        if pb[0] != 0 {
            self.sps_profile_bytes = pb;
        }
    }
}

pub fn is_idr_packet(data: &[u8]) -> bool {
    contains_nal_type(data, 5)
}

fn normalize_annexb_sps_pps(data: &[u8]) -> (Vec<u8>, [u8; 3]) {
    let nalus = split_annexb_nalus(data);
    let mut sps: Option<Vec<u8>> = None;
    let mut pps: Option<&[u8]> = None;
    let mut prof = [0u8; 3];
    for n in nalus {
        if n.is_empty() {
            continue;
        }
        match n[0] & 0x1F {
            7 => {
                let mut s = n.to_vec();
                if s.len() >= 4 {
                    // For Baseline (0x42 = 66) with 0 B-frames, mark Constrained Baseline (constraint_set0|1 = 0xC0)
                    // so mobile hardware decoders expecting 42e0xx accept the SPS 100%!
                    if s[1] == 66 {
                        s[2] |= 0xC0;
                    }
                    prof = [s[1], s[2], s[3]];
                }
                sps = Some(s);
            }
            8 => pps = Some(n),
            _ => {}
        }
    }
    if let (Some(s), Some(p)) = (sps, pps) {
        let mut hdr = Vec::with_capacity(s.len() + p.len() + 8);
        hdr.extend_from_slice(&[0, 0, 0, 1]);
        hdr.extend_from_slice(&s);
        hdr.extend_from_slice(&[0, 0, 0, 1]);
        hdr.extend_from_slice(p);
        (hdr, prof)
    } else {
        (Vec::new(), prof)
    }
}

unsafe fn read_sequence_header_blob(mt: &IMFMediaType) -> (Vec<u8>, [u8; 3]) {
    let Ok(sz) = mt.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) else {
        return (Vec::new(), [0; 3]);
    };
    if sz == 0 || sz >= 4096 {
        return (Vec::new(), [0; 3]);
    }
    let mut raw = vec![0u8; sz as usize];
    if mt.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut raw, None).is_err() {
        return (Vec::new(), [0; 3]);
    }
    let (hdr, prof) = normalize_annexb_sps_pps(&raw);
    if !hdr.is_empty() {
        (hdr, prof)
    } else {
        (raw, prof)
    }
}

unsafe fn create_mf_sample(data: &[u8], pts_hns: i64, dur_hns: i64) -> Result<IMFSample, String> {
    let buf = MFCreateMemoryBuffer(data.len() as u32).map_err(|e| e.to_string())?;
    let mut dst_ptr: *mut u8 = null_mut();
    buf.Lock(&mut dst_ptr, None, None).map_err(|e| e.to_string())?;
    std::ptr::copy_nonoverlapping(data.as_ptr(), dst_ptr, data.len());
    buf.Unlock().map_err(|e| e.to_string())?;
    buf.SetCurrentLength(data.len() as u32).map_err(|e| e.to_string())?;

    let sample = MFCreateSample().map_err(|e| e.to_string())?;
    sample.AddBuffer(&buf).map_err(|e| e.to_string())?;
    sample.SetSampleTime(pts_hns).map_err(|e| e.to_string())?;
    sample.SetSampleDuration(dur_hns).map_err(|e| e.to_string())?;
    Ok(sample)
}

unsafe fn set_codec_u32(api: &ICodecAPI, prop: *const GUID, val: u32) {
    let v = RawVariantU32 {
        vt: 19, // VT_UI4
        r1: 0,
        r2: 0,
        r3: 0,
        val,
        pad: 0,
        pad2: 0,
    };
    let variant_ptr = &v as *const RawVariantU32 as *const windows::core::VARIANT;
    let _ = api.SetValue(prop, variant_ptr);
}

unsafe fn set_codec_bool(api: &ICodecAPI, prop: *const GUID, val: bool) {
    let v = RawVariantBool {
        vt: 11, // VT_BOOL
        r1: 0,
        r2: 0,
        r3: 0,
        val: if val { -1 } else { 0 },
        pad: [0; 7],
    };
    let variant_ptr = &v as *const RawVariantBool as *const windows::core::VARIANT;
    let _ = api.SetValue(prop, variant_ptr);
}

fn contains_nal_type(data: &[u8], wanted_type: u8) -> bool {
    split_annexb_nalus(data)
        .into_iter()
        .any(|n| !n.is_empty() && (n[0] & 0x1F) == wanted_type)
}

fn split_annexb_nalus(data: &[u8]) -> Vec<&[u8]> {
    let mut offsets = Vec::new();
    let mut i = 0usize;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                offsets.push((i, i + 3));
                i += 3;
                continue;
            } else if i + 4 < data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                offsets.push((i, i + 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }

    let mut out = Vec::with_capacity(offsets.len());
    for idx in 0..offsets.len() {
        let start = offsets[idx].1;
        let end = if idx + 1 < offsets.len() {
            offsets[idx + 1].0
        } else {
            data.len()
        };
        if start < end {
            out.push(&data[start..end]);
        }
    }
    out
}
