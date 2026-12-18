//! Pure-Rust zero-unsafe MP3 & ID3v2 validator and duration estimator
//! (spec.md Sections 11.3, 11.7, and 17.3).
//!
//! Validates `.mp3` files strictly read-only without invoking unsafe native decoders:
//! - Checks `.mp3` extension via [`crate::validate_audio_format`] and regular-file metadata.
//! - Parses optional ID3v2.2/2.3/2.4 header tags (synchsafe size).
//! - Validates MPEG-1 / MPEG-2 / MPEG-2.5 Layer III frame headers and consecutive sync.
//! - Estimates duration from Xing/Info/VBRI headers when present or CBR frame geometry.
//! - Provides [`minimal_silent_mp3_bytes`] for built-in default sound seeding and tests.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde::{Deserialize, Serialize};

use atlas_core::{AtlasError, AtlasResult};

use crate::validate_audio_format;

/// Maximum MP3 file size accepted by Atlas Soundboard (256 MiB).
pub const MAX_MP3_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// Maximum header/scan window read when locating the first MPEG Layer III frame (128 KiB).
const MAX_SYNC_SCAN_BYTES: usize = 128 * 1024;

/// Validated metadata extracted from a local MP3 file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mp3ProbeInfo {
    /// Total file size on disk in bytes.
    pub size_bytes: u64,
    /// Estimated audio duration in milliseconds.
    pub duration_ms: u64,
    /// Sample rate in Hz (e.g. `44100`, `48000`).
    pub sample_rate_hz: u32,
    /// Channel count (`1` for mono, `2` for stereo/joint-stereo/dual-channel).
    pub channels: u8,
}

#[derive(Debug, Clone, Copy)]
struct MpegFrameHeader {
    is_mpeg1: bool,
    sample_rate_hz: u32,
    channels: u8,
    samples_per_frame: u32,
    frame_size_bytes: usize,
}

/// Returns a valid, minimal silent MPEG-1 Layer III byte sequence (4 frames, 128 kbps, 44.1 kHz,
/// joint stereo, ~104 ms, 1,668 bytes) for built-in default sound seeding and deterministic tests.
#[must_use]
pub fn minimal_silent_mp3_bytes() -> &'static [u8] {
    const FRAME_LEN: usize = 417;
    const FRAME_COUNT: usize = 4;
    const TOTAL_LEN: usize = FRAME_LEN * FRAME_COUNT;

    const fn build_silent_mp3() -> [u8; TOTAL_LEN] {
        let mut buf = [0_u8; TOTAL_LEN];
        let mut frame = 0;
        while frame < FRAME_COUNT {
            let offset = frame * FRAME_LEN;
            // MPEG-1 Layer III, no CRC, 128 kbps, 44100 Hz, no padding, joint stereo
            buf[offset] = 0xFF;
            buf[offset + 1] = 0xFB;
            buf[offset + 2] = 0x90;
            buf[offset + 3] = 0x64;
            frame += 1;
        }
        buf
    }

    static SILENT_MP3: [u8; TOTAL_LEN] = build_silent_mp3();
    &SILENT_MP3
}

/// Asynchronously validates an MP3 file and estimates its duration on Tokio's blocking pool.
pub async fn probe_mp3(path: &Path) -> AtlasResult<Mp3ProbeInfo> {
    let target = path.to_path_buf();
    tokio::task::spawn_blocking(move || probe_mp3_sync(&target))
        .await
        .map_err(|e| AtlasError::Internal(format!("MP3 probe task failed: {e}")))?
}

/// Synchronously validates an MP3 file and estimates its duration without modifying the file.
pub fn probe_mp3_sync(path: &Path) -> AtlasResult<Mp3ProbeInfo> {
    if path.as_os_str().is_empty() {
        return Err(AtlasError::Validation(
            "MP3 path must not be empty".to_owned(),
        ));
    }
    validate_audio_format(path)?;

    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(AtlasError::NotFound {
                entity: "SoundFile".to_owned(),
                id: path.display().to_string(),
            });
        }
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(AtlasError::PermissionDenied(
                "permission denied reading MP3 metadata".to_owned(),
            ));
        }
        Err(err) => return Err(AtlasError::io("reading MP3 metadata", err)),
    };

    if !meta.is_file() {
        return Err(AtlasError::Validation(
            "MP3 probe requires a regular file".to_owned(),
        ));
    }

    let size_bytes = meta.len();
    if size_bytes < 4 {
        return Err(AtlasError::UnsupportedFormat(
            "MP3 file is empty or too small to contain an MPEG frame".to_owned(),
        ));
    }
    if size_bytes > MAX_MP3_FILE_BYTES {
        return Err(AtlasError::ResourceLimitExceeded(format!(
            "MP3 file size ({size_bytes} bytes) exceeds maximum ({MAX_MP3_FILE_BYTES} bytes)"
        )));
    }

    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(AtlasError::NotFound {
                entity: "SoundFile".to_owned(),
                id: path.display().to_string(),
            });
        }
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(AtlasError::PermissionDenied(
                "permission denied opening MP3 file".to_owned(),
            ));
        }
        Err(err) => return Err(AtlasError::io("opening MP3 file", err)),
    };

    // Inspect optional ID3v2 header
    let mut id3_header = [0_u8; 10];
    let audio_offset = if size_bytes >= 10 {
        file.read_exact(&mut id3_header)
            .map_err(|e| AtlasError::io("reading MP3 header", e))?;
        if &id3_header[0..3] == b"ID3" {
            let major = id3_header[3];
            let minor = id3_header[4];
            if major == 0xFF || minor == 0xFF {
                return Err(AtlasError::UnsupportedFormat(
                    "corrupt ID3v2 version header in MP3 file".to_owned(),
                ));
            }
            let tag_size = decode_synchsafe_u32(&id3_header[6..10]).ok_or_else(|| {
                AtlasError::UnsupportedFormat("corrupt ID3v2 synchsafe size in MP3 file".to_owned())
            })?;
            let has_footer = (id3_header[5] & 0x10) != 0;
            let total_id3 = 10_u64 + u64::from(tag_size) + if has_footer { 10 } else { 0 };
            if total_id3 >= size_bytes {
                return Err(AtlasError::UnsupportedFormat(
                    "MP3 file contains ID3v2 tag without audio frames".to_owned(),
                ));
            }
            total_id3
        } else {
            0
        }
    } else {
        0
    };

    file.seek(SeekFrom::Start(audio_offset))
        .map_err(|e| AtlasError::io("seeking to MP3 audio stream", e))?;

    let remaining = size_bytes.saturating_sub(audio_offset);
    let to_read = remaining.min(MAX_SYNC_SCAN_BYTES as u64) as usize;
    let mut scan_buf = vec![0_u8; to_read];
    file.read_exact(&mut scan_buf)
        .map_err(|e| AtlasError::io("reading MP3 frame window", e))?;

    let (first_offset, first_header) =
        locate_valid_mpeg_frame(&scan_buf, remaining).ok_or_else(|| {
            AtlasError::UnsupportedFormat(
                "file does not contain valid MPEG Layer III audio frames".to_owned(),
            )
        })?;

    let audio_stream_start = audio_offset + first_offset as u64;
    let audio_bytes = size_bytes.saturating_sub(audio_stream_start);

    // Estimate total frame count from Xing/Info/VBRI header if present, otherwise CBR estimate
    let frame_slice_end = (first_offset + first_header.frame_size_bytes).min(scan_buf.len());
    let first_frame_slice = &scan_buf[first_offset..frame_slice_end];

    let total_frames: u64 = parse_vbr_frame_count(first_frame_slice, &first_header)
        .map(u64::from)
        .filter(|&n| n > 0)
        .unwrap_or_else(|| {
            let fs = first_header.frame_size_bytes as u64;
            (audio_bytes / fs).max(1)
        });

    let total_samples = total_frames.saturating_mul(u64::from(first_header.samples_per_frame));
    let duration_ms = total_samples
        .saturating_mul(1_000)
        .checked_div(u64::from(first_header.sample_rate_hz))
        .unwrap_or(0);

    tracing::debug!(
        size_bytes,
        duration_ms,
        sample_rate_hz = first_header.sample_rate_hz,
        channels = first_header.channels,
        "probed MP3 metadata"
    );

    Ok(Mp3ProbeInfo {
        size_bytes,
        duration_ms,
        sample_rate_hz: first_header.sample_rate_hz,
        channels: first_header.channels,
    })
}

fn decode_synchsafe_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.len() != 4 || bytes.iter().any(|&b| (b & 0x80) != 0) {
        return None;
    }
    Some(
        (u32::from(bytes[0]) << 21)
            | (u32::from(bytes[1]) << 14)
            | (u32::from(bytes[2]) << 7)
            | u32::from(bytes[3]),
    )
}

fn locate_valid_mpeg_frame(buf: &[u8], total_remaining: u64) -> Option<(usize, MpegFrameHeader)> {
    if buf.len() < 4 {
        return None;
    }

    for i in 0..=(buf.len() - 4) {
        if buf[i] != 0xFF || (buf[i + 1] & 0xE0) != 0xE0 {
            continue;
        }
        let Some(header) = parse_mpeg_layer3_header([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]])
        else {
            continue;
        };

        let frame_end = i + header.frame_size_bytes;
        // Must have at least one complete frame in the file
        if (frame_end as u64) > total_remaining {
            continue;
        }

        // If another frame follows inside the scan window, verify consecutive frame sync
        // with matching sample rate so random binary / text bytes cannot false-positive.
        if frame_end + 4 <= buf.len() {
            let next_hdr = parse_mpeg_layer3_header([
                buf[frame_end],
                buf[frame_end + 1],
                buf[frame_end + 2],
                buf[frame_end + 3],
            ]);
            if let Some(next) = next_hdr {
                if next.sample_rate_hz == header.sample_rate_hz {
                    return Some((i, header));
                }
            }
            continue;
        }

        // Single-frame MP3 where frame_end reaches the exact end (or within trailing ID3v1 128B tag)
        let trailing = total_remaining.saturating_sub(frame_end as u64);
        if trailing == 0 || trailing == 128 {
            return Some((i, header));
        }
    }

    None
}

fn parse_mpeg_layer3_header(hdr: [u8; 4]) -> Option<MpegFrameHeader> {
    // 11-bit frame sync
    if hdr[0] != 0xFF || (hdr[1] & 0xE0) != 0xE0 {
        return None;
    }

    let version_bits = (hdr[1] >> 3) & 0x03;
    let layer_bits = (hdr[1] >> 1) & 0x03;

    // Layer III only (`0b01`)
    if layer_bits != 0b01 {
        return None;
    }
    // Version `0b01` is reserved
    if version_bits == 0b01 {
        return None;
    }

    let is_mpeg1 = version_bits == 0b11;
    let bitrate_idx = ((hdr[2] >> 4) & 0x0F) as usize;
    let sr_idx = ((hdr[2] >> 2) & 0x03) as usize;
    let padding = usize::from((hdr[2] >> 1) & 0x01);
    let channel_mode = (hdr[3] >> 6) & 0x03;

    const MPEG1_L3_BITRATES: [u32; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    const MPEG2_L3_BITRATES: [u32; 16] = [
        0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
    ];

    let bitrate_kbps = if is_mpeg1 {
        MPEG1_L3_BITRATES[bitrate_idx]
    } else {
        MPEG2_L3_BITRATES[bitrate_idx]
    };
    if bitrate_kbps == 0 {
        return None;
    }

    let sample_rate_hz = match (version_bits, sr_idx) {
        (0b11, 0) => 44_100,
        (0b11, 1) => 48_000,
        (0b11, 2) => 32_000,
        (0b10, 0) => 22_050,
        (0b10, 1) => 24_000,
        (0b10, 2) => 16_000,
        (0b00, 0) => 11_025,
        (0b00, 1) => 12_000,
        (0b00, 2) => 8_000,
        _ => return None,
    };

    let bitrate_bps = bitrate_kbps * 1_000;
    let (samples_per_frame, coeff): (u32, u32) = if is_mpeg1 { (1152, 144) } else { (576, 72) };
    let frame_size_bytes = ((coeff * bitrate_bps) / sample_rate_hz) as usize + padding;
    if frame_size_bytes < 24 {
        return None;
    }

    let channels = if channel_mode == 0b11 { 1 } else { 2 };

    Some(MpegFrameHeader {
        is_mpeg1,
        sample_rate_hz,
        channels,
        samples_per_frame,
        frame_size_bytes,
    })
}

fn parse_vbr_frame_count(frame: &[u8], header: &MpegFrameHeader) -> Option<u32> {
    let side_info_len = match (header.is_mpeg1, header.channels) {
        (true, 1) => 17,
        (true, _) => 32,
        (false, 1) => 9,
        (false, _) => 17,
    };

    // Xing / Info header
    let xing_offset = 4 + side_info_len;
    if frame.len() >= xing_offset + 12 {
        let tag = &frame[xing_offset..xing_offset + 4];
        if tag == b"Xing" || tag == b"Info" {
            let flags = u32::from_be_bytes([
                frame[xing_offset + 4],
                frame[xing_offset + 5],
                frame[xing_offset + 6],
                frame[xing_offset + 7],
            ]);
            if (flags & 0x01) != 0 {
                return Some(u32::from_be_bytes([
                    frame[xing_offset + 8],
                    frame[xing_offset + 9],
                    frame[xing_offset + 10],
                    frame[xing_offset + 11],
                ]));
            }
        }
    }

    // VBRI header (always at offset 4 + 32 = 36)
    let vbri_offset = 36;
    if frame.len() >= vbri_offset + 18 && &frame[vbri_offset..vbri_offset + 4] == b"VBRI" {
        return Some(u32::from_be_bytes([
            frame[vbri_offset + 14],
            frame[vbri_offset + 15],
            frame[vbri_offset + 16],
            frame[vbri_offset + 17],
        ]));
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_minimal_silent_mp3_and_id3v2_prefixed_mp3() {
        let dir = tempfile::tempdir().expect("tempdir");
        let plain_mp3 = dir.path().join("silent.mp3");
        std::fs::write(&plain_mp3, minimal_silent_mp3_bytes()).expect("write silent mp3");

        let info = probe_mp3_sync(&plain_mp3).expect("probe silent mp3");
        assert_eq!(info.size_bytes, minimal_silent_mp3_bytes().len() as u64);
        assert_eq!(info.sample_rate_hz, 44_100);
        assert_eq!(info.channels, 2);
        assert!(info.duration_ms >= 100 && info.duration_ms <= 110);

        // Prefix with a valid 10-byte ID3v2.3 header + 16-byte tag body
        let id3_mp3 = dir.path().join("tagged.mp3");
        let mut tagged = vec![b'I', b'D', b'3', 3, 0, 0, 0, 0, 0, 16];
        tagged.extend_from_slice(&[0_u8; 16]);
        tagged.extend_from_slice(minimal_silent_mp3_bytes());
        std::fs::write(&id3_mp3, &tagged).expect("write tagged mp3");

        let tagged_info = probe_mp3_sync(&id3_mp3).expect("probe tagged mp3");
        assert_eq!(tagged_info.sample_rate_hz, 44_100);
        assert_eq!(tagged_info.channels, 2);
        assert!(tagged_info.duration_ms >= 100);
    }

    #[test]
    fn rejects_text_renamed_as_mp3_empty_and_non_mp3_extensions() {
        let dir = tempfile::tempdir().expect("tempdir");

        let fake_mp3 = dir.path().join("fake.mp3");
        std::fs::write(&fake_mp3, b"This is plain text disguised as an MP3 file!")
            .expect("write fake");
        assert!(matches!(
            probe_mp3_sync(&fake_mp3),
            Err(AtlasError::UnsupportedFormat(_))
        ));

        let empty_mp3 = dir.path().join("empty.mp3");
        std::fs::write(&empty_mp3, b"").expect("write empty");
        assert!(matches!(
            probe_mp3_sync(&empty_mp3),
            Err(AtlasError::UnsupportedFormat(_))
        ));

        let wav = dir.path().join("clip.wav");
        std::fs::write(&wav, minimal_silent_mp3_bytes()).expect("write wav");
        assert!(matches!(
            probe_mp3_sync(&wav),
            Err(AtlasError::UnsupportedFormat(_))
        ));

        assert!(matches!(
            probe_mp3_sync(&dir.path().join("missing.mp3")),
            Err(AtlasError::NotFound { .. })
        ));
    }
}
