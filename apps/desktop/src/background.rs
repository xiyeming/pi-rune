//! A background image, animated image or video behind the panels.
//!
//! Rune decodes images off the UI thread into an `Image`, and `rune::Player` + `El::video` play
//! a video. Still wallpapers are converted once into a client-owned `rune::NativeSurface` holding a
//! single CPU BGRA frame (`push_bytes`) and drawn via `El::native_surface`: Rune's external-surface
//! texture path, **not** the `ImageAtlas` shelf pool. On our pinned Rune rev (`591bc51`), atlas slots
//! get reclaimed by tooltip/overlay `end_frame()` / idle `rest()` while `paint_keep` may reuse
//! stale page/uv coordinates (upstream #11536 family), causing an occasional black flash or lost
//! wallpaper. Even earlier `Pixels::from_rgba` still went through `ImageAtlas` shelf slots and could
//! not fully escape it. Drawing the still through a dedicated `NativeSurface` bypasses `ImageAtlas`
//! completely, and while the first decode is still running `element` draws no pixels node at all
//! (just transparent over the theme gradient ground) instead of an unready/black image node.
//! Animated images and videos keep Rune's own playback handles.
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
    /// app-owned `NativeSurface` for non-animated wallpapers (independent of ImageAtlas).
    Image { path: String, image: rune::Image, still: RefCell<Option<rune::NativeSurface>> },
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

/// Convert straight-alpha sRGB RGBA8 bytes to BGRA8 for `NativeSurface` `Format::Bgra`.
pub(crate) fn rgba_to_bgra(mut rgba: Vec<u8>) -> Vec<u8> {
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    rgba
}

/// The ground itself: a full-window layer under the shell.
fn take_converted_still(image: &rune::Image, still: &RefCell<Option<rune::NativeSurface>>) -> Option<rune::NativeSurface> {
    if image.is_animated() {
        return None;
    }
    if let Some(surface) = still.borrow().clone() {
        return Some(surface);
    }
    if let Some((w, h, rgba)) = image.pixels().to_rgba() {
        if w == 0 || h == 0 || rgba.len() != (w as usize) * (h as usize) * 4 {
            return None;
        }
        let bgra = rgba_to_bgra(rgba);
        let surface = rune::NativeSurface::new();
        let frame = rune::native_surface::ByteFrame {
            width: w,
            height: h,
            format: rune::native_surface::Format::Bgra,
            color: rune::native_surface::ColorInfo::default(),
            planes: [bgra, Vec::new()],
        };
        if surface.push_bytes(frame, 1).is_err() {
            return None;
        }
        *still.borrow_mut() = Some(surface.clone());
        return Some(surface);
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
            if let Some(surface) = take_converted_still(image, still) {
                // Static wallpaper: dedicated external surface texture, outside ImageAtlas.
                layer.native_surface(&surface, SurfaceFit::Fill)
            } else if image.is_animated() {
                layer.pixels_fit(image.pixels(), SurfaceFit::Fill)
            } else {
                // Still decoding: draw nothing (transparent over the gradient ground), never a
                // blank/black pixels node that would flash black before decode lands.
                layer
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
    fn rgba_to_bgra_swaps_red_blue_only() {
        let bgra = rgba_to_bgra(vec![200, 120, 80, 255, 10, 20, 30, 128]);
        assert_eq!(bgra, vec![80, 120, 200, 255, 30, 20, 10, 128]);
    }

    #[test]
    fn still_wallpaper_converts_to_independent_native_surface() {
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

        // Before decode finishes, element draws a bare transparent layer (no pixels attached).
        // Once decoded, it converts to a NativeSurface and caches it.
        let mut converted = false;
        for _ in 0..300 {
            if poll_still(&state) {
                converted = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(converted, "decoded still wallpaper converted to NativeSurface");
        assert!(element(&state).is_some());
        assert!(!poll_still(&state), "conversion cached after first success");
        let cached = match state.background_media.as_ref().unwrap() {
            Media::Image { still, .. } => still.borrow().is_some(),
            _ => unreachable!(),
        };
        assert!(cached, "NativeSurface handle retained by Media::Image");
        std::fs::remove_dir_all(dir).ok();
    }
}
