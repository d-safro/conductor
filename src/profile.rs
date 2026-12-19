//! People's own pictures and names (`encore.account`): what getUser says of them, and what getAvatar sends.
//!
//! A picture sent is checked before it's decoded (JPEG, PNG or WebP; its size read from its header, so a small file
//! that says it's huge is refused before it takes the memory), turned the way the camera held it, cut to the
//! square in its middle, scaled to 512×512 and saved as a JPEG. Saving it anew keeps nothing of the file but the
//! picture: no EXIF (a phone photo's location), no comments. The user keeps only the file's name (in
//! `<data>/avatars`), so the pictures stay found when the data folder moves, as playlists' do.
//!
//! Each change tells every app signed in (`profile`, crate::live), and changes the picture's token, which apps add
//! to the picture's address so a new one is fetched while an old one stays cached.

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};

use crate::api::AppState;

/// The largest picture sent, in bytes, and in pixels on a side; the smallest side; what's kept.
pub const MAX_BYTES: usize = 8 << 20;
pub const MAX_SIDE: u32 = 8000;
pub const MIN_SIDE: u32 = 64;
pub const SIDE: u32 = 512;
const QUALITY: u8 = 85;

/// Why a picture was refused.
#[derive(Debug, PartialEq)]
pub enum Refused {
    Kind,
    Small,
    Large,
}

impl Refused {
    pub fn message(&self) -> &'static str {
        match self {
            Refused::Kind => "The picture must be JPEG, PNG or WebP",
            Refused::Small => "The picture is too small (64×64 at least)",
            Refused::Large => "The picture is too large (8000×8000 at most)",
        }
    }
}

/// The token apps cache a picture by: "" for none (the drawn one), else one that changes with each picture.
pub fn token(path: Option<&str>, at: Option<i64>) -> String {
    match path {
        Some(p) if !p.is_empty() => crate::auth::sha256(&format!("{p}|{}", at.unwrap_or(0)))[..12].to_string(),
        _ => String::new(),
    }
}

/// A picture as sent, made into the square JPEG kept. Slow for a big photo: call it off the async threads.
pub fn square_jpeg(bytes: &[u8]) -> Result<Vec<u8>, Refused> {
    let fmt = match image::guess_format(bytes) {
        Ok(f @ (ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP)) => f,
        _ => return Err(Refused::Kind),
    };
    // its size from the header alone, before anything is decoded
    let (w, h) = ImageReader::with_format(Cursor::new(bytes), fmt).into_dimensions().map_err(refused)?;
    if w > MAX_SIDE || h > MAX_SIDE {
        return Err(Refused::Large);
    }
    if w < MIN_SIDE || h < MIN_SIDE {
        return Err(Refused::Small);
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), fmt);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    reader.limits(limits);
    let mut dec = reader.into_decoder().map_err(refused)?;
    // a phone keeps a photo as the sensor saw it and says how to turn it; the new file says nothing, so turn it now
    let turn = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(dec).map_err(refused)?;
    img.apply_orientation(turn);
    let (w, h) = (img.width(), img.height());
    let s = w.min(h);
    let img = img.crop_imm((w - s) / 2, (h - s) / 2, s, s).resize_exact(SIDE, SIDE, image::imageops::FilterType::Lanczos3);
    Ok(jpeg(&flatten(&img)))
}

/// A picture that couldn't be read: one past what may be decoded is too large, anything else isn't a picture.
fn refused(e: image::ImageError) -> Refused {
    if matches!(e, image::ImageError::Limits(_)) { Refused::Large } else { Refused::Kind }
}

/// What's see-through laid on white (a JPEG has no see-through).
fn flatten(img: &DynamicImage) -> image::RgbImage {
    if !img.color().has_alpha() {
        return img.to_rgb8();
    }
    let rgba = img.to_rgba8();
    image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let over = |c: u8| ((u16::from(c) * u16::from(a) + 255 * (255 - u16::from(a))) / 255) as u8;
        image::Rgb([over(r), over(g), over(b)])
    })
}

fn jpeg(img: &image::RgbImage) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, QUALITY).encode_image(img);
    out
}

/// A picture made smaller, `side` pixels on a side (the kept one is 512; the drawn one 128), as the same kind.
pub fn scaled(bytes: &[u8], side: u32) -> Option<Vec<u8>> {
    let img = image::load_from_memory(bytes).ok()?;
    if img.width() == side {
        return Some(bytes.to_vec());
    }
    let img = img.resize_exact(side, side, image::imageops::FilterType::Lanczos3);
    if image::guess_format(bytes).ok() == Some(ImageFormat::Png) {
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, ImageFormat::Png).ok()?;
        Some(out.into_inner())
    } else {
        Some(jpeg(&img.to_rgb8()))
    }
}

/// A picture to send: its bytes (None: the app has it already, If-None-Match), its type and its ETag.
pub struct Picture {
    pub bytes: Option<Vec<u8>>,
    pub kind: &'static str,
    pub etag: String,
}

/// Someone's picture, `size` on a side: the one they chose (JPEG, 512 by default), else the one drawn from their
/// name (PNG, 128 by default).
pub async fn picture(st: &AppState, username: &str, path: Option<&str>, at: Option<i64>, size: Option<u32>, h: &axum::http::HeaderMap) -> anyhow::Result<Picture> {
    let chosen = match path.and_then(|p| file(st, p)) {
        Some(f) => tokio::fs::read(f).await.ok(),
        None => None,
    };
    let (tag, kind, side) = match &chosen {
        Some(_) => (token(path, at), "image/jpeg", size.unwrap_or(SIDE)),
        None => ("drawn1".to_string(), "image/png", size.unwrap_or(128)),
    };
    let etag = format!("\"{tag}-{side}\"");
    let same = h
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"));
    if same {
        return Ok(Picture { bytes: None, kind, etag });
    }
    let bytes = chosen.unwrap_or_else(|| drawn(&username.to_lowercase()));
    let bytes = tokio::task::spawn_blocking(move || scaled(&bytes, side).unwrap_or(bytes)).await?;
    Ok(Picture { bytes: Some(bytes), kind, etag })
}

/// The picture of someone who chose none: a figure, its colour from `seed` (the name), so each user looks different.
pub fn drawn(seed: &str) -> Vec<u8> {
    let h = <sha1::Sha1 as sha1::Digest>::digest(seed.as_bytes());
    let hue = (u16::from(h[0]) << 8 | u16::from(h[1])) as f32 / 65535.0 * 360.0;
    let rgb = |l: f32| -> image::Rgb<u8> {
        // HSL with saturation .45
        let s = 0.45;
        let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
        let x = c * (1.0 - ((hue / 60.0) % 2.0 - 1.0).abs());
        let (r, g, b) = match (hue / 60.0) as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        let m = l - c / 2.0;
        image::Rgb([((r + m) * 255.0) as u8, ((g + m) * 255.0) as u8, ((b + m) * 255.0) as u8])
    };
    let (bg, fg) = (rgb(0.30), rgb(0.72));
    let n = 128u32;
    let img = image::RgbImage::from_fn(n, n, |x, y| {
        let (x, y) = (x as f32, y as f32);
        let head = (x - 64.0).powi(2) + (y - 50.0).powi(2) <= 22.0f32.powi(2);
        let body = y >= 82.0 && ((x - 64.0) / 42.0).powi(2) + ((y - 128.0) / 44.0).powi(2) <= 1.0;
        if head || body { fg } else { bg }
    });
    let mut out = std::io::Cursor::new(Vec::new());
    let _ = img.write_to(&mut out, image::ImageFormat::Png);
    out.into_inner()
}

/// A name someone chose: 0 to 64 characters once trimmed, no control characters. "" takes it away.
pub fn clean_name(name: &str) -> Result<String, &'static str> {
    let n = name.trim();
    if n.chars().count() > 64 || n.chars().any(char::is_control) {
        return Err("displayName: at most 64 characters, and no control characters");
    }
    Ok(n.to_string())
}

/// The file a user's picture is kept in, from the name the user keeps (never a file outside the folder).
pub fn file(st: &AppState, stored: &str) -> Option<std::path::PathBuf> {
    let name = stored.rsplit(['/', '\\']).next().filter(|n| !n.is_empty() && *n != "." && *n != "..")?;
    Some(st.cfg.avatars_dir().join(name))
}

async fn stored(st: &AppState, user_id: &str) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>("SELECT avatar_path FROM user WHERE id = ?").bind(user_id).fetch_optional(&st.db).await.ok().flatten().flatten()
}

/// Keep `jpeg` (from [`square_jpeg`]) as the user's picture, in place of the one before.
pub async fn set_picture(st: &AppState, user_id: &str, username: &str, jpeg: &[u8]) -> anyhow::Result<()> {
    let old = stored(st, user_id).await;
    let dir = st.cfg.avatars_dir();
    let name = format!("{user_id}_{}.jpg", &crate::db::random_id()[..8]);
    tokio::fs::create_dir_all(&dir).await?;
    tokio::fs::write(dir.join(&name), jpeg).await?;
    let saved = sqlx::query("UPDATE user SET avatar_path = ?, avatar_changed_at = ? WHERE id = ?")
        .bind(&name)
        .bind(crate::db::now_ms())
        .bind(user_id)
        .execute(&st.db)
        .await;
    if let Err(e) = saved {
        let _ = tokio::fs::remove_file(dir.join(&name)).await;
        return Err(e.into());
    }
    if let Some(p) = old.as_deref().and_then(|o| file(st, o)) {
        let _ = tokio::fs::remove_file(p).await;
    }
    st.live.profile_changed(username);
    Ok(())
}

/// Back to the drawn picture.
pub async fn remove_picture(st: &AppState, user_id: &str, username: &str) -> anyhow::Result<()> {
    let old = stored(st, user_id).await;
    sqlx::query("UPDATE user SET avatar_path = NULL, avatar_changed_at = ? WHERE id = ?").bind(crate::db::now_ms()).bind(user_id).execute(&st.db).await?;
    if let Some(p) = old.as_deref().and_then(|o| file(st, o)) {
        let _ = tokio::fs::remove_file(p).await;
    }
    if old.is_some() {
        st.live.profile_changed(username);
    }
    Ok(())
}

/// The file of a user's picture (None: the drawn one), for deleting it with the user.
pub async fn picture_file(st: &AppState, user_id: &str) -> Option<std::path::PathBuf> {
    stored(st, user_id).await.as_deref().and_then(|o| file(st, o))
}

/// The name they chose (already through [`clean_name`]).
pub async fn set_name(st: &AppState, user_id: &str, username: &str, name: &str) -> anyhow::Result<()> {
    let r = sqlx::query("UPDATE user SET display_name = ? WHERE id = ? AND display_name <> ?").bind(name).bind(user_id).bind(name).execute(&st.db).await?;
    if r.rows_affected() > 0 {
        st.live.profile_changed(username);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32, alpha: bool) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        if alpha {
            image::RgbaImage::from_pixel(w, h, image::Rgba([0, 0, 255, 0])).write_to(&mut out, ImageFormat::Png).unwrap();
        } else {
            image::RgbImage::from_fn(w, h, |x, _| if x < w / 2 { image::Rgb([255, 0, 0]) } else { image::Rgb([0, 255, 0]) })
                .write_to(&mut out, ImageFormat::Png)
                .unwrap();
        }
        out.into_inner()
    }

    #[test]
    fn a_picture_becomes_a_square_jpeg() {
        // 300×100: the middle 100×100 is kept, half red half green, scaled to 512
        let out = square_jpeg(&png(300, 100, false)).unwrap();
        assert_eq!(image::guess_format(&out).unwrap(), ImageFormat::Jpeg);
        let img = image::load_from_memory(&out).unwrap().to_rgb8();
        assert_eq!(img.dimensions(), (SIDE, SIDE));
        assert!(img.get_pixel(10, 256).0[0] > 200 && img.get_pixel(500, 256).0[1] > 200);
        // see-through is white, not black
        let out = square_jpeg(&png(100, 100, true)).unwrap();
        assert!(image::load_from_memory(&out).unwrap().to_rgb8().get_pixel(5, 5).0.iter().all(|c| *c > 240));
    }

    #[test]
    fn what_is_refused() {
        assert_eq!(square_jpeg(b"GIF89a not one of them"), Err(Refused::Kind));
        assert_eq!(square_jpeg(b"hello"), Err(Refused::Kind));
        assert_eq!(square_jpeg(&png(63, 200, false)), Err(Refused::Small));
        assert_eq!(square_jpeg(&png(8001, 64, false)), Err(Refused::Large));
        // a header that says 100 000 on a side, with nothing behind it: refused from the header
        let mut bomb = png(64, 64, false);
        bomb[16..20].copy_from_slice(&100_000u32.to_be_bytes());
        bomb[20..24].copy_from_slice(&100_000u32.to_be_bytes());
        let crc = crc32(&bomb[12..29]);
        bomb[29..33].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(square_jpeg(&bomb), Err(Refused::Large));
    }

    /// PNG's CRC-32 (for the made-up header above).
    fn crc32(b: &[u8]) -> u32 {
        let mut c = !0u32;
        for &x in b {
            c ^= u32::from(x);
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }

    #[test]
    fn names() {
        assert_eq!(clean_name("  Sam Rivers "), Ok("Sam Rivers".into()));
        assert_eq!(clean_name(""), Ok(String::new()));
        assert!(clean_name(&"x".repeat(65)).is_err());
        assert_eq!(clean_name(&"é".repeat(64)).unwrap().chars().count(), 64);
        assert!(clean_name("a\u{7}b").is_err());
    }

    #[test]
    fn tokens() {
        assert_eq!(token(None, Some(5)), "");
        assert_eq!(token(Some(""), None), "");
        let a = token(Some("u_ab.jpg"), Some(1));
        assert_eq!(a.len(), 12);
        assert_ne!(a, token(Some("u_cd.jpg"), Some(1)));
        assert_ne!(a, token(Some("u_ab.jpg"), Some(2)));
    }
}
