use crate::engine::d3d_shader::ColorGradePass;
use crate::model::{MonitorTarget, WallpaperCustomization};
use crate::windows_desktop::{
    create_desktop_host_window, destroy_host_window, resize_desktop_host_window,
    resolve_target_rect,
};
use anyhow::{anyhow, Result};
use crossbeam_channel::{unbounded, Sender};
use openh264::decoder::{Decoder as Oh264Decoder, DecoderConfig};
use openh264::formats::YUVSource;
use openh264::OpenH264API;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11ShaderResourceView,
    ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_WRITE,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_WRITE_DISCARD,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DYNAMIC,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, WM_DISPLAYCHANGE,
};

// ---------------------------------------------------------------------------
// Zero-dependency ISO-BMFF / MP4 Video Track Demuxer (H.264 avcC)
// ---------------------------------------------------------------------------

enum SwCodec {
    H264 {
        config_annexb: Vec<u8>,
        nal_len_size: usize,
    },
}

struct Mp4Sample {
    offset: u64,
    size: u32,
    duration_secs: f64,
}

struct Mp4Track {
    codec: SwCodec,
    samples: Vec<Mp4Sample>,
}

fn read_be_u16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}
fn read_be_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}
fn read_be_u64(b: &[u8]) -> u64 {
    u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

fn iter_boxes(data: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let size32 = read_be_u32(&data[pos..pos + 4]) as usize;
        let kind: [u8; 4] = data[pos + 4..pos + 8].try_into().unwrap();
        let (header, total) = if size32 == 1 && pos + 16 <= data.len() {
            (16usize, read_be_u64(&data[pos + 8..pos + 16]) as usize)
        } else if size32 == 0 {
            (8usize, data.len() - pos)
        } else {
            (8usize, size32)
        };
        if total < header || pos + total > data.len() {
            break;
        }
        out.push((kind, &data[pos + header..pos + total]));
        pos += total;
    }
    out
}

fn find_box<'a>(data: &'a [u8], target: &[u8; 4]) -> Option<&'a [u8]> {
    iter_boxes(data)
        .into_iter()
        .find(|(k, _)| k == target)
        .map(|(_, payload)| payload)
}

fn parse_avcc(avcc: &[u8]) -> Option<(Vec<u8>, usize)> {
    if avcc.len() < 7 {
        return None;
    }
    let nal_len_size = ((avcc[4] & 0x03) + 1) as usize;
    let num_sps = (avcc[5] & 0x1f) as usize;
    let mut pos = 6usize;
    let mut annexb = Vec::new();

    for _ in 0..num_sps {
        if pos + 2 > avcc.len() {
            return None;
        }
        let len = read_be_u16(&avcc[pos..pos + 2]) as usize;
        pos += 2;
        if pos + len > avcc.len() {
            return None;
        }
        annexb.extend_from_slice(&[0, 0, 0, 1]);
        annexb.extend_from_slice(&avcc[pos..pos + len]);
        pos += len;
    }

    if pos < avcc.len() {
        let num_pps = avcc[pos] as usize;
        pos += 1;
        for _ in 0..num_pps {
            if pos + 2 > avcc.len() {
                break;
            }
            let len = read_be_u16(&avcc[pos..pos + 2]) as usize;
            pos += 2;
            if pos + len > avcc.len() {
                break;
            }
            annexb.extend_from_slice(&[0, 0, 0, 1]);
            annexb.extend_from_slice(&avcc[pos..pos + len]);
            pos += len;
        }
    }

    Some((annexb, nal_len_size))
}

fn parse_mp4_video_track(path: &str) -> Result<Mp4Track> {
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();

    // Locate `moov` box at top level without reading the entire `mdat` video payload into RAM
    let mut moov_bytes: Option<Vec<u8>> = None;
    let mut pos = 0u64;
    let mut hdr = [0u8; 16];
    while pos + 8 <= file_len {
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut hdr[..8])?;
        let size32 = read_be_u32(&hdr[..4]) as u64;
        let kind: [u8; 4] = hdr[4..8].try_into().unwrap();
        let (header, total) = if size32 == 1 && pos + 16 <= file_len {
            file.read_exact(&mut hdr[8..16])?;
            (16u64, read_be_u64(&hdr[8..16]))
        } else if size32 == 0 {
            (8u64, file_len - pos)
        } else {
            (8u64, size32)
        };
        if total < header || pos + total > file_len {
            break;
        }
        if &kind == b"moov" {
            let body_len = (total - header) as usize;
            if body_len > 64 * 1024 * 1024 {
                return Err(anyhow!("MP4 moov atom too large"));
            }
            let mut buf = vec![0u8; body_len];
            file.read_exact(&mut buf)?;
            moov_bytes = Some(buf);
            break;
        }
        pos += total;
    }

    let moov = moov_bytes.ok_or_else(|| anyhow!("Not a standard MP4 file (no moov box)"))?;

    for (kind, trak) in iter_boxes(&moov) {
        if &kind != b"trak" {
            continue;
        }
        let Some(mdia) = find_box(trak, b"mdia") else {
            continue;
        };
        let Some(hdlr) = find_box(mdia, b"hdlr") else {
            continue;
        };
        if hdlr.len() < 12 || &hdlr[8..12] != b"vide" {
            continue;
        }

        // Timescale from mdhd
        let timescale = find_box(mdia, b"mdhd")
            .and_then(|mdhd| {
                if mdhd.len() < 20 {
                    return None;
                }
                if mdhd[0] == 1 && mdhd.len() >= 24 {
                    Some(read_be_u32(&mdhd[20..24]))
                } else {
                    Some(read_be_u32(&mdhd[12..16]))
                }
            })
            .unwrap_or(30_000)
            .max(1);

        let Some(minf) = find_box(mdia, b"minf") else {
            continue;
        };
        let Some(stbl) = find_box(minf, b"stbl") else {
            continue;
        };
        let Some(stsd) = find_box(stbl, b"stsd") else {
            continue;
        };
        if stsd.len() < 8 {
            continue;
        }

        let mut codec: Option<SwCodec> = None;
        for (entry_kind, entry_body) in iter_boxes(&stsd[8..]) {
            if entry_body.len() < 78 {
                continue;
            }
            let sub_boxes = &entry_body[78..];
            if &entry_kind == b"avc1" || &entry_kind == b"avc3" {
                if let Some(avcc) = find_box(sub_boxes, b"avcC") {
                    if let Some((config_annexb, nal_len_size)) = parse_avcc(avcc) {
                        codec = Some(SwCodec::H264 {
                            config_annexb,
                            nal_len_size,
                        });
                        break;
                    }
                }
            }
        }

        let Some(codec) = codec else {
            continue;
        };

        // Parse stsz (sample sizes)
        let Some(stsz) = find_box(stbl, b"stsz") else {
            continue;
        };
        if stsz.len() < 12 {
            continue;
        }
        let default_size = read_be_u32(&stsz[4..8]);
        let sample_count = read_be_u32(&stsz[8..12]) as usize;
        let mut sizes = Vec::with_capacity(sample_count);
        if default_size != 0 {
            sizes.resize(sample_count, default_size);
        } else {
            for i in 0..sample_count {
                let off = 12 + i * 4;
                if off + 4 > stsz.len() {
                    break;
                }
                sizes.push(read_be_u32(&stsz[off..off + 4]));
            }
        }

        // Parse stco or co64 (chunk offsets)
        let mut chunk_offsets = Vec::new();
        if let Some(stco) = find_box(stbl, b"stco") {
            if stco.len() >= 8 {
                let cnt = read_be_u32(&stco[4..8]) as usize;
                for i in 0..cnt {
                    let off = 8 + i * 4;
                    if off + 4 > stco.len() {
                        break;
                    }
                    chunk_offsets.push(read_be_u32(&stco[off..off + 4]) as u64);
                }
            }
        } else if let Some(co64) = find_box(stbl, b"co64") {
            if co64.len() >= 8 {
                let cnt = read_be_u32(&co64[4..8]) as usize;
                for i in 0..cnt {
                    let off = 8 + i * 8;
                    if off + 8 > co64.len() {
                        break;
                    }
                    chunk_offsets.push(read_be_u64(&co64[off..off + 8]));
                }
            }
        }
        if chunk_offsets.is_empty() {
            continue;
        }

        // Parse stsc (sample-to-chunk)
        let mut stsc_entries = Vec::new();
        if let Some(stsc) = find_box(stbl, b"stsc") {
            if stsc.len() >= 8 {
                let cnt = read_be_u32(&stsc[4..8]) as usize;
                for i in 0..cnt {
                    let off = 8 + i * 12;
                    if off + 12 > stsc.len() {
                        break;
                    }
                    stsc_entries.push((
                        read_be_u32(&stsc[off..off + 4]) as usize,
                        read_be_u32(&stsc[off + 4..off + 8]) as usize,
                    ));
                }
            }
        }

        // Parse stts (sample durations)
        let mut durations = Vec::with_capacity(sizes.len());
        if let Some(stts) = find_box(stbl, b"stts") {
            if stts.len() >= 8 {
                let cnt = read_be_u32(&stts[4..8]) as usize;
                for i in 0..cnt {
                    let off = 8 + i * 8;
                    if off + 8 > stts.len() {
                        break;
                    }
                    let count = read_be_u32(&stts[off..off + 4]) as usize;
                    let delta = read_be_u32(&stts[off + 4..off + 8]) as f64;
                    let secs = (delta / timescale as f64).clamp(0.004, 0.25);
                    for _ in 0..count {
                        durations.push(secs);
                    }
                }
            }
        }

        // Build flat sample table
        let mut samples = Vec::with_capacity(sizes.len());
        let mut s_idx = 0usize;
        for (c_idx, &chunk_off) in chunk_offsets.iter().enumerate() {
            let chunk_num = c_idx + 1;
            let spc = stsc_entries
                .iter()
                .rev()
                .find(|(first, _)| *first <= chunk_num)
                .map(|(_, n)| *n)
                .unwrap_or(1);
            let mut cur_off = chunk_off;
            for _ in 0..spc {
                if s_idx >= sizes.len() {
                    break;
                }
                let sz = sizes[s_idx];
                let dur = durations.get(s_idx).copied().unwrap_or(1.0 / 30.0);
                samples.push(Mp4Sample {
                    offset: cur_off,
                    size: sz,
                    duration_secs: dur,
                });
                cur_off += sz as u64;
                s_idx += 1;
            }
        }

        if !samples.is_empty() {
            return Ok(Mp4Track { codec, samples });
        }
    }

    Err(anyhow!(
        "No H.264 video track found in MP4 for software fallback (use Windows Media Foundation / AV1 Video Extension or mpv)"
    ))
}

// ---------------------------------------------------------------------------
// Zero-dependency EBML / Matroska (.mkv / .webm) Video Track Demuxer
// ---------------------------------------------------------------------------

fn read_ebml_id(file: &mut File, limit: u64) -> Option<(u32, u64)> {
    let pos = file.stream_position().ok()?;
    if pos >= limit {
        return None;
    }
    let mut b0 = [0u8; 1];
    file.read_exact(&mut b0).ok()?;
    let first = b0[0];
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 4 || pos + (len as u64) > limit {
        return None;
    }
    let mut id = first as u32;
    if len > 1 {
        let mut rest = [0u8; 3];
        file.read_exact(&mut rest[..len - 1]).ok()?;
        for &b in &rest[..len - 1] {
            id = (id << 8) | (b as u32);
        }
    }
    Some((id, len as u64))
}

/// Reads an EBML VINT value (stripping the leading marker bit).
/// Returns `(Option<value>, bytes_read)` where `None` means unknown/streaming size (all 1-bits).
fn read_ebml_vint(file: &mut File, limit: u64) -> Option<(Option<u64>, u64)> {
    let pos = file.stream_position().ok()?;
    if pos >= limit {
        return None;
    }
    let mut b0 = [0u8; 1];
    file.read_exact(&mut b0).ok()?;
    let first = b0[0];
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || pos + (len as u64) > limit {
        return None;
    }
    let mask = 0xFFu8 >> len;
    let mut val = (first & mask) as u64;
    if len > 1 {
        let mut rest = [0u8; 7];
        file.read_exact(&mut rest[..len - 1]).ok()?;
        for &b in &rest[..len - 1] {
            val = (val << 8) | (b as u64);
        }
    }
    let all_ones = (1u64 << (7 * len)) - 1;
    let decoded = if val == all_ones { None } else { Some(val) };
    Some((decoded, len as u64))
}

fn read_ebml_uint(file: &mut File, size: u64) -> Option<u64> {
    if size == 0 || size > 8 {
        return None;
    }
    let mut buf = [0u8; 8];
    file.read_exact(&mut buf[..size as usize]).ok()?;
    let mut v = 0u64;
    for &b in &buf[..size as usize] {
        v = (v << 8) | (b as u64);
    }
    Some(v)
}

fn parse_mkv_video_track(path: &str) -> Result<Mp4Track> {
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();

    let mut timestamp_scale_ns: u64 = 1_000_000; // default 1ms
    let mut video_track_num: Option<u64> = None;
    let mut video_codec: Option<SwCodec> = None;
    let mut default_dur_secs: f64 = 1.0 / 30.0;
    let mut raw_samples: Vec<(u64, u32, i64)> = Vec::new(); // (offset, size, abs_ts_ticks)

    // Find top-level Segment (0x18538067)
    let mut seg_end = file_len;
    let mut found_segment = false;
    while let Some((id, _)) = read_ebml_id(&mut file, file_len) {
        let Some((sz_opt, _)) = read_ebml_vint(&mut file, file_len) else {
            break;
        };
        let data_start = file.stream_position()?;
        let elem_end = sz_opt
            .map(|s| data_start.saturating_add(s).min(file_len))
            .unwrap_or(file_len);
        if id == 0x1853_8067 {
            seg_end = elem_end;
            found_segment = true;
            break;
        }
        file.seek(SeekFrom::Start(elem_end))?;
    }

    if !found_segment {
        return Err(anyhow!("Invalid MKV/WebM file (no Segment element)"));
    }

    // Iterate Segment children: Info, Tracks, Cluster
    while let Some((id, _)) = read_ebml_id(&mut file, seg_end) {
        let Some((sz_opt, _)) = read_ebml_vint(&mut file, seg_end) else {
            break;
        };
        let data_start = file.stream_position()?;
        let elem_end = sz_opt
            .map(|s| data_start.saturating_add(s).min(seg_end))
            .unwrap_or(seg_end);

        match id {
            // Segment Info (0x1549A966)
            0x1549_A966 => {
                while let Some((sub_id, _)) = read_ebml_id(&mut file, elem_end) {
                    let Some((sub_sz, _)) = read_ebml_vint(&mut file, elem_end) else {
                        break;
                    };
                    let sub_start = file.stream_position()?;
                    let sub_end = sub_sz
                        .map(|s| sub_start.saturating_add(s).min(elem_end))
                        .unwrap_or(elem_end);
                    if sub_id == 0x2AD7B1 {
                        if let Some(ts) = read_ebml_uint(&mut file, sub_end - sub_start) {
                            timestamp_scale_ns = ts.max(1);
                        }
                    }
                    file.seek(SeekFrom::Start(sub_end))?;
                }
            }
            // Tracks (0x1654AE6B)
            0x1654_AE6B => {
                while let Some((sub_id, _)) = read_ebml_id(&mut file, elem_end) {
                    let Some((sub_sz, _)) = read_ebml_vint(&mut file, elem_end) else {
                        break;
                    };
                    let sub_start = file.stream_position()?;
                    let sub_end = sub_sz
                        .map(|s| sub_start.saturating_add(s).min(elem_end))
                        .unwrap_or(elem_end);

                    if sub_id == 0xAE && video_track_num.is_none() {
                        // TrackEntry
                        let mut t_num: Option<u64> = None;
                        let mut t_type: u64 = 0;
                        let mut codec_id = String::new();
                        let mut codec_private = Vec::new();
                        let mut def_dur_ns: u64 = 0;

                        while let Some((tid, _)) = read_ebml_id(&mut file, sub_end) {
                            let Some((tsz, _)) = read_ebml_vint(&mut file, sub_end) else {
                                break;
                            };
                            let ts_start = file.stream_position()?;
                            let ts_end = tsz
                                .map(|s| ts_start.saturating_add(s).min(sub_end))
                                .unwrap_or(sub_end);
                            let len = ts_end - ts_start;

                            match tid {
                                0xD7 => t_num = read_ebml_uint(&mut file, len),
                                0x83 => {
                                    if let Some(v) = read_ebml_uint(&mut file, len) {
                                        t_type = v;
                                    }
                                }
                                0x23E383 => {
                                    if let Some(v) = read_ebml_uint(&mut file, len) {
                                        def_dur_ns = v;
                                    }
                                }
                                0x86 if len <= 128 => {
                                    let mut buf = vec![0u8; len as usize];
                                    if file.read_exact(&mut buf).is_ok() {
                                        codec_id = String::from_utf8_lossy(&buf)
                                            .trim_end_matches('\0')
                                            .to_string();
                                    }
                                }
                                0x63A2 if len <= 65536 => {
                                    let mut buf = vec![0u8; len as usize];
                                    if file.read_exact(&mut buf).is_ok() {
                                        codec_private = buf;
                                    }
                                }
                                _ => {}
                            }
                            file.seek(SeekFrom::Start(ts_end))?;
                        }

                        if t_type == 1 {
                            if let Some(tn) = t_num {
                                if codec_id == "V_MPEG4/ISO/AVC" {
                                    if let Some((config_annexb, nal_len_size)) =
                                        parse_avcc(&codec_private)
                                    {
                                        video_track_num = Some(tn);
                                        video_codec = Some(SwCodec::H264 {
                                            config_annexb,
                                            nal_len_size,
                                        });
                                        if def_dur_ns > 0 {
                                            default_dur_secs =
                                                (def_dur_ns as f64 / 1e9).clamp(0.004, 0.25);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    file.seek(SeekFrom::Start(sub_end))?;
                }
            }
            // Cluster (0x1F43B675)
            0x1F43_B675 => {
                if let Some(target_tn) = video_track_num {
                    let mut cluster_ts: i64 = 0;
                    while let Some((cid, _)) = read_ebml_id(&mut file, elem_end) {
                        // Unknown-size Cluster ends when another top-level Segment child appears
                        if sz_opt.is_none()
                            && matches!(
                                cid,
                                0x1F43_B675 | 0x1C53_BB6B | 0x1254_C367 | 0x1941_A469 | 0x1043_A770
                            )
                        {
                            // Step back before this top-level ID so outer loop processes it
                            let id_len = if cid > 0x00FF_FFFF {
                                4
                            } else if cid > 0xFFFF {
                                3
                            } else if cid > 0xFF {
                                2
                            } else {
                                1
                            };
                            let cur = file.stream_position()?;
                            file.seek(SeekFrom::Start(cur.saturating_sub(id_len)))?;
                            break;
                        }
                        let Some((csz, _)) = read_ebml_vint(&mut file, elem_end) else {
                            break;
                        };
                        let c_start = file.stream_position()?;
                        let c_end = csz
                            .map(|s| c_start.saturating_add(s).min(elem_end))
                            .unwrap_or(elem_end);

                        match cid {
                            // Cluster Timestamp (0xE7)
                            0xE7 => {
                                if let Some(ts) = read_ebml_uint(&mut file, c_end - c_start) {
                                    cluster_ts = ts as i64;
                                }
                            }
                            // SimpleBlock (0xA3)
                            0xA3 => {
                                if let Some((Some(tn), _)) = read_ebml_vint(&mut file, c_end) {
                                    let hdr_pos = file.stream_position()?;
                                    if tn == target_tn && hdr_pos + 3 <= c_end {
                                        let mut hdr = [0u8; 3];
                                        if file.read_exact(&mut hdr).is_ok() {
                                            let rel_ts =
                                                i16::from_be_bytes([hdr[0], hdr[1]]) as i64;
                                            let lacing = (hdr[2] >> 1) & 0x03;
                                            if lacing == 0 {
                                                let payload_off = file.stream_position()?;
                                                let payload_sz =
                                                    c_end.saturating_sub(payload_off) as u32;
                                                if payload_sz > 0 {
                                                    raw_samples.push((
                                                        payload_off,
                                                        payload_sz,
                                                        cluster_ts + rel_ts,
                                                    ));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            // BlockGroup (0xA0) -> Block (0xA1)
                            0xA0 => {
                                while let Some((bid, _)) = read_ebml_id(&mut file, c_end) {
                                    let Some((bsz, _)) = read_ebml_vint(&mut file, c_end) else {
                                        break;
                                    };
                                    let b_start = file.stream_position()?;
                                    let b_end = bsz
                                        .map(|s| b_start.saturating_add(s).min(c_end))
                                        .unwrap_or(c_end);
                                    if bid == 0xA1 {
                                        if let Some((Some(tn), _)) =
                                            read_ebml_vint(&mut file, b_end)
                                        {
                                            let hdr_pos = file.stream_position()?;
                                            if tn == target_tn && hdr_pos + 3 <= b_end {
                                                let mut hdr = [0u8; 3];
                                                if file.read_exact(&mut hdr).is_ok() {
                                                    let rel_ts =
                                                        i16::from_be_bytes([hdr[0], hdr[1]])
                                                            as i64;
                                                    let lacing = (hdr[2] >> 1) & 0x03;
                                                    if lacing == 0 {
                                                        let payload_off = file.stream_position()?;
                                                        let payload_sz =
                                                            b_end.saturating_sub(payload_off)
                                                                as u32;
                                                        if payload_sz > 0 {
                                                            raw_samples.push((
                                                                payload_off,
                                                                payload_sz,
                                                                cluster_ts + rel_ts,
                                                            ));
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    file.seek(SeekFrom::Start(b_end))?;
                                }
                            }
                            _ => {}
                        }
                        file.seek(SeekFrom::Start(c_end))?;
                    }
                    if sz_opt.is_none() {
                        continue;
                    }
                }
            }
            _ => {}
        }

        file.seek(SeekFrom::Start(elem_end))?;
    }

    let codec = video_codec.ok_or_else(|| {
        anyhow!("No H.264 video track found in MKV/WebM for software fallback (use Windows Media Foundation / AV1 Video Extension or mpv)")
    })?;
    if raw_samples.is_empty() {
        return Err(anyhow!("No video frames found in MKV/WebM"));
    }

    let scale_secs = timestamp_scale_ns as f64 / 1e9;
    let mut samples = Vec::with_capacity(raw_samples.len());
    for i in 0..raw_samples.len() {
        let (offset, size, ts) = raw_samples[i];
        let dur = if i + 1 < raw_samples.len() {
            let delta = raw_samples[i + 1].2 - ts;
            if delta > 0 {
                (delta as f64 * scale_secs).clamp(0.004, 0.25)
            } else {
                default_dur_secs
            }
        } else {
            default_dur_secs
        };
        samples.push(Mp4Sample {
            offset,
            size,
            duration_secs: dur,
        });
    }

    Ok(Mp4Track { codec, samples })
}

fn parse_video_track(path: &str) -> Result<Mp4Track> {
    let mut f = File::open(path)?;
    let mut magic = [0u8; 4];
    if f.read_exact(&mut magic).is_ok() && magic == [0x1A, 0x45, 0xDF, 0xA3] {
        parse_mkv_video_track(path)
    } else {
        parse_mp4_video_track(path)
    }
}

// ---------------------------------------------------------------------------
// YUV -> BGRA conversion (matches ASC's fast integer BT.709/BT.601 math)
// ---------------------------------------------------------------------------

#[inline(always)]
fn yuv_to_bgra_pixel(y: i32, u: i32, v: i32) -> [u8; 4] {
    let c = (y - 16).max(0);
    let d = u - 128;
    let e = v - 128;
    let r = ((298 * c + 409 * e + 128) >> 8).clamp(0, 255) as u8;
    let g = ((298 * c - 100 * d - 208 * e + 128) >> 8).clamp(0, 255) as u8;
    let b = ((298 * c + 516 * d + 128) >> 8).clamp(0, 255) as u8;
    [b, g, r, 255]
}

fn avcc_sample_to_annexb(sample: &[u8], nal_len_size: usize, out: &mut Vec<u8>) {
    out.clear();
    let mut pos = 0usize;
    while pos + nal_len_size <= sample.len() {
        let mut nal_len = 0usize;
        for i in 0..nal_len_size {
            nal_len = (nal_len << 8) | (sample[pos + i] as usize);
        }
        pos += nal_len_size;
        if nal_len == 0 || pos + nal_len > sample.len() {
            break;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&sample[pos..pos + nal_len]);
        pos += nal_len;
    }
}

/// Dynamically loads Cisco's official prebuilt OpenH264 binary (`openh264-*.dll`)
/// so no H.264 codec source is statically linked into the executable.
fn load_cisco_openh264_api() -> Result<OpenH264API> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("OPENH264_PATH") {
        let p = p.trim();
        if !p.is_empty() {
            candidates.push(std::path::PathBuf::from(p));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                        let lower = name.to_ascii_lowercase();
                        if lower.starts_with("openh264") && lower.ends_with(".dll") {
                            candidates.push(path);
                        }
                    }
                }
            }
        }
    }

    for path in candidates {
        if path.is_file() {
            if let Ok(api) = OpenH264API::from_blob_path(&path) {
                return Ok(api);
            }
        }
    }

    Err(anyhow!(
        "Cisco prebuilt OpenH264 DLL not found (place official openh264-*.dll next to DLW.exe or set OPENH264_PATH)"
    ))
}

enum SwDecoderInstance {
    H264 {
        dec: Oh264Decoder,
        config_annexb: Vec<u8>,
        nal_len_size: usize,
        scratch: Vec<u8>,
    },
}

impl SwDecoderInstance {
    fn from_codec(codec: SwCodec) -> Result<Self> {
        match codec {
            SwCodec::H264 {
                config_annexb,
                nal_len_size,
            } => {
                let api = load_cisco_openh264_api()?;
                let mut dec = Oh264Decoder::with_api_config(api, DecoderConfig::default())
                    .map_err(|e| anyhow!("OpenH264 init failed: {e}"))?;
                if !config_annexb.is_empty() {
                    let _ = dec.decode(&config_annexb);
                }
                Ok(Self::H264 {
                    dec,
                    config_annexb,
                    nal_len_size,
                    scratch: Vec::new(),
                })
            }
        }
    }

    fn decode_into_bgra(
        &mut self,
        sample_data: &[u8],
        is_first_frame: bool,
        bgra_out: &mut Vec<u8>,
    ) -> Option<(u32, u32)> {
        match self {
            SwDecoderInstance::H264 {
                dec,
                config_annexb,
                nal_len_size,
                scratch,
            } => {
                avcc_sample_to_annexb(sample_data, *nal_len_size, scratch);
                let payload = if is_first_frame && !config_annexb.is_empty() {
                    let mut combined = Vec::with_capacity(config_annexb.len() + scratch.len());
                    combined.extend_from_slice(config_annexb);
                    combined.extend_from_slice(scratch);
                    combined
                } else {
                    scratch.clone()
                };
                let yuv = dec.decode(&payload).ok()??;
                let (w, h) = yuv.dimensions();
                let (ys, us, vs) = yuv.strides();
                let y_plane = yuv.y();
                let u_plane = yuv.u();
                let v_plane = yuv.v();
                bgra_out.resize(w * h * 4, 255);
                for row in 0..h {
                    let y_row = &y_plane[row * ys..];
                    let uv_r = row >> 1;
                    let u_row = &u_plane[uv_r * us..];
                    let v_row = &v_plane[uv_r * vs..];
                    let out_row = row * w * 4;
                    for col in 0..w {
                        let px = yuv_to_bgra_pixel(
                            y_row[col] as i32,
                            u_row[col >> 1] as i32,
                            v_row[col >> 1] as i32,
                        );
                        let dst = out_row + col * 4;
                        bgra_out[dst..dst + 4].copy_from_slice(&px);
                    }
                }
                Some((w as u32, h as u32))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// SwFallbackEngine — Anti-FFmpeg Software Decoder -> D3D11 Shader SwapChain
// ---------------------------------------------------------------------------

enum SwCmd {
    SetPaused(bool),
    UpdateCustom(WallpaperCustomization),
    Stop,
}

pub struct SwFallbackEngine {
    cmd_tx: Sender<SwCmd>,
    worker: Option<JoinHandle<()>>,
}

impl SwFallbackEngine {
    pub fn start(
        video_path: String,
        initial_custom: WallpaperCustomization,
        monitor_target: MonitorTarget,
    ) -> Result<Self> {
        if !Path::new(&video_path).is_file() {
            return Err(anyhow!("Video file not found: {video_path}"));
        }

        // Parse MP4 or MKV/WebM track & verify H.264/AV1 before spawning window
        let track = parse_video_track(&video_path)?;
        let decoder = SwDecoderInstance::from_codec(track.codec)?;

        let (cmd_tx, cmd_rx) = unbounded::<SwCmd>();
        let (ready_tx, ready_rx) = unbounded::<Result<()>>();

        let worker = std::thread::Builder::new()
            .name("dlw-sw-fallback".into())
            .spawn(move || {
                let (hwnd, mut width, mut height) =
                    match create_desktop_host_window("DlwSwFallbackHost", monitor_target) {
                        Ok(h) => h,
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };

                let mut last_rect = resolve_target_rect(monitor_target);

                let init_d3d = || -> Result<(
                    ID3D11Device,
                    ID3D11DeviceContext,
                    IDXGISwapChain1,
                    ColorGradePass,
                )> {
                    unsafe {
                        let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
                        let mut device: Option<ID3D11Device> = None;
                        let mut ctx: Option<ID3D11DeviceContext> = None;
                        D3D11CreateDevice(
                            None,
                            D3D_DRIVER_TYPE_HARDWARE,
                            Default::default(),
                            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                            Some(&feature_levels),
                            D3D11_SDK_VERSION,
                            Some(&mut device),
                            None,
                            Some(&mut ctx),
                        )?;
                        let device = device.ok_or_else(|| anyhow!("D3D11 device null"))?;
                        let ctx = ctx.ok_or_else(|| anyhow!("D3D11 ctx null"))?;
                        let grade = ColorGradePass::new(&device)?;

                        let dxgi_dev: IDXGIDevice = device.cast()?;
                        let adapter = dxgi_dev.GetAdapter()?;
                        let factory: IDXGIFactory2 = adapter.GetParent()?;
                        let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
                            Width: width.max(1) as u32,
                            Height: height.max(1) as u32,
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            Stereo: false.into(),
                            SampleDesc: DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                            BufferCount: 2,
                            Scaling: DXGI_SCALING_STRETCH,
                            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                            Flags: 0,
                        };
                        let swap_chain = factory.CreateSwapChainForHwnd(
                            &device,
                            hwnd,
                            &sc_desc,
                            None,
                            None,
                        )?;
                        Ok((device, ctx, swap_chain, grade))
                    }
                };

                let (device, ctx, swap_chain, grade) = match init_d3d() {
                    Ok(v) => {
                        let _ = ready_tx.send(Ok(()));
                        v
                    }
                    Err(e) => {
                        destroy_host_window(hwnd);
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };

                let Ok(mut file) = File::open(&video_path) else {
                    destroy_host_window(hwnd);
                    return;
                };

                let mut decoder = decoder;
                let mut custom = initial_custom;
                let mut paused = false;
                let mut sample_idx = 0usize;
                let mut sample_buf = Vec::new();
                let mut bgra_buf = Vec::new();
                let mut upload_tex: Option<(u32, u32, ID3D11Texture2D, ID3D11ShaderResourceView)> =
                    None;
                let mut last_resize_check = Instant::now();

                loop {
                    let frame_start = Instant::now();

                    while let Ok(cmd) = cmd_rx.try_recv() {
                        match cmd {
                            SwCmd::SetPaused(p) => paused = p,
                            SwCmd::UpdateCustom(c) => custom = c,
                            SwCmd::Stop => {
                                drop(upload_tex);
                                drop(grade);
                                drop(swap_chain);
                                drop(ctx);
                                drop(device);
                                destroy_host_window(hwnd);
                                return;
                            }
                        }
                    }

                    let mut display_changed = false;
                    unsafe {
                        let mut msg = MSG::default();
                        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                            if msg.message == WM_DISPLAYCHANGE {
                                display_changed = true;
                            }
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }

                    if display_changed || last_resize_check.elapsed() >= Duration::from_millis(600)
                    {
                        last_resize_check = Instant::now();
                        let new_rect = resolve_target_rect(monitor_target);
                        if new_rect != last_rect && new_rect.2 > 0 && new_rect.3 > 0 {
                            last_rect = resize_desktop_host_window(hwnd, monitor_target);
                            width = last_rect.2;
                            height = last_rect.3;
                            unsafe {
                                ctx.OMSetRenderTargets(Some(&[None]), None);
                                let _ = swap_chain.ResizeBuffers(
                                    0,
                                    width.max(1) as u32,
                                    height.max(1) as u32,
                                    DXGI_FORMAT_B8G8R8A8_UNORM,
                                    DXGI_SWAP_CHAIN_FLAG(0),
                                );
                            }
                        }
                    }

                    if paused {
                        std::thread::sleep(Duration::from_millis(40));
                        continue;
                    }

                    let sample = &track.samples[sample_idx];
                    let sz = sample.size as usize;
                    if sz > 0 && sz <= 32 * 1024 * 1024 {
                        sample_buf.resize(sz, 0);
                        if file.seek(SeekFrom::Start(sample.offset)).is_ok()
                            && file.read_exact(&mut sample_buf).is_ok()
                        {
                            if let Some((fw, fh)) = decoder.decode_into_bgra(
                                &sample_buf,
                                sample_idx == 0,
                                &mut bgra_buf,
                            ) {
                                // Ensure dynamic D3D11 texture matches decoded frame size
                                let need_new = match upload_tex {
                                    Some((tw, th, _, _)) => tw != fw || th != fh,
                                    None => true,
                                };
                                if need_new {
                                    upload_tex = unsafe {
                                        let desc = D3D11_TEXTURE2D_DESC {
                                            Width: fw,
                                            Height: fh,
                                            MipLevels: 1,
                                            ArraySize: 1,
                                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                            SampleDesc: DXGI_SAMPLE_DESC {
                                                Count: 1,
                                                Quality: 0,
                                            },
                                            Usage: D3D11_USAGE_DYNAMIC,
                                            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                                            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                                            MiscFlags: 0,
                                        };
                                        let mut t: Option<ID3D11Texture2D> = None;
                                        let _ = device.CreateTexture2D(&desc, None, Some(&mut t));
                                        t.and_then(|tex| {
                                            let mut s: Option<ID3D11ShaderResourceView> = None;
                                            let _ = device.CreateShaderResourceView(
                                                &tex,
                                                None,
                                                Some(&mut s),
                                            );
                                            s.map(|srv| (fw, fh, tex, srv))
                                        })
                                    };
                                }

                                if let Some((_, _, ref tex, ref srv)) = upload_tex {
                                    unsafe {
                                        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                                        if ctx
                                            .Map(tex, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                                            .is_ok()
                                        {
                                            let row_bytes = (fw as usize) * 4;
                                            let dst_pitch = mapped.RowPitch as usize;
                                            let dst_ptr = mapped.pData as *mut u8;
                                            for y in 0..(fh as usize) {
                                                std::ptr::copy_nonoverlapping(
                                                    bgra_buf.as_ptr().add(y * row_bytes),
                                                    dst_ptr.add(y * dst_pitch),
                                                    row_bytes,
                                                );
                                            }
                                            ctx.Unmap(tex, 0);
                                        }
                                        if let Ok(backbuffer) =
                                            swap_chain.GetBuffer::<ID3D11Texture2D>(0)
                                        {
                                            if grade
                                                .render_srv_to_backbuffer(
                                                    &device,
                                                    &ctx,
                                                    srv,
                                                    &backbuffer,
                                                    width.max(1) as u32,
                                                    height.max(1) as u32,
                                                    &custom,
                                                )
                                                .is_ok()
                                            {
                                                let _ = swap_chain.Present(1, DXGI_PRESENT(0));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    let speed = custom.playback_speed.clamp(0.25, 2.0) as f64;
                    let target_dur = Duration::from_secs_f64((sample.duration_secs / speed).max(0.004));
                    if let Some(rem) = target_dur.checked_sub(frame_start.elapsed()) {
                        std::thread::sleep(rem);
                    }

                    sample_idx = (sample_idx + 1) % track.samples.len();
                }
            })?;

        match ready_rx.recv_timeout(Duration::from_secs(6)) {
            Ok(Ok(())) => Ok(Self {
                cmd_tx,
                worker: Some(worker),
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(anyhow!("Timed out waiting for DLW Software Fallback")),
        }
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.cmd_tx.send(SwCmd::SetPaused(paused));
    }

    pub fn update_customization(&self, custom: WallpaperCustomization) {
        let _ = self.cmd_tx.send(SwCmd::UpdateCustom(custom));
    }

    pub fn stop(&mut self) {
        let _ = self.cmd_tx.send(SwCmd::Stop);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for SwFallbackEngine {
    fn drop(&mut self) {
        self.stop();
    }
}
