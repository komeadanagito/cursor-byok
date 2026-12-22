//! Validates in-memory image uploads and charges queued images against the same byte budget.
use std::{collections::HashMap, io::Cursor, sync::Arc};

use base64::{engine::general_purpose::STANDARD, Engine};
use image::{ImageFormat, ImageReader, Limits};
use serde::Deserialize;
use tokio::sync::{Semaphore, SemaphorePermit};
use uuid::Uuid;

const CHUNK: usize = 96 * 1024;
const MAX_IMAGES: usize = 4;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const EDGE: u32 = 2000;
static BYTES: Semaphore = Semaphore::const_new(64 * 1024 * 1024);
static DECODERS: Semaphore = Semaphore::const_new(2);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Chunk {
    id: String,
    offset: usize,
    mime_type: String,
    data: String,
    #[serde(rename = "final")]
    last: bool,
}

#[derive(Debug)]
pub(super) enum ImageError {
    Invalid,
    TooLarge,
    Busy,
    Unsupported,
}

#[derive(Default)]
pub(super) struct Uploads(HashMap<Uuid, Arc<Image>>);

pub(super) struct Image {
    mime: &'static str,
    bytes: Vec<u8>,
    complete: bool,
    budget: SemaphorePermit<'static>,
}

impl Image {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn mime(&self) -> &'static str {
        self.mime
    }
    pub fn encoded(&self) -> String {
        STANDARD.encode(&self.bytes)
    }

    fn validate(&self) -> Result<(), ImageError> {
        let format = image::guess_format(&self.bytes).map_err(|_| ImageError::Invalid)?;
        if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg)
            || format.to_mime_type() != self.mime
        {
            return Err(ImageError::Invalid);
        }
        let mut reader = ImageReader::with_format(Cursor::new(&self.bytes), format);
        let mut limits = Limits::default();
        limits.max_image_width = Some(EDGE);
        limits.max_image_height = Some(EDGE);
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        reader.decode().map_err(|error| match error {
            image::ImageError::Limits(_) => ImageError::TooLarge,
            _ => ImageError::Invalid,
        })?;
        Ok(())
    }
}

impl Uploads {
    pub async fn append(&mut self, chunk: Chunk) -> Result<(), ImageError> {
        let id = Uuid::parse_str(&chunk.id).map_err(|_| ImageError::Invalid)?;
        let mime = match chunk.mime_type.as_str() {
            "image/png" => "image/png",
            "image/jpeg" => "image/jpeg",
            _ => return Err(ImageError::Unsupported),
        };
        if chunk.data.len() > CHUNK / 3 * 4 {
            return Err(ImageError::TooLarge);
        }
        let bytes = STANDARD
            .decode(chunk.data)
            .map_err(|_| ImageError::Invalid)?;
        if bytes.is_empty() {
            return Err(ImageError::Invalid);
        }
        if self
            .0
            .values()
            .map(|image| image.bytes.len())
            .sum::<usize>()
            + bytes.len()
            > MAX_BYTES
            || (!self.0.contains_key(&id) && self.0.len() >= MAX_IMAGES)
        {
            return Err(ImageError::TooLarge);
        }
        if self.0.get(&id).map_or(chunk.offset != 0, |image| {
            image.complete || image.mime != mime || image.bytes.len() != chunk.offset
        }) {
            return Err(ImageError::Invalid);
        }
        // Small chunks still consume bookkeeping and must not create unbounded sessions.
        let budget = BYTES
            .try_acquire_many(bytes.len().max(1024) as u32)
            .map_err(|_| ImageError::Busy)?;
        if let Some(image) = self.0.get_mut(&id) {
            let image = Arc::get_mut(image).ok_or(ImageError::Invalid)?;
            image.budget.merge(budget);
            image.bytes.extend_from_slice(&bytes);
        } else {
            self.0.insert(
                id,
                Arc::new(Image {
                    mime,
                    bytes,
                    complete: false,
                    budget,
                }),
            );
        }
        if chunk.last {
            let mut image = self.0.remove(&id).ok_or(ImageError::Invalid)?;
            let slot = DECODERS.try_acquire().map_err(|_| ImageError::Busy)?;
            let candidate = image.clone();
            tokio::task::spawn_blocking(move || {
                let _slot = slot;
                candidate.validate()
            })
            .await
            .map_err(|_| ImageError::Invalid)??;
            Arc::get_mut(&mut image)
                .ok_or(ImageError::Invalid)?
                .complete = true;
            self.0.insert(id, image);
        }
        Ok(())
    }

    pub fn cancel(&mut self, id: &str) -> Result<(), ImageError> {
        let id = Uuid::parse_str(id).map_err(|_| ImageError::Invalid)?;
        self.0.remove(&id);
        Ok(())
    }

    pub fn resolve(&self, ids: &[String]) -> Result<Vec<Arc<Image>>, ImageError> {
        if ids.len() > MAX_IMAGES {
            return Err(ImageError::TooLarge);
        }
        let mut ready = Vec::new();
        for id in ids {
            let id = Uuid::parse_str(id).map_err(|_| ImageError::Invalid)?;
            let image = self
                .0
                .get(&id)
                .filter(|image| image.complete)
                .ok_or(ImageError::Invalid)?;
            if ready.iter().any(|existing| Arc::ptr_eq(existing, image)) {
                return Err(ImageError::Invalid);
            }
            ready.push(image.clone());
        }
        Ok(ready)
    }
}

// A preview is a separate budget from uploads: a long conversation must not
// exhaust the permits needed to send the next message.
const PREVIEW_INPUT_LIMIT: usize = 4 * 1024 * 1024;

pub(super) fn decoded_preview_source(data: &str) -> Option<Vec<u8>> {
    if data.len() > PREVIEW_INPUT_LIMIT.div_ceil(3) * 4 {
        return None;
    }
    STANDARD.decode(data).ok()
}

pub(super) async fn preview(bytes: Arc<[u8]>) -> Result<String, ImageError> {
    let slot = DECODERS.try_acquire().map_err(|_| ImageError::Busy)?;
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        thumbnail(&bytes).map(|jpeg| STANDARD.encode(jpeg))
    })
    .await
    .map_err(|_| ImageError::Invalid)?
}

pub(super) fn thumbnail(bytes: &[u8]) -> Result<Vec<u8>, ImageError> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| ImageError::Invalid)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let mut image = reader.decode().map_err(|_| ImageError::Invalid)?;
    if image.width().max(image.height()) > 800 {
        image = image.thumbnail(800, 800);
    }
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
        .encode_image(&image.to_rgb8())
        .map_err(|_| ImageError::Invalid)?;
    Ok(jpeg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(id: Uuid, offset: usize, size: usize) -> Chunk {
        Chunk {
            id: id.to_string(),
            offset,
            mime_type: "image/png".into(),
            data: STANDARD.encode(vec![1u8; size]),
            last: false,
        }
    }

    #[tokio::test]
    async fn staged_images_share_size_and_count_limits_and_are_never_sendable_before_validation() {
        let mut uploads = Uploads::default();
        let id = Uuid::new_v4();
        assert!(matches!(
            uploads.append(part(id, 0, CHUNK + 1)).await,
            Err(ImageError::TooLarge)
        ));
        for offset in (0..MAX_BYTES).step_by(CHUNK) {
            uploads
                .append(part(id, offset, CHUNK.min(MAX_BYTES - offset)))
                .await
                .unwrap();
        }
        assert!(matches!(
            uploads.append(part(Uuid::new_v4(), 0, 1)).await,
            Err(ImageError::TooLarge)
        ));
        assert!(matches!(
            uploads.resolve(&[id.to_string()]),
            Err(ImageError::Invalid)
        ));
        uploads.cancel(&id.to_string()).unwrap();
        for _ in 0..MAX_IMAGES {
            uploads.append(part(Uuid::new_v4(), 0, 1)).await.unwrap();
        }
        assert!(matches!(
            uploads.append(part(id, 0, 1)).await,
            Err(ImageError::TooLarge)
        ));
    }
}
