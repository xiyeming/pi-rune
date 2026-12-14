//! A background image, animated image or video behind the panels.
//!
//! Rune draws all three itself: `ImageCache::file` decodes a still **or** an animated GIF/WebP
//! off the UI thread into an `Image` (whose `pixels()` the element paints, and whose animation
//! advances on its own), and `rune::Player` + `El::video` play a video. Both are behind Rune's
//! default features (`media`, `gif`, `webp`), which this workspace keeps.
//!
//! The client only decides *which* file and *where* it sits: the window's ground. The panels keep
//! their own alpha and blur, so a background shows through them as glass rather than as a picture
//! behind a wall.

use std::path::Path;

use rune::{El, SurfaceFit};

use crate::state::State;

/// How big the ground is decoded: a wide window on a 2× display, capped so a 6K photo does not
/// decode at its native size.
const DECODE_PT: f32 = 1600.0;

/// What the ground is made of.
pub enum Media {
    /// A still, or an animated GIF/WebP: Rune advances the frames itself.
    Image { path: String, image: rune::Image },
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
            state.background_media = Some(Media::Image { path: shown, image });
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
pub fn element(state: &State) -> Option<El> {
    let media = state.background_media.as_ref()?;
    let layer = rune::el().key("background-media").absolute(0.0, 0.0).w_full().h_full();
    Some(match media {
        Media::Image { image, .. } => layer.pixels_fit(image.pixels(), SurfaceFit::Fill),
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
}
