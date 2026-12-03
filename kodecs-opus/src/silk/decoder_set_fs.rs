use crate::externs::memset;
use crate::silk::define::{MAX_LPC_ORDER, MIN_LPC_ORDER, TYPE_NO_VOICE_ACTIVITY};
use crate::silk::resampler::silk_resampler_init;
use crate::silk::structs::silk_decoder_state;

pub unsafe fn silk_decoder_set_fs(psDec: *mut silk_decoder_state, fs_kHz: i32, fs_API_Hz: i32) -> i32 {
	let mut frame_length: i32 = 0;
	assert!(fs_kHz == 8 || fs_kHz == 12 || fs_kHz == 16);
	assert!((*psDec).nb_subfr == 4 || (*psDec).nb_subfr == 4 / 2);
	(*psDec).subfr_length = 5 * fs_kHz as i16 as i32;
	frame_length = (*psDec).nb_subfr as i16 as i32 * (*psDec).subfr_length as i16 as i32;
	if (*psDec).fs_kHz != fs_kHz || (*psDec).fs_API_hz != fs_API_Hz {
		(*psDec).resampler_state = silk_resampler_init(fs_kHz as i16 as i32 * 1000, fs_API_Hz, 0);
		(*psDec).fs_API_hz = fs_API_Hz;
	}
	if (*psDec).fs_kHz != fs_kHz || frame_length != (*psDec).frame_length {
		if (*psDec).fs_kHz != fs_kHz {
			(*psDec).ltp_mem_length = 20 * fs_kHz as i16 as i32;
			if fs_kHz == 8 || fs_kHz == 12 {
				(*psDec).LPC_order = MIN_LPC_ORDER;
			} else {
				(*psDec).LPC_order = MAX_LPC_ORDER;
			}
			(*psDec).first_frame_after_reset = 1;
			(*psDec).lagPrev = 100;
			(*psDec).LastGainIndex = 10;
			(*psDec).prevSignalType = TYPE_NO_VOICE_ACTIVITY;
			memset(
				((*psDec).outBuf).as_mut_ptr() as *mut core::ffi::c_void,
				0,
				::core::mem::size_of::<[i16; 480]>() as u64,
			);
			memset(
				((*psDec).sLPC_Q14_buf).as_mut_ptr() as *mut core::ffi::c_void,
				0,
				::core::mem::size_of::<[i32; 16]>() as u64,
			);
		}
		(*psDec).fs_kHz = fs_kHz;
		(*psDec).frame_length = frame_length;
	}
	assert!((*psDec).frame_length > 0 && (*psDec).frame_length <= 5 * 4 * 16);

	return 0;
}
