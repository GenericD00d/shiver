//! Logos, avatars and attached pictures: fetched from their own server, decoded off the ui thread
//! within limits, and kept small.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    io::Cursor,
    sync::LazyLock,
};

use image::{ImageReader, Limits};
use shiver_core::{http, origin::is_same_origin};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tokio::sync::Semaphore;
use url::Url;

/// The largest file fetched as a picture; a bigger one is a file to open.
pub const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SIDE: u32 = 8192;
const MAX_DECODED: u64 = 128 * 1024 * 1024;
const KEPT: usize = 300;

static FETCHES: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(6));

pub type Pixels = SharedPixelBuffer<Rgba8Pixel>;

enum Picture {
    Loading,
    Ready(Image),
    Failed,
}

/// Interior mutability, so drawing can ask for pictures while it reads everything else.
#[derive(Default)]
pub struct Pictures {
    known: RefCell<HashMap<String, (u64, Picture)>>,
    clock: Cell<u64>,
}

impl Pictures {
    /// The picture at `url` if it is here; `fetch` is called once to go and get it.
    pub fn get(&self, url: &str, fetch: impl FnOnce()) -> Option<Image> {
        let now = self.clock.get() + 1;
        let mut known = self.known.borrow_mut();

        self.clock.set(now);

        if let Some((used, picture)) = known.get_mut(url) {
            *used = now;

            return match picture {
                Picture::Ready(image) => Some(image.clone()),
                Picture::Loading | Picture::Failed => None,
            };
        }

        if known.len() >= KEPT {
            let oldest = known.iter().min_by_key(|(_, (used, _))| *used).map(|(url, _)| url.clone());

            if let Some(oldest) = oldest {
                known.remove(&oldest);
            }
        }

        known.insert(url.to_string(), (now, Picture::Loading));
        fetch();

        None
    }

    pub fn arrived(&self, url: &str, pixels: Option<Pixels>) {
        if let Some((_, picture)) = self.known.borrow_mut().get_mut(url) {
            *picture = match pixels {
                Some(pixels) => Picture::Ready(Image::from_rgba8(pixels)),
                None => Picture::Failed,
            };
        }
    }
}

/// Fetches and decodes a picture from `origin`, and nowhere else, to fit in `side` pixels.
pub async fn fetch(origin: &str, url: &str, side: u32) -> Option<Pixels> {
    let url = Url::parse(url).ok().filter(|url| is_same_origin(origin, url))?;
    let _turn = FETCHES.acquire().await.ok()?;
    let response = http::client().get(url).send().await.ok()?;

    if !response.status().is_success() {
        return None;
    }

    let bytes = http::bytes_within_limit(response, MAX_BYTES as usize).await?;

    tokio::task::spawn_blocking(move || decode(&bytes, side)).await.ok()?
}

fn decode(bytes: &[u8], side: u32) -> Option<Pixels> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = Limits::default();

    // a small file can claim to be a picture of any size
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODED);
    reader.limits(limits);

    let image = reader.decode().ok()?;
    let image = if image.width() > side || image.height() > side {
        image.thumbnail(side, side)
    } else {
        image
    };
    let image = image.into_rgba8();

    Some(Pixels::clone_from_slice(image.as_raw(), image.width(), image.height()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());

        image::RgbaImage::new(width, height)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();

        bytes.into_inner()
    }

    #[test]
    fn a_picture_is_shrunk_and_an_absurd_one_refused() {
        let small = decode(&png(400, 200), 100).unwrap();

        assert_eq!((small.width(), small.height()), (100, 50));
        assert!(decode(&png(MAX_SIDE + 1, 1), 100).is_none());
        assert!(decode(b"<svg/>", 100).is_none());
    }

    #[test]
    fn a_picture_is_asked_for_once_and_the_oldest_is_dropped() {
        let pictures = Pictures::default();
        let asked = Cell::new(0);
        let get = |url: &str| pictures.get(url, || asked.set(asked.get() + 1));

        assert!(get("a").is_none());
        assert!(get("a").is_none());
        assert_eq!(asked.get(), 1);

        pictures.arrived("a", decode(&png(2, 2), 10));
        assert!(get("a").is_some());

        for index in 0..KEPT {
            get(&index.to_string());
        }

        assert_eq!(pictures.known.borrow().len(), KEPT);
        assert!(get("a").is_none());
    }

    #[tokio::test]
    async fn a_picture_on_another_site_is_never_fetched() {
        assert!(fetch("https://a.example", "https://b.example/x.png", 10).await.is_none());
    }
}
