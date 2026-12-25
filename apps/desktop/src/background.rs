//! A background image, animated image or video behind the panels.
//!
//! Rune decodes images off the UI thread into an `Image`, and `rune::Player` + `El::video` play
//! a video. Still wallpapers are then converted once into pi-client-owned CPU `Pixels`
//! (`Pixels::from_rgba`): Rune at our pinned rev (`591bc51`) drops budgeted shown heads / atlas
//! slots on tooltip/overlay `end_frame()` and evicts them on idle `rest()`, which left this
//! full-screen wallpaper blank behind the translucent panels until a full view rebuild
//! (upstream #11536, fixed later in `b5ec088cc` after our pin). App-owned `Pixels` bypass that
//! GPU budget residency pool and keep their RGBA bytes for on-demand shelf uploads. Animated
//! images and videos keep Rune's own playback handles.
//!
//! The client only decides *which* file and *where* it sits: the window's ground. The panels keep
//! their own alpha and blur, so a background shows through them as glass rather than as a picture
//! behind a wall.

use std::cell::RefCell;
use std::path::Path;

use rune::{El, SurfaceFit};

use crate::state::State;

/// How big the ground is decoded: a wide window on a 2× display, capped so a 6K photo does not
/// decode at its native size.
const DECODE_PT: f32 = 1600.0;

/// What the ground is made of.
pub enum Media {
    /// `image` handles async decode (and frame playback when animated); `still` caches the
    /// converted app-owned `Pixels` for non-animated wallpapers so they leave the GPU budget pool.
    Image { path: String, image: rune::Image, still: RefCell<Option<rune::Pixels>> },
    Video { path: String, player: rune::Player },
}

impl Media {
    pub fn path(&self) -> &str {
        match self {
            Media::Image { path, .. } | Media::Video { path, .. } => path,
        }
    }
}

/// What a path can be used as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image,
    Video,
    /// Not something this client can draw as a ground.
    Unknown,
}

/// The kind a file is, by extension (the decoders care about content, but a picker has to decide
/// before anything is read).
pub fn kind_of(path: &Path) -> Kind {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "svg" | "avif" | "jxl" => Kind::Image,
        "mp4" | "webm" | "mov" | "m4v" | "mkv" | "avi" => Kind::Video,
        _ => Kind::Unknown,
    }
}

/// Loads `path` as the ground. Returns whether it could be used; a file Rune cannot draw leaves
/// the current ground alone rather than blanking it.
pub fn load(state: &mut State, path: &Path) -> bool {
    let shown = path.to_string_lossy().into_owned();
    match kind_of(path) {
        Kind::Image => {
            let cache = state.view.media.image_cache();
            let image = cache.file(path, DECODE_PT, 1.0);
            state.background_media = Some(Media::Image {
                path: shown,
                image,
                still: RefCell::new(None),
            });
            state.touch_chrome();
            true
        }
        Kind::Video => {
            let player = rune::Player::file(path);
            player.set_looping(true);
            // A background has no business making noise.
            player.set_muted(true);
            if let Some(waker) = state.pi_waker.clone() {
                player.set_waker(waker);
            }
            player.play();
            state.background_media = Some(Media::Video { path: shown, player });
            state.touch_chrome();
            true
        }
        Kind::Unknown => false,
    }
}

pub fn clear(state: &mut State) {
    if let Some(media) = state.background_media.take() {
        if let Media::Video { player, .. } = media {
            player.pause();
        }
        state.touch_chrome();
    }
}

/// The ground itself: a full-window layer under the shell.
fn take_converted_still(image: &rune::Image, still: &RefCell<Option<rune::Pixels>>) -> Option<rune::Pixels> {
    if image.is_animated() {
        return None;
    }
    if let Some(px) = still.borrow().clone() {
        return Some(px);
    }
    if let Some((w, h, rgba)) = image.pixels().to_rgba() {
        let px = rune::Pixels::from_rgba(w, h, rgba);
        *still.borrow_mut() = Some(px.clone());
        return Some(px);
    }
    None
}

/// Poll hook: finish converting a decoded still wallpaper even between view rebuilds, and ask
/// for one chrome repaint the moment it lands so the element swaps to the app-owned `Pixels`.
pub fn poll_still(state: &State) -> bool {
    let Some(Media::Image { image, still, .. }) = state.background_media.as_ref() else {
        return false;
    };
    if image.is_animated() || still.borrow().is_some() {
        return false;
    }
    take_converted_still(image, still).is_some()
}

pub fn element(state: &State) -> Option<El> {
    let media = state.background_media.as_ref()?;
    let layer = rune::el().key("background-media").absolute(0.0, 0.0).w_full().h_full();
    Some(match media {
        Media::Image { image, still, .. } => {
            if let Some(px) = take_converted_still(image, still) {
                layer.pixels_fit(&px, SurfaceFit::Fill)
            } else {
                // Animated images (and the brief decode window) draw Rune's own image pixels.
                layer.pixels_fit(image.pixels(), SurfaceFit::Fill)
            }
        }
        Media::Video { player, .. } => layer.video(player, SurfaceFit::Fill),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_classified_by_its_extension() {
        assert_eq!(kind_of(Path::new("/a/b.png")), Kind::Image);
        assert_eq!(kind_of(Path::new("/a/b.GIF")), Kind::Image, "case does not matter");
        assert_eq!(kind_of(Path::new("/a/b.webm")), Kind::Video);
        assert_eq!(kind_of(Path::new("/a/b.mp4")), Kind::Video);
        assert_eq!(kind_of(Path::new("/a/b.txt")), Kind::Unknown);
        assert_eq!(kind_of(Path::new("/a/b")), Kind::Unknown, "no extension");
    }

    #[test]
    fn still_wallpaper_converts_to_app_owned_cpu_pixels() {
        let rgba = [200u8, 120, 80, 255].repeat(8 * 4);
        let px = rune::Pixels::from_rgba(8, 4, rgba.clone());
        let png = px.to_png().unwrap();
        let dir = std::env::temp_dir().join(format!("pi-rune-bg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("wall.png");
        std::fs::write(&file, png).unwrap();

        let mut state = State::default();
        assert!(load(&mut state, &file));
        assert_eq!(state.background_media.as_ref().map(Media::path), Some(file.to_string_lossy().as_ref()));

        // Worker decode is async: run conversion via poll until it lands (max 3s).
        let mut converted = false;
        for _ in 0..300 {
            if poll_still(&state) {
                converted = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(converted, "decoded still wallpaper converted to app-owned Pixels");
        let _ = element(&state);
        // Once converted, subsequent polls do not re-convert.
        assert!(!poll_still(&state), "conversion cached after first success");
        let out = match state.background_media.as_ref().unwrap() {
            Media::Image { still, .. } => still.borrow().as_ref().unwrap().to_rgba().unwrap(),
            _ => unreachable!(),
        };
        assert_eq!((out.0, out.1), (8, 4));
        assert_eq!(out.2, rgba, "straight RGBA round-trips into app-owned Pixels");
        std::fs::remove_dir_all(dir).ok();
    }
}
