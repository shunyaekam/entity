use std::slice;
use sonora::config::{
    EchoCanceller, HighPassFilter, NoiseSuppression, NoiseSuppressionLevel,
};
use sonora::{AudioProcessing, Config, StreamConfig};

pub struct EntityAec3 {
    apm: AudioProcessing,
    frame_len: usize,
    render_scratch: Vec<f32>,
}

/// Create a 16 kHz mono WebRTC M156 AEC3 + Noise Suppression + High-Pass Filter instance.
/// Each render/capture call processes exactly 10 ms (`sample_rate / 100`, i.e. 160 samples at 16 kHz).
#[no_mangle]
pub extern "C" fn entity_aec3_new(sample_rate: i32, ns_level: i32) -> *mut EntityAec3 {
    let sr = if sample_rate > 0 { sample_rate as u32 } else { 16_000 };
    let sc = StreamConfig::new(sr, 1);
    let frame_len = sc.num_frames();
    let ns = match ns_level {
        0 => None,
        1 => Some(NoiseSuppression {
            level: NoiseSuppressionLevel::Low,
            analyze_linear_aec_output_when_available: true,
        }),
        2 => Some(NoiseSuppression {
            level: NoiseSuppressionLevel::Moderate,
            analyze_linear_aec_output_when_available: true,
        }),
        3 => Some(NoiseSuppression {
            level: NoiseSuppressionLevel::High,
            analyze_linear_aec_output_when_available: true,
        }),
        _ => Some(NoiseSuppression {
            level: NoiseSuppressionLevel::Moderate,
            analyze_linear_aec_output_when_available: true,
        }),
    };
    let config = Config {
        high_pass_filter: Some(HighPassFilter { apply_in_full_band: true }),
        echo_canceller: Some(EchoCanceller::default()),
        noise_suppression: ns,
        ..Default::default()
    };
    let apm = AudioProcessing::builder()
        .config(config)
        .capture_config(sc)
        .render_config(sc)
        .build();
    Box::into_raw(Box::new(EntityAec3 {
        apm,
        frame_len,
        render_scratch: vec![0.0f32; frame_len],
    }))
}

#[no_mangle]
pub unsafe extern "C" fn entity_aec3_free(ptr: *mut EntityAec3) {
    if !ptr.is_null() {
        drop(Box::from_raw(ptr));
    }
}

#[no_mangle]
pub unsafe extern "C" fn entity_aec3_frame_len(ptr: *const EntityAec3) -> i32 {
    if ptr.is_null() {
        return 160;
    }
    (*ptr).frame_len as i32
}

/// Feed one 10 ms far-end render frame (speaker output) into AEC3.
#[no_mangle]
pub unsafe extern "C" fn entity_aec3_render(
    ptr: *mut EntityAec3,
    far: *const f32,
    len: i32,
) -> i32 {
    if ptr.is_null() || far.is_null() {
        return -1;
    }
    let st = &mut *ptr;
    let n = len as usize;
    if n != st.frame_len {
        return -2;
    }
    let inp = slice::from_raw_parts(far, n);
    let mut out = [&mut st.render_scratch[..]];
    match st.apm.process_render_f32(&[inp], &mut out) {
        Ok(()) => 0,
        Err(_) => -3,
    }
}

/// Process one 10 ms near-end capture frame (microphone input), writing cleaned audio to `out`.
/// Returns 1 if WebRTC stats indicate echo was detected, 0 otherwise, or <0 on error.
#[no_mangle]
pub unsafe extern "C" fn entity_aec3_capture(
    ptr: *mut EntityAec3,
    near: *const f32,
    out: *mut f32,
    len: i32,
    erle_db_out: *mut f32,
) -> i32 {
    if ptr.is_null() || near.is_null() || out.is_null() {
        return -1;
    }
    let st = &mut *ptr;
    let n = len as usize;
    if n != st.frame_len {
        return -2;
    }
    let inp = slice::from_raw_parts(near, n);
    let dst = slice::from_raw_parts_mut(out, n);
    let mut dst_slices = [dst];
    if st.apm.process_capture_f32(&[inp], &mut dst_slices).is_err() {
        return -3;
    }
    let stats = st.apm.statistics();
    if !erle_db_out.is_null() {
        *erle_db_out = stats.echo_return_loss_enhancement.unwrap_or(0.0) as f32;
    }
    0
}
