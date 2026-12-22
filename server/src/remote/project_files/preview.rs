//! Bounds phone file previews and converts supported source encodings to UTF-8.

use std::{fs::File, io::Read};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use encoding_rs::{DecoderResult, Encoding, EUC_KR, GB18030, UTF_16BE, UTF_16LE, UTF_8};
use serde_json::{json, Value};

use super::MAX_FILE_BYTES;

pub(super) fn read(mut file: File, path: &str) -> Option<Value> {
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let mut truncated = bytes.len() as u64 > MAX_FILE_BYTES;
    let content_type = if let Ok(format) = image::guess_format(&bytes) {
        use image::ImageFormat;
        match format {
            ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP => {
                if truncated {
                    // Unlike text, a prefix of a compressed image is not a preview.
                    const MAX_IMAGE_BYTES: u64 = 16 * 1024 * 1024;
                    file.take(MAX_IMAGE_BYTES - MAX_FILE_BYTES)
                        .read_to_end(&mut bytes)
                        .ok()?;
                    if bytes.len() as u64 > MAX_IMAGE_BYTES {
                        return None;
                    }
                    bytes = super::super::images::thumbnail(&bytes).ok()?;
                    truncated = false;
                    "image/jpeg"
                } else {
                    format.to_mime_type()
                }
            }
            _ => return None,
        }
    } else {
        bytes.truncate(MAX_FILE_BYTES as usize);
        let mut text = decode(&bytes, truncated)?;
        if text.contains('\0') {
            return None;
        }
        if text.len() as u64 > MAX_FILE_BYTES {
            truncated = true;
            let mut end = MAX_FILE_BYTES as usize;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        bytes = text.into_bytes();
        "text/plain; charset=utf-8"
    };
    Some(json!({
        "type":"project_preview", "path":path, "contentType":content_type,
        "bodyBase64":STANDARD.encode(bytes), "truncated":truncated,
    }))
}

fn control(byte: u8) -> bool {
    matches!(byte, 0..=8 | 11 | 14..=31 | 127)
}

// T3 packages/shared/src/filePreview.ts filePreviewEncoding, including ANSI-colored logs.
fn encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    if bytes.starts_with(&[0xff, 0xfe]) {
        return Some(UTF_16LE);
    }
    if bytes.starts_with(&[0xfe, 0xff]) {
        return Some(UTF_16BE);
    }
    let sample = &bytes[..bytes.len().min(512)];
    if sample.contains(&0) {
        let high = usize::from(sample[0] != 0);
        if sample.len() >= 4
            && sample.len().is_multiple_of(2)
            && sample.iter().enumerate().all(|(i, &byte)| {
                if i % 2 == high {
                    byte == 0
                } else {
                    !control(byte)
                }
            })
        {
            return Some(if high == 0 { UTF_16BE } else { UTF_16LE });
        }
        return None;
    }
    let controls = sample
        .iter()
        .enumerate()
        .filter(|&(i, &byte)| {
            control(byte) && !(byte == 0x1b && matches!(sample.get(i + 1), Some(b'[' | b']')))
        })
        .count();
    (controls * 10 <= sample.len()).then_some(UTF_8)
}

fn decode(bytes: &[u8], truncated: bool) -> Option<String> {
    let decode_as = |encoding: &'static Encoding| {
        // Streaming leaves an incomplete last character in the decoder at the preview cap.
        let mut decoder = encoding.new_decoder_with_bom_removal();
        let mut text =
            String::with_capacity(decoder.max_utf8_buffer_length_without_replacement(bytes.len())?);
        let (result, _) =
            decoder.decode_to_string_without_replacement(bytes, &mut text, !truncated);
        matches!(result, DecoderResult::InputEmpty).then_some(text)
    };
    let encoding = encoding(bytes)?;
    let text = decode_as(encoding);
    if text.is_some() || encoding != UTF_8 {
        return text;
    }
    let chinese = decode_as(GB18030);
    if let Some(korean) = decode_as(EUC_KR) {
        if super::legacy::is_korean(&korean, chinese.as_deref().unwrap_or_default()) {
            return Some(korean);
        }
    }
    chinese
}
